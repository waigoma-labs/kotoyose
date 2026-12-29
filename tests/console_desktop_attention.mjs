// The Console inside the desktop app: toasts go to the app (never twice, never with conversation text), a read
// conversation is reported to the Host once, and the attention feed reports to the app only inside its window.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { join } from "node:path";

const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));

const { api } = await load("core/api.js");
const { notifications } = await load("pages/chat/notifications.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { startAttentionFeed } = await load("pages/chat/attention-link.js");
const { conversationMarks } = await load("pages/chat/conversation-marks.js");
const { ApiError } = await load("core/api.js");

const flush = () => new Promise((resolve) => setImmediate(resolve));

function sse(chunks, headers = new Map()) {
  const encoder = new TextEncoder();
  let index = 0;
  return {
    headers,
    body: {
      getReader() {
        return {
          async read() {
            if (index >= chunks.length) return { done: true, value: undefined };
            return { done: false, value: encoder.encode(chunks[index++]) };
          },
          async cancel() {},
        };
      },
    },
  };
}

// The script the app injects, as it is (desktop-app/src/page.rs calls it the same way).
const initSource = readFileSync(new URL("../desktop-app/src/init.js", import.meta.url), "utf8").trimEnd();

/** Makes `win` the app window: the real marker script on top of a bare event target. */
function injectAppScript(win, toast) {
  const listeners = {};
  win.addEventListener = (type, fn) => { (listeners[type] ??= []).push(fn); };
  win.removeEventListener = (type, fn) => { listeners[type] = (listeners[type] ?? []).filter((f) => f !== fn); };
  win.dispatchEvent = (event) => { for (const fn of listeners[event.type] ?? []) fn(event); };
  new Function("window", `${initSource}("2.6.0", ${toast}, false);`)(win);
}

const frame = (id, payload) => `id: ${id}\ndata: ${typeof payload === "string" ? payload : JSON.stringify(payload)}\n\n`;

// A turn that asks for approval and then answers; both lines quote the conversation on purpose.
function secretTurn(interactionId) {
  return () => sse([
    frame(0, { object: "kotoyose.event", kind: "turn_started", turn_id: "t-1", interaction_id: interactionId }),
    frame(1, { object: "kotoyose.event", kind: "permission_request", request_id: "req-1", title: "Delete the SECRET-TITLE file" }),
    frame(2, { choices: [{ delta: { content: "SECRET-REPLY" } }] }),
    frame(3, "[DONE]"),
  ]);
}

/** Runs `body` with a fresh page environment; restores everything afterwards. */
async function withPage({ ipc = null, toast = false, hidden = false, focused = true } = {}, body) {
  const saved = {
    Notification: globalThis.Notification,
    document: globalThis.document,
    window: globalThis.window,
    location: globalThis.location,
    chatStream: api.chatStream,
    markChatSeen: api.markChatSeen,
    chatAttention: api.chatAttention,
  };
  const env = { browserToasts: [], ipcMessages: [], seen: [], docListeners: {}, winListeners: {}, permissionRequests: 0, focused };
  class FakeNotification {
    constructor(title, opts) { env.browserToasts.push({ title, opts }); }
    static permission = "default";
    static async requestPermission() { env.permissionRequests += 1; FakeNotification.permission = "granted"; return "granted"; }
  }
  globalThis.Notification = FakeNotification;
  globalThis.location = { hash: "#/chat" };
  globalThis.document = {
    hidden,
    hasFocus: () => env.focused,
    addEventListener(type, fn) { (env.docListeners[type] ??= []).push(fn); },
    removeEventListener(type, fn) { env.docListeners[type] = (env.docListeners[type] ?? []).filter((f) => f !== fn); },
  };
  globalThis.window = {
    focus() {},
    addEventListener(type, fn) { (env.winListeners[type] ??= []).push(fn); },
    removeEventListener(type, fn) { env.winListeners[type] = (env.winListeners[type] ?? []).filter((f) => f !== fn); },
  };
  if (ipc) {
    globalThis.window.ipc = { postMessage: (text) => env.ipcMessages.push(JSON.parse(text)) };
    globalThis.window.kotoyoseDesktop = Object.freeze({ version: "2.6.0", toast });
  }
  api.markChatSeen = async (key, id) => { env.seen.push([key, id]); return { conversation_key: key, seen_interaction_id: id }; };
  // The window comes back to the front without a visibility change (the desktop app behind another window).
  env.takeFocus = () => {
    env.focused = true;
    for (const fn of env.winListeners.focus ?? []) fn();
  };
  env.becomeVisible = () => {
    globalThis.document.hidden = false;
    for (const fn of env.docListeners.visibilitychange ?? []) fn();
  };
  turnStore._resetForTest();
  try {
    await body(env);
  } finally {
    turnStore._resetForTest();
    Object.assign(globalThis, { Notification: saved.Notification, document: saved.document, window: saved.window, location: saved.location });
    for (const key of ["Notification", "document", "window", "location"]) {
      if (saved[key] === undefined) delete globalThis[key];
    }
    api.chatStream = saved.chatStream;
    api.markChatSeen = saved.markChatSeen;
    api.chatAttention = saved.chatAttention;
  }
}

test("in_the_app_with_toasts_notifications_go_to_the_app_only_and_carry_no_conversation_text", async () => {
  await withPage({ ipc: true, toast: true, hidden: true }, async (env) => {
    api.chatStream = secretTurn(40);
    turnStore.start({ conversationKey: "chat:bg", prompt: "SECRET-PROMPT", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.browserToasts, [], "the browser notification is not used");
    assert.equal(env.permissionRequests, 0, "no permission prompt either");
    assert.deepEqual(env.ipcMessages.map((m) => [m.type, m.kind]), [["notify", "approval"], ["notify", "completed"]]);
    for (const message of env.ipcMessages) {
      assert.equal(message.body, "");
      assert.equal(message.conversation_key, "chat:bg");
      assert.ok(!JSON.stringify(message).includes("SECRET"), "no title, prompt or reply text is sent");
    }
    assert.equal(env.ipcMessages[0].tag, "approval:req-1");
  });
});

test("in_the_app_without_toast_support_the_browser_notification_is_kept", async () => {
  await withPage({ ipc: true, toast: false, hidden: true }, async (env) => {
    api.chatStream = secretTurn(41);
    turnStore.start({ conversationKey: "chat:bg", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.browserToasts.map((t) => t.title), ["Approval required", "Reply ready"]);
    assert.equal(env.permissionRequests, 1);
    assert.deepEqual(env.ipcMessages, []);
  });
});

test("in_a_browser_the_notification_options_are_as_before", async () => {
  await withPage({ ipc: false, hidden: true }, async (env) => {
    api.chatStream = secretTurn(42);
    turnStore.start({ conversationKey: "chat:bg", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.equal(env.browserToasts.length, 2);
    for (const { opts } of env.browserToasts) {
      assert.deepEqual(Object.keys(opts).sort(), ["body", "tag"], "kind and conversationKey are for the app and are not passed on");
    }
    assert.equal(env.ipcMessages.length, 0);
  });
});

test("a_turn_that_ends_while_in_view_is_reported_read_once_in_the_browser_too", async () => {
  await withPage({ ipc: false, hidden: false }, async (env) => {
    api.chatStream = secretTurn(77);
    turnStore.setOpenConversation("chat:open");
    turnStore.start({ conversationKey: "chat:open", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 77]]);
    // Coming back into view must not send the same position again.
    for (const fn of env.docListeners.visibilitychange ?? []) fn();
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 77]]);
    assert.equal(env.browserToasts.length, 0);
  });
});

test("a_turn_that_ends_out_of_view_is_reported_when_the_window_comes_back", async () => {
  await withPage({ ipc: false, hidden: true }, async (env) => {
    api.chatStream = secretTurn(78);
    turnStore.setOpenConversation("chat:open");
    turnStore.start({ conversationKey: "chat:open", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.seen, [], "not read while the window is hidden");
    env.becomeVisible();
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 78]]);
  });
});

