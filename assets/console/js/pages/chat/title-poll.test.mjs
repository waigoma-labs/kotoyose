// Automatic title pick-up: the first-turn rule and the bounded, conversation-bound detail polling.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createTitlePoll, isFirstTitleTurn, TITLE_POLL_DELAYS_MS, titleTurnOfRecord } from "./title-poll.js";

const turn = (over = {}) => ({ id: 1, status: "completed", response: "hello", metadata: {}, ...over });

test("isFirstTitleTurn_starts_only_for_the_first_eligible_turn", () => {
  const first = turn();
  assert.equal(isFirstTitleTurn([], first, null), true);
  assert.equal(isFirstTitleTurn([first], first, null), true, "the turn itself is never counted against itself");
  assert.equal(isFirstTitleTurn([turn({ id: 1 }), turn({ id: 2 })], turn({ id: 2 }), null), false, "second eligible turn");
});

test("isFirstTitleTurn_ignores_turns_that_cannot_be_titled", () => {
  const wake = turn({ id: 1, metadata: { turn_origin: "wake" } });
  const failed = turn({ id: 2, status: "failed" });
  const blank = turn({ id: 3, response: "  \n" });
  const first = turn({ id: 4 });
  // Earlier wake / failed / blank turns do not take the "first" slot.
  assert.equal(isFirstTitleTurn([wake, failed, blank, first], first, null), true);
  // A turn that cannot be titled never starts anything.
  assert.equal(isFirstTitleTurn([], wake, null), false);
  assert.equal(isFirstTitleTurn([], failed, null), false);
  assert.equal(isFirstTitleTurn([], blank, null), false);
  assert.equal(isFirstTitleTurn([], turn({ turn_origin: "delegation" }), null), false);
});

test("isFirstTitleTurn_is_not_decided_by_how_many_turns_are_loaded", () => {
  // Two turns in the list, but the earlier one is a wake: this is still the first eligible turn.
  const wake = turn({ id: 1, metadata: { turn_origin: "wake" } });
  const first = turn({ id: 2 });
  assert.equal(isFirstTitleTurn([wake, first], first, null), true);
  // One turn in the list, but it is not the completed one and is eligible: not first.
  assert.equal(isFirstTitleTurn([turn({ id: 1 })], turn({ id: 2 }), null), false);
});

test("isFirstTitleTurn_counts_a_done_unread_turn", () => {
  const unread = turn({ id: 1, status: "done_unread" });
  assert.equal(isFirstTitleTurn([], unread, null), true);
  assert.equal(isFirstTitleTurn([unread], turn({ id: 2 }), null), false, "an earlier done_unread turn takes the first slot");
});

test("isFirstTitleTurn_never_starts_with_a_manual_title", () => {
  assert.equal(isFirstTitleTurn([], turn(), "My title"), false);
});

test("a_live_record_matches_the_turn_pushed_for_it", () => {
  const record = { interactionId: null, status: "completed", text: "hi", turnOrigin: null };
  const live = titleTurnOfRecord(record);
  assert.equal(isFirstTitleTurn([{ id: null, _turnRecord: record, status: "completed", response: "hi", metadata: {} }], live, null), true);
  assert.equal(isFirstTitleTurn([], titleTurnOfRecord({ ...record, turnOrigin: "wake" }), null), false);
});

/** A chat double plus a manual timer queue, so each poll step runs on demand. */
function setup({ details = [], key = "chat:a" } = {}) {
  const chat = {
    conversationKey: key, alive: true, sourceProvider: null, sourceRuntimeSessionId: null,
    sessionTitle: "First words", sessionCustomTitle: null, sessionAutoTitle: null,
    titleSyncs: 0, sessionLoads: 0,
    isAlive() { return this.alive; },
    // The poll may only repaint the title text; a full updateHeader() would close the header menu.
    syncTitle() { this.titleSyncs += 1; },
    async loadSessions() { this.sessionLoads += 1; },
  };
  const timers = [];
  const fetches = [];
  const queue = [...details];
  const poll = createTitlePoll(chat, {
    fetchDetail: async (k) => {
      fetches.push(k);
      const next = queue.length > 1 ? queue.shift() : queue[0];
      return typeof next === "function" ? next() : next;
    },
    setTimer: (fn, ms) => { const timer = { fn, ms, cleared: false }; timers.push(timer); return timer; },
    clearTimer: (timer) => { timer.cleared = true; },
  });
  /** Fire the newest live timer and let the fetch settle. */
  const fire = async () => {
    const timer = timers.filter((t) => !t.cleared && !t.fired).at(-1);
    assert.ok(timer, "a timer is waiting");
    timer.fired = true;
    await timer.fn();
  };
  return { chat, poll, timers, fetches, fire };
}

const pending = () => ({ auto_title_state: "pending", title: "First words" });

test("poll_reads_the_detail_at_3_8_15_30_60_seconds_and_stops_after_five", async () => {
  const { poll, timers, fetches, fire } = setup({ details: [pending()] });
  poll.start();
  for (let i = 0; i < 5; i += 1) await fire();
  assert.equal(fetches.length, 5);
  assert.deepEqual(timers.map((t) => t.ms), [3000, 5000, 7000, 15000, 30000], "gaps that add up to 3/8/15/30/60 s");
  assert.equal(timers.reduce((sum, t) => sum + t.ms, 0), TITLE_POLL_DELAYS_MS.at(-1));
  assert.equal(timers.length, 5, "no sixth timer is set");
  assert.equal(poll.isRunning(), false);
});

