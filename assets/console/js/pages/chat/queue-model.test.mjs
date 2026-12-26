import assert from "node:assert/strict";
import { test } from "node:test";
import {
  draftWithoutSent, enterQueues, holdBandText, holdReasonText, itemView, limitBand, queueBlockedReason, queueErrorText, queueSettings, queueState,
  queueVisible, queuedDividerModel, removeSent, sendAction, sendButtonFace, steerOutcome, stopElapsedMs, stopShownSince,
  stopTooSoon, withdrawErrorText,
} from "./queue-model.js";

test("sendAction: Queue only while running with something to send that can be queued", () => {
  assert.equal(sendAction({ streaming: false, hasContent: true }), "send");
  assert.equal(sendAction({ streaming: false, hasContent: false }), "send");
  assert.equal(sendAction({ streaming: true, hasContent: true }), "queue");
  assert.equal(sendAction({ streaming: true, hasContent: false }), "stop");
  assert.equal(sendAction({ streaming: true, stopping: true, hasContent: true }), "stopping");
  assert.equal(sendAction({ streaming: true, hasContent: true, queueBlocked: "x" }), "stop", "a running turn can always be stopped");
});

test("queueBlockedReason names why the text cannot wait in the queue (empty: it can)", () => {
  assert.equal(queueBlockedReason({}), "");
  assert.match(queueBlockedReason({ forkOnSend: true }), /new conversation/);
  assert.match(queueBlockedReason({ loading: true }), /still loading/);
  assert.match(queueBlockedReason({ deleting: true }), /deleted/);
  assert.match(queueBlockedReason({ forking: true }), /starting/);
  assert.match(queueBlockedReason({ noModel: true }), /no model/);
  assert.match(queueBlockedReason({ imageUnsupported: true }), /images/);
  assert.equal(queueBlockedReason({ selectionReason: "Choose a place" }), "Choose a place");
  assert.equal(queueBlockedReason({ forkBlocked: "Cannot hand off" }), "Cannot hand off");
  assert.equal(queueBlockedReason({ forkBlocked: null }), "");
});

test("sendButtonFace: Stop is always enabled and says why Queue is off; Queue is the send face", () => {
  assert.deepEqual(sendButtonFace({ action: "stop", blocked: true }), { glyph: "■", label: "Stop", danger: true, disabled: false, title: "Stop" });
  assert.equal(sendButtonFace({ action: "stop", hasContent: true, queueBlocked: "no model is selected" }).title,
    "Stop (cannot queue: no model is selected)");
  assert.equal(sendButtonFace({ action: "stop", hasContent: false, queueBlocked: "x" }).title, "Stop", "nothing typed: nothing to explain");
  assert.equal(sendButtonFace({ action: "stopping" }).disabled, true);
  const queue = sendButtonFace({ action: "queue" });
  assert.deepEqual([queue.glyph, queue.label, queue.danger, queue.disabled], ["↑", "Queue", false, false]);
  assert.equal(sendButtonFace({ action: "send", forkOnSend: true }).label, "Fork & send");
  assert.equal(sendButtonFace({ action: "send", blocked: true }).disabled, true);
});

test("removeSent takes out what was queued and keeps what was typed meanwhile", () => {
  assert.equal(removeSent("hello", "hello"), "");
  assert.equal(removeSent("hello more", "hello"), "more");
  assert.equal(removeSent("hello\n\nmore", "hello"), "more");
  assert.equal(removeSent("before hello after", "hello"), "before\nafter");
  assert.equal(removeSent("changed", "hello"), "changed", "not found: left alone");
  assert.equal(removeSent("", "hello"), "");
});

test("draftWithoutSent drops the queued text and attachments from a stored draft", () => {
  const file = { kind: "text", name: "a.txt", size: 3, text: "abc" };
  const other = { kind: "text", name: "b.txt", size: 1, text: "b" };
  assert.equal(draftWithoutSent({ text: "hi", attachments: [{ ...file }] }, "hi", [file]), null, "all sent: no draft");
  assert.deepEqual(draftWithoutSent({ text: "hi more", attachments: [{ ...file }, other] }, "hi", [file]),
    { text: "more", attachments: [other] });
  assert.equal(draftWithoutSent(null, "x", []), null);
});

test("enterQueues only when the button would queue", () => {
  assert.equal(enterQueues({ action: "queue", disabled: false }), true);
  assert.equal(enterQueues({ action: "queue", disabled: true }), false);
  assert.equal(enterQueues({ action: "stop", disabled: false }), false);
  assert.equal(enterQueues({ action: "send", disabled: false }), false);
});

