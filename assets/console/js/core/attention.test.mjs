// The attention feed: what is sent to the app, what counts as new, when the Host is read, and read replies.

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  BACKGROUND_POLL_MS,
  countNewItems,
  createAttentionWatcher,
  FOREGROUND_POLL_MS,
  itemKey,
  REFRESH_DELAY_MS,
} from "./attention.js";

const flush = () => new Promise((resolve) => setImmediate(resolve));

const approval = (id) => ({ kind: "approval", request_id: id, conversation_key: "chat:a", turn_id: "t" });
const question = (id) => ({ kind: "question", request_id: id, conversation_key: "chat:a", turn_id: "t" });
const unread = (key, id) => ({ kind: "unread", conversation_key: key, interaction_id: id, status: "completed" });

function view(items, counts = null) {
  const approvals = items.filter((i) => i.kind === "approval").length;
  const questions = items.filter((i) => i.kind === "question").length;
  const reads = items.filter((i) => i.kind === "unread").length;
  return { counts: counts ?? { approvals, questions, unread: reads, total: approvals + questions + reads }, items };
}

/** A watcher whose clock, Host and app are all under the test's control. */
function rig({ foreground = true, visible = null, shown = {} } = {}) {
  const state = { foreground, visible, shown, views: [], posted: [], seen: [], forced: [], reloads: [], timers: [], fetches: 0, fail: false };
  const watcher = createAttentionWatcher({
    fetchAttention: async () => {
      state.fetches += 1;
      if (state.fail) throw state.fail === 401 ? Object.assign(new Error("Authentication required"), { status: 401 }) : new Error("offline");
      return state.views.length > 1 ? state.views.shift() : state.views[0];
    },
    post: (message) => state.posted.push(message),
    isForeground: () => state.foreground,
    visibleConversation: () => state.visible,
    markSeen: async (key, id, options) => {
      state.seen.push([key, id]);
      if (options?.force) state.forced.push([key, id]);
      return true;
    },
    shownPosition: (key) => state.shown[key] ?? null,
    requestReload: (key) => state.reloads.push(key),
    setTimer: (fn, ms) => {
      const timer = { fn, ms, live: true };
      state.timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => { if (timer) timer.live = false; },
  });
  state.watcher = watcher;
  state.live = () => state.timers.filter((timer) => timer.live);
  state.tick = async () => {
    const [timer] = state.live();
    assert.ok(timer, "a timer is pending");
    timer.live = false;
    timer.fn();
    await flush();
  };
  return state;
}

test("item_keys_are_stable_and_unusable_items_have_none", () => {
  assert.equal(itemKey(approval("r1")), "approval:r1");
  assert.equal(itemKey(question("r1")), "question:r1");
  assert.equal(itemKey(unread("chat:a", 5)), "unread:chat:a:5");
  assert.equal(itemKey({ kind: "approval" }), null);
  assert.equal(itemKey({ kind: "unread", conversation_key: "chat:a" }), null);
  assert.equal(itemKey({ kind: "weird" }), null);
  assert.equal(itemKey(null), null);
});

test("only_items_missing_from_the_previous_read_are_new", () => {
  const items = [approval("r1"), approval("r2"), unread("chat:b", 9)];
  assert.equal(countNewItems(null, items), 0, "nothing is new before a first read");
  assert.equal(countNewItems(new Set(["approval:r1"]), items), 2);
  assert.equal(countNewItems(new Set(["approval:r1", "approval:r2", "unread:chat:b:9"]), items), 0);
  assert.equal(countNewItems(new Set(), items, new Set(["unread:chat:b:9"])), 2, "skipped keys do not count");
});

test("the_first_read_reports_the_counts_without_calling_anything_new", async () => {
  const rigged = rig();
  rigged.views = [view([approval("r1"), unread("chat:b", 3)])];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.posted, [{
    type: "attention",
    counts: { approvals: 1, questions: 0, unread: 1, total: 2 },
    new_items: 0,
  }]);
  rigged.watcher.stop();
});

test("a_later_read_reports_how_many_items_appeared", async () => {
  const rigged = rig();
  rigged.views = [
    view([approval("r1")]),
    view([approval("r1"), question("q1"), unread("chat:b", 3)]),
    view([approval("r1"), question("q1"), unread("chat:b", 3)]),
    view([question("q1")]),
  ];
  rigged.watcher.start();
  await flush();
  await rigged.tick();
  await rigged.tick();
  await rigged.tick();
  assert.deepEqual(rigged.posted.map((m) => m.new_items), [0, 2, 0, 0]);
  assert.deepEqual(rigged.posted.map((m) => m.counts.total), [1, 3, 3, 1]);
  rigged.watcher.stop();
});