test("another_conversation_in_the_background_is_not_reported", async () => {
  await withPage({ ipc: false, hidden: false }, async (env) => {
    api.chatStream = secretTurn(79);
    turnStore.setOpenConversation("chat:other");
    turnStore.start({ conversationKey: "chat:bg", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.seen, []);
  });
});

test("loaded_history_is_reported_in_view_and_remembered_out_of_view", async () => {
  await withPage({ ipc: false, hidden: false }, async (env) => {
    turnStore.setOpenConversation("chat:old");
    turnStore.noteHistory("chat:old", 55);
    turnStore.noteHistory("chat:old", 55);
    turnStore.noteHistory("chat:old", null);
    turnStore.noteHistory("", 60);
    turnStore.noteHistory("chat:not-open", 90);
    await flush();
    assert.deepEqual(env.seen, [["chat:old", 55]], "once, and only the open conversation");

    globalThis.document.hidden = true;
    turnStore.noteHistory("chat:old", 56);
    await flush();
    assert.deepEqual(env.seen, [["chat:old", 55]]);
    env.becomeVisible();
    await flush();
    assert.deepEqual(env.seen, [["chat:old", 55], ["chat:old", 56]]);
  });
});

test("the_conversation_in_view_is_the_open_one_only_while_the_window_is_visible", async () => {
  await withPage({ ipc: false, hidden: false }, async () => {
    assert.equal(turnStore.visibleConversation(), null);
    turnStore.setOpenConversation("chat:a");
    assert.equal(turnStore.visibleConversation(), "chat:a");
    globalThis.document.hidden = true;
    assert.equal(turnStore.visibleConversation(), null);
    const heard = [];
    const stop = turnStore.onOpenConversation(() => heard.push(turnStore.visibleConversation()));
    globalThis.document.hidden = false;
    turnStore.setOpenConversation("chat:b");
    turnStore.setOpenConversation(null);
    stop();
    turnStore.setOpenConversation("chat:c");
    assert.deepEqual(heard, ["chat:b", null]);
  });
});

test("in_a_browser_the_attention_feed_fills_the_list_marks_and_sends_nothing_to_an_app", async () => {
  await withPage({ ipc: false }, async (env) => {
    api.chatAttention = async () => ({
      counts: { approvals: 0, questions: 0, unread: 1, total: 1 },
      items: [{ kind: "unread", conversation_key: "chat:other", interaction_id: 8, status: "completed" }],
    });
    const stop = startAttentionFeed();
    try {
      await flush();
      assert.equal(conversationMarks.get("chat:other")?.unread, 8);
      assert.deepEqual(env.ipcMessages, []);
    } finally {
      stop();
      conversationMarks.clear();
    }
  });
});

test("the_feed_tells_how_many_chats_are_at_work_and_none_once_signed_out", async () => {
  await withPage({ ipc: false }, async () => {
    const heard = [];
    const answers = [{ ...attention([]), running: 2 }, attention([]), new ApiError(401, "signed out")];
    api.chatAttention = async () => {
      const next = answers.shift();
      if (next instanceof Error) throw next;
      return next;
    };
    const clock = manualTimers();
    const stop = startAttentionFeed({ onRunning: (count) => heard.push(count), setTimer: clock.setTimer, clearTimer: clock.clearTimer });
    await flush();
    await clock.fire();
    await clock.fire();
    stop();
    assert.deepEqual(heard, [2, 0, 0], "an older Host does not say");
  });
});

test("a_lapsed_session_clears_the_list_marks", async () => {
  await withPage({ ipc: false }, async () => {
    conversationMarks.update({ items: [{ kind: "unread", conversation_key: "chat:other", interaction_id: 8 }] });
    api.chatAttention = async () => { throw new ApiError(401, "signed out"); };
    const stop = startAttentionFeed();
    await flush();
    stop();
    assert.equal(conversationMarks.get("chat:other"), null);
  });
});

/** Timers the test fires by hand. */
function manualTimers() {
  const timers = [];
  return {
    timers,
    setTimer: (fn, ms) => { const timer = { fn, ms, live: true }; timers.push(timer); return timer; },
    clearTimer: (timer) => { if (timer) timer.live = false; },
    live: () => timers.filter((timer) => timer.live),
    async fire(ms) {
      const timer = timers.find((t) => t.live && (ms === undefined || t.ms === ms));
      assert.ok(timer, `a timer (${ms}) is pending`);
      timer.live = false;
      timer.fn();
      await flush();
    },
  };
}

const attention = (items, counts) => ({
  counts: counts ?? { approvals: 0, questions: 0, unread: items.length, total: items.length },
  items,
});

test("the_feed_marks_a_reply_read_only_up_to_what_the_page_shows_and_asks_for_the_rest", async () => {
  await withPage({ ipc: true, toast: true, hidden: false }, async (env) => {
    const clock = manualTimers();
    const requests = [];
    api.chatAttention = async (options) => {
      requests.push(options);
      return attention([{ kind: "unread", conversation_key: "chat:open", interaction_id: 33, status: "completed" }]);
    };
    const reloads = [];
    const stopListening = turnStore.onCompletedTurn((key, item) => reloads.push([key, item]));
    turnStore.setOpenConversation("chat:open");
    turnStore.noteHistory("chat:open", 30);
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 30]]);

    const stop = startAttentionFeed({ setTimer: clock.setTimer, clearTimer: clock.clearTimer });
    await flush();
    assert.deepEqual(requests, [{ redirectOnUnauthorized: false }], "a lapsed session must not redirect the page");
    assert.deepEqual(env.ipcMessages, [{
      type: "attention",
      counts: { approvals: 0, questions: 0, unread: 1, total: 1 },
      new_items: 0,
    }]);
    assert.deepEqual(env.seen, [["chat:open", 30]], "33 is not on screen yet, so it is not sent");
    assert.deepEqual(reloads, [["chat:open", null]], "the page is asked to read the history again");

    // The reload shows 33: that reports it.
    turnStore.noteHistory("chat:open", 33);
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 30], ["chat:open", 33]]);
    // The Host's count changes once it has the position, so the feed reads again after its short pause.
    await clock.fire(300);
    assert.equal(requests.length, 2);
    assert.deepEqual(env.seen, [["chat:open", 30], ["chat:open", 33]], "the same position is not sent a second time");

    stop();
    stopListening();
    assert.equal(clock.live().length, 0);
    const posted = env.ipcMessages.length;
    turnStore.setOpenConversation("chat:elsewhere");
    await flush();
    assert.equal(env.ipcMessages.length, posted, "stopped for good");
  });
});