test("queueSettings keeps what a normal send carries and asks for approvals", () => {
  assert.deepEqual(queueSettings({ model: "boss", selection: { approval: "ask-all" }, cwd: "/w" }),
    { model: "boss", selection: { approval: "ask-all" }, cwd: "/w", approvals: true });
  assert.deepEqual(queueSettings({ model: "boss" }), { model: "boss", selection: null, cwd: null, approvals: true });
});

test("every hold reason reads as a short sentence; an unknown one stays generic", () => {
  for (const reason of ["failed", "stopped", "timeout", "approval_denied", "host_restart", "start_failed", "steer_unconfirmed"]) {
    assert.match(holdBandText({ reason }), /^Queued messages are on hold \(.+\)$/);
    assert.doesNotMatch(holdReasonText(reason), /_/);
  }
  assert.equal(holdBandText({ reason: "stopped" }), "Queued messages are on hold (the last turn was stopped)");
  assert.equal(holdBandText({ reason: "from_the_future" }), "Queued messages are on hold (sending paused)");
  assert.equal(holdBandText(null), null);
});

test("itemView: one line of the text, counts of files and images", () => {
  assert.deepEqual(itemView({ id: 3, text: "a\n  b", attachments: 1, images: 0, edited_at: null }),
    { id: 3, preview: "a b", full: "a\n  b", counts: "1 file", edited: false });
  assert.equal(itemView({ id: 1, text: "x", attachments: 2, images: 1 }).counts, "2 files · 1 image");
  assert.equal(itemView({ id: 1, text: "", images: 1 }).preview, "(attachments only)");
  assert.equal(itemView({ id: 1, text: "" }).preview, "(empty)");
  const long = itemView({ id: 1, text: "x".repeat(200) }).preview;
  assert.equal(long.length, 81);
  assert.ok(long.endsWith("…"));
  assert.equal(itemView({ id: 1, text: "x", edited_at: "t" }).edited, true);
});

test("queueState tolerates a missing or odd answer; the strip shows when there is something", () => {
  assert.deepEqual(queueState(null), { items: [], held: null, idle: true, steers: [], limit: null });
  assert.equal(queueVisible(queueState(null)), false);
  assert.equal(queueVisible(queueState({ items: [{ id: 1 }] })), true);
  assert.equal(queueVisible(queueState({ items: [], held: { reason: "failed" } })), true);
  assert.equal(queueState({ items: [], idle: false }).idle, false);
});

test("queuedDividerModel reads the turn's metadata (history) or the record (live)", () => {
  assert.deepEqual(queuedDividerModel({ metadata: { queued: 3 } }), { text: "3 queued messages", tone: "neutral" });
  assert.equal(queuedDividerModel({ metadata: { queued: 1 } }).text, "1 queued message");
  assert.equal(queuedDividerModel({ queued: 2 }).text, "2 queued messages");
  for (const source of [null, {}, { metadata: {} }, { metadata: { queued: 0 } }, { metadata: { queued: "2" } }]) {
    assert.equal(queuedDividerModel(source), null);
  }
});

test("queueErrorText names the refusals it knows", () => {
  assert.match(queueErrorText("queue_full"), /full/);
  assert.match(queueErrorText("queue_too_large"), /8 MiB/);
  assert.equal(queueErrorText("other"), null);
});

test("steer_unconfirmed holds the message and gives a short cause, like the other reasons", () => {
  assert.equal(holdBandText({ reason: "steer_unconfirmed" }),
    "Queued messages are on hold (a mid-turn message may not have reached the agent)");
  assert.doesNotMatch(holdBandText({ reason: "steer_unconfirmed" }), /sending paused/, "a known reason gets its own sentence");
});

test("steerOutcome: steered carries the id to take it back with; queued carries the hold and the flush", () => {
  assert.deepEqual(steerOutcome({ handled: "steered", confirmed: true, steer_id: "s1" }), { handled: "steered", steerId: "s1" });
  assert.deepEqual(steerOutcome({ handled: "steered", confirmed: false }), { handled: "steered", steerId: null }, "an old Host gives none");
  assert.deepEqual(steerOutcome({ handled: "queued", queue_id: 4, flushed: false }), { handled: "queued", held: null, flushed: false });
  assert.deepEqual(steerOutcome({ handled: "queued", queue_id: 4, flushed: true, held: "steer_unconfirmed" }),
    { handled: "queued", held: "steer_unconfirmed", flushed: true });
  assert.equal(steerOutcome({ handled: "queued", held: "" }).held, null, "an empty reason is no hold");
  assert.equal(steerOutcome({ handled: "other" }), null, "an unknown answer decides nothing");
  assert.equal(steerOutcome(null), null);
});