test("the_counts_are_the_hosts_and_are_not_added_up_by_the_page", async () => {
  const rigged = rig();
  // The Host counts requests and conversations; its total is passed on as it is, whatever the items say.
  rigged.views = [view([approval("r1")], { approvals: 4, questions: 1, unread: 2, total: 7 })];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.posted[0].counts, { approvals: 4, questions: 1, unread: 2, total: 7 });
  rigged.watcher.stop();
});

test("the_poll_interval_follows_whether_the_window_is_in_view", async () => {
  const rigged = rig({ foreground: true });
  rigged.views = [view([])];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.live().map((timer) => timer.ms), [FOREGROUND_POLL_MS]);
  rigged.foreground = false;
  await rigged.tick();
  assert.deepEqual(rigged.live().map((timer) => timer.ms), [BACKGROUND_POLL_MS]);
  rigged.foreground = true;
  await rigged.tick();
  assert.deepEqual(rigged.live().map((timer) => timer.ms), [FOREGROUND_POLL_MS]);
  assert.equal(FOREGROUND_POLL_MS, 15_000);
  assert.equal(BACKGROUND_POLL_MS, 60_000);
  rigged.watcher.stop();
});

test("a_failed_read_posts_nothing_keeps_what_it_knew_and_waits_the_long_interval", async () => {
  const rigged = rig();
  rigged.views = [view([approval("r1")])];
  rigged.watcher.start();
  await flush();
  rigged.fail = true;
  await rigged.tick();
  assert.equal(rigged.posted.length, 1);
  assert.deepEqual(rigged.live().map((timer) => timer.ms), [BACKGROUND_POLL_MS]);
  // After the Host is back, an item already known is not new, and a fresh one is.
  rigged.fail = false;
  rigged.views = [view([approval("r1"), approval("r2")])];
  await rigged.tick();
  assert.equal(rigged.posted.at(-1).new_items, 1);
  assert.deepEqual(rigged.live().map((timer) => timer.ms), [FOREGROUND_POLL_MS]);
  rigged.watcher.stop();
});

test("a_reply_the_page_shows_is_read_at_once_and_is_not_new", async () => {
  const rigged = rig({ visible: "chat:open", shown: { "chat:open": 25 } });
  rigged.views = [
    view([]),
    view([unread("chat:open", 21), unread("chat:other", 22)]),
  ];
  rigged.watcher.start();
  await flush();
  await rigged.tick();
  assert.deepEqual(rigged.seen, [["chat:open", 21]]);
  assert.deepEqual(rigged.forced, [["chat:open", 21]], "a finished turn on screen is sent even if the Host once rounded it down");
  assert.deepEqual(rigged.reloads, []);
  assert.equal(rigged.posted.at(-1).new_items, 1, "only the reply to the other conversation is new");
  assert.equal(rigged.posted.at(-1).counts.total, 2, "the Host's count is passed on until it hears about the read");
  rigged.watcher.stop();
});

test("a_reply_newer_than_what_the_page_shows_is_not_marked_read_and_asks_for_a_reload_once", async () => {
  const rigged = rig({ visible: "chat:open", shown: { "chat:open": 20 } });
  rigged.views = [view([]), view([unread("chat:open", 24)]), view([unread("chat:open", 24)]), view([unread("chat:open", 30)])];
  rigged.watcher.start();
  await flush();
  await rigged.tick();
  assert.deepEqual(rigged.seen, [["chat:open", 20]], "only up to the newest turn that is on screen");
  assert.deepEqual(rigged.forced, []);
  assert.deepEqual(rigged.reloads, ["chat:open"]);
  await rigged.tick();
  assert.deepEqual(rigged.reloads, ["chat:open"], "the same reply does not ask again at every poll");
  await rigged.tick();
  assert.deepEqual(rigged.reloads, ["chat:open", "chat:open"], "a still newer reply does");
  assert.ok(rigged.seen.every(([, id]) => id <= 20));
  rigged.watcher.stop();
});

test("nothing_is_sent_while_the_page_has_shown_nothing_of_the_conversation", async () => {
  const rigged = rig({ visible: "chat:open", shown: {} });
  rigged.views = [view([unread("chat:open", 21)])];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.seen, []);
  assert.deepEqual(rigged.reloads, []);
  rigged.watcher.recheck();
  assert.deepEqual(rigged.seen, []);
  rigged.watcher.stop();
});