test("a_conversation_whose_history_is_not_loaded_is_never_reported_read", async () => {
  await withPage({ ipc: true, toast: true, hidden: false }, async (env) => {
    const clock = manualTimers();
    api.chatAttention = async () => attention([{ kind: "unread", conversation_key: "chat:open", interaction_id: 33, status: "completed" }]);
    const stop = startAttentionFeed({ setTimer: clock.setTimer, clearTimer: clock.clearTimer });
    await flush();
    // Opening it: nothing is shown until the history is read, and a failed read never calls noteHistory.
    turnStore.setOpenConversation("chat:open");
    await flush();
    await clock.fire(15_000);
    assert.deepEqual(env.seen, []);
    // An earlier visit's history does not count for a new one.
    turnStore.noteHistory("chat:open", 20);
    turnStore.setOpenConversation(null);
    turnStore.setOpenConversation("chat:open");
    assert.equal(turnStore.shownPosition("chat:open"), null);
    env.seen.length = 0;
    await clock.fire();
    assert.deepEqual(env.seen, []);
    // An empty history (no turns) has no id to report.
    turnStore.noteHistory("chat:open", null);
    assert.deepEqual(env.seen, []);
    stop();
  });
});

test("a_turn_listed_by_the_host_but_not_shown_yet_is_not_reported_by_opening_the_conversation", async () => {
  await withPage({ ipc: false, hidden: false }, async (env) => {
    const saved = api.chatTurns;
    api.chatTurns = async () => ({
      turns: [{ turn_id: "t-done", conversation_key: "chat:bg", interaction_id: 90, status: "completed", last_seq: 2, pending_approvals: [] }],
    });
    try {
      await turnStore.syncActiveTurns();
      turnStore.setOpenConversation("chat:bg");
      await flush();
      assert.deepEqual(env.seen, [], "the seeded record is not on screen until the history is read");
      assert.equal(turnStore.shownPosition("chat:bg"), null);
      turnStore.noteHistory("chat:bg", 90);
      await flush();
      assert.deepEqual(env.seen, [["chat:bg", 90]]);
    } finally {
      api.chatTurns = saved;
    }
  });
});