test("done_updates_the_header_and_reloads_the_list_once", async () => {
  const done = { auto_title_state: "done", title: "Generated name", auto_title: "Generated name", custom_title: null };
  const { chat, poll, fire, timers } = setup({ details: [pending(), done] });
  poll.start();
  await fire();
  assert.equal(chat.sessionLoads, 0, "still pending");
  await fire();
  assert.equal(chat.sessionTitle, "Generated name");
  assert.equal(chat.sessionAutoTitle, "Generated name");
  assert.equal(chat.titleSyncs, 1);
  assert.equal(chat.sessionLoads, 1);
  assert.equal(poll.isRunning(), false);
  assert.equal(timers.filter((t) => !t.fired && !t.cleared).length, 0, "no further timer");
});

test("done_keeps_a_manual_title_set_while_the_request_was_in_flight", async () => {
  const done = { auto_title_state: "done", title: "Generated name", auto_title: "Generated name", custom_title: null };
  const { chat, poll, fire } = setup({ details: [() => { chat.sessionCustomTitle = "Mine"; chat.sessionTitle = "Mine"; return done; }] });
  poll.start();
  await fire();
  assert.equal(chat.sessionCustomTitle, "Mine");
  assert.equal(chat.sessionTitle, "Mine");
  assert.equal(chat.sessionAutoTitle, "Generated name", "the fallback for a later clear is still taken");
  assert.equal(chat.sessionLoads, 1);
});

test("done_keeps_the_manual_title_the_detail_reports", async () => {
  const done = { auto_title_state: "done", title: "Mine", auto_title: "Generated", custom_title: "Mine" };
  const { chat, poll, fire } = setup({ details: [done] });
  poll.start();
  await fire();
  assert.equal(chat.sessionCustomTitle, "Mine");
  assert.equal(chat.sessionTitle, "Mine");
});

test("failed_and_none_stop_without_a_list_reload", async () => {
  for (const state of ["failed", "none"]) {
    const { chat, poll, fire, fetches } = setup({ details: [{ auto_title_state: state, title: "x" }] });
    poll.start();
    await fire();
    assert.equal(fetches.length, 1, state);
    assert.equal(poll.isRunning(), false, state);
    assert.equal(chat.sessionLoads, 0, state);
    assert.equal(chat.titleSyncs, 0, state);
  }
});

test("switching_conversation_before_the_timer_fires_stops_without_a_request", async () => {
  const { chat, poll, fire, fetches } = setup({ details: [pending()] });
  poll.start();
  chat.conversationKey = "chat:b"; // resetToNewChat / runForkTurn / startDraftConversation / sidebar all end up here
  await fire();
  assert.equal(fetches.length, 0);
  assert.equal(poll.isRunning(), false);
  chat.conversationKey = null;
});

test("a_reply_that_arrives_after_a_switch_is_dropped", async () => {
  const done = { auto_title_state: "done", title: "Late", auto_title: "Late" };
  const { chat, poll, fire, timers } = setup({ details: [() => { chat.conversationKey = "chat:b"; return done; }] });
  poll.start();
  await fire();
  assert.equal(chat.sessionTitle, "First words", "the other conversation's header is untouched");
  assert.equal(chat.sessionAutoTitle, null);
  assert.equal(chat.sessionLoads, 0);
  assert.equal(chat.titleSyncs, 0);
  assert.equal(poll.isRunning(), false);
  assert.equal(timers.length, 1, "no retry is scheduled");
});

test("a_closed_page_stops_the_poll", async () => {
  const { chat, poll, fire, fetches } = setup({ details: [pending()] });
  poll.start();
  chat.alive = false;
  await fire();
  assert.equal(fetches.length, 0);
  assert.equal(poll.isRunning(), false);
});

test("start_for_the_same_conversation_keeps_the_running_poll", async () => {
  const { poll, timers, fire } = setup({ details: [pending()] });
  poll.start();
  await fire();
  poll.start(); // reloadConversation seeing "pending" again must not reset the count
  assert.equal(timers.length, 2, "no extra timer");
  assert.equal(timers.at(-1).ms, 5000, "continues at the second step");
});

test("start_for_another_conversation_replaces_the_poll", () => {
  const { chat, poll, timers } = setup({ details: [pending()] });
  poll.start();
  chat.conversationKey = "chat:b";
  poll.start();
  assert.equal(timers[0].cleared, true);
  assert.equal(timers.length, 2);
  assert.equal(timers[1].ms, 3000);
});

test("a_failed_request_counts_as_an_attempt_and_the_poll_goes_on", async () => {
  const { poll, fire, timers } = setup({ details: [() => { throw new Error("offline"); }] });
  poll.start();
  await fire();
  assert.equal(poll.isRunning(), true);
  assert.equal(timers.length, 2);
});

test("stop_clears_the_timer", () => {
  const { poll, timers } = setup({ details: [pending()] });
  poll.start();
  poll.stop();
  assert.equal(timers[0].cleared, true);
  assert.equal(poll.isRunning(), false);
});

test("isFirstTitleTurn_is_false_while_older_turns_are_not_loaded", () => {
  const first = turn();
  assert.equal(isFirstTitleTurn([], first, null, { olderNotLoaded: true }), false);
  assert.equal(isFirstTitleTurn([], first, null, { olderNotLoaded: false }), true);
});

test("the title poll reads one turn of the detail", async () => {
  const calls = [];
  const chat = { conversationKey: "chat:t", sourceProvider: null, sourceRuntimeSessionId: null, isAlive: () => true, loadSessions() {}, syncTitle() {} };
  const timers = [];
  const poll = createTitlePoll(chat, {
    fetchDetail: async (key, options) => { calls.push([key, options]); return { auto_title_state: "pending" }; },
    setTimer: (fn) => { timers.push(fn); return timers.length; },
    clearTimer() {},
  });
  poll.start();
  await timers.shift()();
  assert.deepEqual(calls, [["chat:t", { provider: null, runtimeSessionId: null, limit: 1 }]]);
  poll.stop();
});