test("approvals_in_the_open_conversation_are_never_marked_read", async () => {
  const rigged = rig({ visible: "chat:a" });
  rigged.views = [view([]), view([approval("r1"), question("q1")])];
  rigged.watcher.start();
  await flush();
  await rigged.tick();
  assert.deepEqual(rigged.seen, []);
  assert.equal(rigged.posted.at(-1).new_items, 2);
  rigged.watcher.stop();
});

test("nothing_is_marked_read_when_no_conversation_is_in_view", async () => {
  const rigged = rig({ visible: null });
  rigged.views = [view([unread("chat:a", 1)])];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.seen, []);
  rigged.watcher.stop();
});

test("recheck_settles_the_last_read_when_the_conversation_comes_into_view_without_a_request", async () => {
  const rigged = rig({ visible: null, shown: { "chat:b": 8 } });
  rigged.views = [view([unread("chat:a", 4), unread("chat:b", 6)])];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.seen, []);
  const fetches = rigged.fetches;
  rigged.visible = "chat:b";
  rigged.watcher.recheck();
  assert.deepEqual(rigged.seen, [["chat:b", 6]]);
  assert.equal(rigged.fetches, fetches, "no request is needed for that");
  // A newer reply than the page shows is cut back to what it shows.
  rigged.shown["chat:b"] = 5;
  rigged.watcher.recheck();
  assert.deepEqual(rigged.seen.at(-1), ["chat:b", 5]);
  rigged.watcher.stop();
});

test("a_401_stops_the_feed_and_clears_the_badge_once", async () => {
  const rigged = rig();
  rigged.views = [view([approval("r1"), unread("chat:b", 3)])];
  rigged.watcher.start();
  await flush();
  assert.equal(rigged.posted.at(-1).counts.total, 2);
  rigged.fail = 401;
  await rigged.tick();
  assert.deepEqual(rigged.posted.at(-1), {
    type: "attention",
    counts: { approvals: 0, questions: 0, unread: 0, total: 0 },
    new_items: 0,
  });
  assert.equal(rigged.posted.length, 2);
  assert.equal(rigged.live().length, 0, "no timer is left");
  assert.equal(rigged.watcher.isRunning(), false);
  const fetches = rigged.fetches;
  rigged.watcher.refresh();
  rigged.watcher.refreshSoon();
  await flush();
  assert.equal(rigged.fetches, fetches);
  assert.equal(rigged.posted.length, 2, "nothing more is sent");
});

test("another_failure_keeps_the_feed_going", async () => {
  const rigged = rig();
  rigged.views = [view([])];
  rigged.watcher.start();
  await flush();
  rigged.fail = true;
  await rigged.tick();
  assert.equal(rigged.watcher.isRunning(), true);
  assert.equal(rigged.live().length, 1);
  assert.equal(rigged.posted.length, 1);
  rigged.watcher.stop();
});

test("refresh_soon_makes_one_read_for_a_burst_and_refresh_reads_now", async () => {
  const rigged = rig();
  rigged.views = [view([])];
  rigged.watcher.start();
  await flush();
  const base = rigged.fetches;
  rigged.watcher.refreshSoon();
  rigged.watcher.refreshSoon();
  rigged.watcher.refreshSoon();
  const soon = rigged.live().filter((timer) => timer.ms === REFRESH_DELAY_MS);
  assert.equal(soon.length, 1);
  soon[0].live = false;
  soon[0].fn();
  await flush();
  assert.equal(rigged.fetches, base + 1);
  rigged.watcher.refresh();
  await flush();
  assert.equal(rigged.fetches, base + 2);
  rigged.watcher.stop();
});

test("a_refresh_during_a_read_runs_once_more_after_it_and_leaves_one_timer", async () => {
  const rigged = rig();
  rigged.views = [view([])];
  rigged.watcher.start();
  rigged.watcher.refresh();
  rigged.watcher.refresh();
  await flush();
  await flush();
  assert.equal(rigged.fetches, 2);
  assert.equal(rigged.live().length, 1);
  rigged.watcher.stop();
  assert.equal(rigged.live().length, 0);
});

test("a_stopped_watcher_posts_nothing_even_if_a_read_was_on_its_way", async () => {
  const rigged = rig();
  rigged.views = [view([approval("r1")])];
  rigged.watcher.start();
  rigged.watcher.stop();
  await flush();
  assert.deepEqual(rigged.posted, []);
  rigged.watcher.refresh();
  await flush();
  assert.equal(rigged.fetches, 1);
});

test("a_reply_without_counts_is_ignored", async () => {
  const rigged = rig();
  rigged.views = [{ items: [approval("r1")] }];
  rigged.watcher.start();
  await flush();
  assert.deepEqual(rigged.posted, []);
  rigged.watcher.stop();
});