test("the_shown_position_is_the_newer_of_the_history_and_the_live_turn", async () => {
  await withPage({ ipc: false, hidden: false }, async () => {
    api.chatStream = secretTurn(77);
    turnStore.setOpenConversation("chat:open");
    turnStore.noteHistory("chat:open", 70);
    assert.equal(turnStore.shownPosition("chat:open"), 70);
    turnStore.start({ conversationKey: "chat:open", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.equal(turnStore.shownPosition("chat:open"), 77);
    assert.equal(turnStore.shownPosition("chat:none"), null);
  });
});

test("a_401_stops_the_feed_and_clears_the_badge_with_one_zero_message", async () => {
  await withPage({ ipc: true, toast: true, hidden: false }, async (env) => {
    const clock = manualTimers();
    let signedIn = true;
    api.chatAttention = async () => {
      if (!signedIn) throw new ApiError(401, "Authentication required");
      return attention([{ kind: "approval", request_id: "r1", conversation_key: "chat:x" }], { approvals: 1, questions: 0, unread: 0, total: 1 });
    };
    const stop = startAttentionFeed({ setTimer: clock.setTimer, clearTimer: clock.clearTimer });
    await flush();
    assert.equal(env.ipcMessages.at(-1).counts.total, 1);
    signedIn = false;
    await clock.fire(15_000);
    assert.deepEqual(env.ipcMessages.at(-1), {
      type: "attention",
      counts: { approvals: 0, questions: 0, unread: 0, total: 0 },
      new_items: 0,
    });
    assert.equal(env.ipcMessages.length, 2);
    assert.equal(clock.live().length, 0, "it does not read again");
    env.becomeVisible();
    await flush();
    assert.equal(env.ipcMessages.length, 2);
    stop();
  });
});

test("a_notification_without_a_kind_falls_back_to_the_browser_even_inside_the_app", async () => {
  await withPage({ ipc: true, toast: true, hidden: true }, async (env) => {
    globalThis.Notification.permission = "granted";
    notifications.show("Plain title", { body: "plain body", tag: "t" });
    notifications.show("Odd title", { kind: "other", conversationKey: "chat:a" });
    assert.deepEqual(env.browserToasts.map((t) => t.title), ["Plain title", "Odd title"]);
    assert.deepEqual(env.browserToasts[0].opts, { body: "plain body", tag: "t" });
    assert.deepEqual(env.ipcMessages, []);
    // With a kind it still goes to the app only.
    notifications.show("Reply ready", { kind: "completed", conversationKey: "chat:a", body: "text" });
    assert.equal(env.browserToasts.length, 2);
    assert.deepEqual(env.ipcMessages.map((m) => m.kind), ["completed"]);
  });
});

test("in_the_app_a_window_without_focus_is_out_of_view_although_the_document_is_not_hidden", async () => {
  await withPage({ ipc: true, toast: true, hidden: false, focused: false }, async (env) => {
    api.chatStream = secretTurn(80);
    turnStore.setOpenConversation("chat:open");
    assert.equal(turnStore.visibleConversation(), null);
    turnStore.start({ conversationKey: "chat:open", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.seen, [], "not read behind another window");
    assert.deepEqual(env.ipcMessages.map((m) => m.kind), ["approval", "completed"]);
    env.takeFocus();
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 80]]);
    assert.equal(turnStore.visibleConversation(), "chat:open");
    turnStore.setOpenConversation(null);
    assert.deepEqual(env.winListeners.focus, [], "the focus listener is removed with the visibility one");
  });
});