test("steers: kept in the order sent; absent or malformed is empty; they make the strip visible by themselves", () => {
  assert.deepEqual(queueState({ items: [] }).steers, [], "an old answer has none");
  assert.deepEqual(queueState({ steers: "x" }).steers, []);
  const state = queueState({
    steers: [{ id: "b", turn_id: "t", text: "second", withdrawable: true }, { id: "a", turn_id: "t", text: "first" }, null, { id: 3 }],
  });
  assert.deepEqual(state.steers, [
    { id: "b", turn_id: "t", text: "second", withdrawable: true }, { id: "a", turn_id: "t", text: "first", withdrawable: false },
  ]);
  assert.equal(queueVisible(state), true);
  assert.equal(queueVisible(queueState({})), false);
});

test("withdrawErrorText: the two refusals of a removal; others keep the server's message", () => {
  assert.equal(withdrawErrorText("already_delivered"), "Already sent to the agent, so it can no longer be changed.");
  assert.equal(withdrawErrorText("unconfirmed"), "Could not confirm the removal. It may still reach the agent.");
  assert.equal(withdrawErrorText("not_withdrawable"), null);
});

test("stopShownSince keeps the moment this conversation's button became Stop", () => {
  const first = stopShownSince(null, { key: "a", mode: "stop", now: 100 });
  assert.deepEqual(first, { key: "a", at: 100 });
  assert.equal(stopShownSince(first, { key: "a", mode: "stop", now: 900 }), first, "still Stop: the origin stays");
  assert.equal(stopShownSince(first, { key: "a", mode: "stopping", now: 900 }), first, "a failed Stop can be pressed again at once");
  assert.equal(stopShownSince(first, { key: "b", mode: "stopping", now: 900 }), null);
  assert.equal(stopShownSince(first, { key: "a", mode: "queue", now: 900 }), null);
  assert.equal(stopShownSince(first, { key: "a", mode: "send", now: 900 }), null);
  assert.deepEqual(stopShownSince(first, { key: "b", mode: "stop", now: 900 }), { key: "b", at: 900 }, "another conversation");
});

test("a Stop is too soon only within 1000 ms of the button becoming Stop", () => {
  const shown = { key: "a", at: 100 };
  assert.equal(stopElapsedMs(shown, { key: "a", now: 1099.4 }), 999);
  assert.equal(stopTooSoon(999), true);
  assert.equal(stopElapsedMs(shown, { key: "a", now: 1100 }), 1000);
  assert.equal(stopTooSoon(1000), false);
  assert.equal(stopElapsedMs(null, { key: "a", now: 5 }), null);
  assert.equal(stopElapsedMs(shown, { key: "b", now: 5 }), null);
  assert.equal(stopTooSoon(null), false, "an unknown origin never blocks a Stop");
});

test("a chat a usage limit stopped says when it goes on and what can be done", () => {
  const now = new Date(2026, 11, 26, 13, 0);
  const today = new Date(2026, 11, 26, 15, 1).toISOString();
  const later = new Date(2026, 11, 29, 3, 0).toISOString();
  assert.equal(limitBand(null, now), null);
  assert.deepEqual(limitBand({ state: "checking" }, now),
    { text: "Usage limit reached. Checking when it resets…", actions: ["cancel"] });
  assert.deepEqual(limitBand({ state: "waiting", resume_at: today, resets_at: today }, now),
    { text: "Usage limit reached. This chat continues by itself at 3:01 PM.", actions: ["now", "cancel"] });
  assert.equal(limitBand({ state: "waiting", resume_at: today, resets_at: null }, now).text,
    "Usage limit reached. The reset time is unknown. Trying again at 3:01 PM.");
  assert.deepEqual(limitBand({ state: "ask", resets_at: later }, now),
    { text: "Usage limit reached. It resets at Dec 29, 3:00 AM. Continue this chat then?", actions: ["wait", "now", "cancel"] });
  assert.deepEqual(limitBand({ state: "ask", resets_at: null }, now),
    { text: "Usage limit reached. The reset time is unknown.", actions: ["now", "cancel"] });
  assert.equal(queueVisible(queueState({ limit: { state: "checking" } })), true);
});