test("in_a_browser_focus_does_not_decide_whether_the_tab_is_in_view", async () => {
  await withPage({ ipc: false, hidden: false, focused: false }, async (env) => {
    api.chatStream = secretTurn(81);
    turnStore.setOpenConversation("chat:open");
    assert.equal(turnStore.visibleConversation(), "chat:open");
    turnStore.start({ conversationKey: "chat:open", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.deepEqual(env.seen, [["chat:open", 81]]);
    assert.equal(env.browserToasts.length, 0);
    assert.equal(env.winListeners.focus, undefined);
  });
});

test("a_toast_carries_the_conversation_title_but_not_the_prompt_standing_in_for_it", async () => {
  await withPage({ ipc: true, toast: true, hidden: true }, async (env) => {
    const run = async (key, extra) => {
      env.ipcMessages.length = 0;
      api.chatStream = secretTurn(82);
      turnStore.start({ conversationKey: key, body: { model: "m", stream: true, messages: [] }, ...extra });
      await flush();
      assert.equal(env.ipcMessages.length, 2);
      return env.ipcMessages.map((m) => m.conversation_title);
    };
    assert.deepEqual(
      await run("chat:titled", { title: "Fix the build", prompt: "SECRET-PROMPT" }),
      ["Fix the build", "Fix the build"],
    );
    // A new conversation is titled after its first prompt, and an unnamed one after its key.
    assert.deepEqual(
      await run("chat:new", { title: "SECRET-PROMPT", prompt: "\n  SECRET-PROMPT  \nmore" }),
      [undefined, undefined],
    );
    assert.deepEqual(await run("chat:unnamed", { title: "chat:unnamed", prompt: "SECRET-PROMPT" }), [undefined, undefined]);
    assert.ok(!JSON.stringify(env.ipcMessages).includes("SECRET"));
    // A turn this page did not send (queued, woken, after a reload) has no title of its own: the list's name is used.
    turnStore.noteTitles([
      { conversation_key: "chat:listed", title: "First words", auto_title: "Release plan" },
      { conversation_key: "chat:renamed", title: "First words", auto_title: "Release plan", custom_title: "Ship it" },
      { conversation_key: "chat:fresh", title: "SECRET-PROMPT" },
    ]);
    assert.deepEqual(await run("chat:listed", {}), ["Release plan", "Release plan"]);
    assert.deepEqual(await run("chat:renamed", { title: "Release plan", prompt: "x" }), ["Ship it", "Ship it"]);
    assert.deepEqual(await run("chat:fresh", { title: "SECRET-PROMPT", prompt: "SECRET-PROMPT" }), [undefined, undefined]);
    // The browser's own notification is not given the field.
    env.ipcMessages.length = 0;
    globalThis.window.kotoyoseDesktop = Object.freeze({ version: "2.6.0", toast: false });
    globalThis.Notification.permission = "granted";
    notifications.show("Reply ready", { kind: "completed", conversationTitle: "Fix the build", tag: "t" });
    assert.deepEqual(env.browserToasts.at(-1).opts, { tag: "t" });
  });
});

/** An app window with toasts that the app then loses, with a Notification whose permission is not asked yet. */
async function withFailingToasts(body, { answer = "granted" } = {}) {
  await withPage({ ipc: true, toast: true, hidden: true }, async (env) => {
    const win = { focus() {}, ipc: globalThis.window.ipc };
    injectAppScript(win, true);
    globalThis.window = win;
    let resolve;
    const prompt = new Promise((done) => { resolve = done; });
    env.shown = [];
    env.prompts = 0;
    class FakeNotification {
      constructor(title, opts) { this.title = title; this.opts = opts; env.shown.push(this); }
      close() {}
      static permission = "default";
      static requestPermission() { env.prompts += 1; return prompt; }
    }
    globalThis.Notification = FakeNotification;
    env.answer = async () => { FakeNotification.permission = answer; resolve(answer); await flush(); };
    const clock = manualTimers();
    env.startFeed = () => {
      api.chatAttention = async () => attention([]);
      return startAttentionFeed({ setTimer: clock.setTimer, clearTimer: clock.clearTimer });
    };
    await body(env);
  });
}

const failed = (id, extra = {}) => ({
  id, kind: "approval", conversation_title: "Fix the build", conversation_key: "chat:a", tag: `approval:${id}`, ...extra,
});

test("a_toast_the_app_could_not_show_is_shown_by_the_page_after_one_prompt", async () => {
  await withFailingToasts(async (env) => {
    const stop = env.startFeed();
    assert.equal(globalThis.window.kotoyoseDesktop.toast, true);
    globalThis.window.__kotoyoseToastOff(failed(1));
    assert.equal(globalThis.window.kotoyoseDesktop.toast, false);
    // A second one while the prompt is open, and the first one again (the app may report a toast twice).
    globalThis.window.__kotoyoseToastOff(failed(2, { kind: "completed", conversation_title: null, tag: null }));
    globalThis.window.__kotoyoseToastOff(failed(1));
    globalThis.window.__kotoyoseToastOff(null);
    assert.equal(env.prompts, 1);
    assert.deepEqual(env.shown, []);
    await env.answer();
    assert.deepEqual(env.shown.map((n) => [n.title, n.opts]), [
      ["Approval needed", { body: "Fix the build", tag: "approval:1" }],
      ["Reply ready", { body: "" }],
    ]);
    env.shown[0].onclick();
    assert.equal(globalThis.location.hash, "#/chat/chat%3Aa");
    // Nothing is shown for what the app cannot have sent.
    globalThis.window.__kotoyoseToastOff(failed(3, { kind: "other" }));
    assert.equal(env.shown.length, 2);
    stop();
    globalThis.window.__kotoyoseToastOff(failed(4));
    assert.equal(env.shown.length, 2, "the listener is removed with the feed");
  });
});

test("after_the_app_lost_toasts_the_pages_own_notifications_ask_once_and_show", async () => {
  await withFailingToasts(async (env) => {
    // A page loaded again after the failure: the app only lowers the flag.
    globalThis.window.__kotoyoseToastOff(null);
    assert.equal(env.prompts, 0, "nothing to show yet, so nothing is asked");
    api.chatStream = secretTurn(90);
    turnStore.start({ conversationKey: "chat:bg", body: { model: "m", stream: true, messages: [] } });
    await flush();
    assert.equal(env.prompts, 1);
    assert.deepEqual(env.shown, []);
    await env.answer();
    assert.deepEqual(env.shown.map((n) => n.title), ["Approval required", "Reply ready"]);
    assert.ok(env.ipcMessages.every((m) => m.type !== "notify"), "not sent to the app any more");
  });
});

test("a_refused_prompt_shows_nothing_and_is_not_asked_again", async () => {
  await withFailingToasts(async (env) => {
    const stop = env.startFeed();
    globalThis.window.__kotoyoseToastOff(failed(1));
    await env.answer();
    globalThis.window.__kotoyoseToastOff(failed(2));
    notifications.show("Reply ready", { kind: "completed" });
    await flush();
    assert.equal(env.prompts, 1);
    assert.deepEqual(env.shown, []);
    stop();
  }, { answer: "denied" });
});

test("in_a_browser_a_notification_without_permission_asks_nothing", async () => {
  await withPage({ ipc: false, hidden: true }, async (env) => {
    notifications.show("Reply ready", { kind: "completed" });
    await flush();
    assert.equal(env.permissionRequests, 0);
    assert.deepEqual(env.browserToasts, []);
  });
});
