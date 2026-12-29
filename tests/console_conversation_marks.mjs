// The mark at the left of a conversation row: a filled green dot for an unread reply, a yellow dot for a conversation
// that waits for the owner, also for turns this tab never followed.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { api } from "../assets/console/js/core/api.js";
import { mountSidebar, _resetForTest } from "../assets/console/js/pages/chat/sidebar.js";
import { conversationMarks, createConversationMarks, rowState } from "../assets/console/js/pages/chat/conversation-marks.js";
import { turnStore } from "../assets/console/js/pages/chat/turn-store.js";

installFakeDom();
globalThis.location = { hash: "#/chat" };
globalThis.history = { replaceState() {} };

const unread = (key, id, status = "completed") => ({ kind: "unread", conversation_key: key, interaction_id: id, status });
const waits = (key, kind, turn = "t-1") => ({ kind, conversation_key: key, turn_id: turn, request_id: `r-${key}-${kind}` });
const look = (state) => state.meta && [state.meta.tone, state.meta.label];

test("the Host's answer marks waiting yellow, unread green and an unread failure red", () => {
  const marks = createConversationMarks();
  marks.update({ items: [
    waits("a", "approval"), waits("q", "question"), waits("both", "question"), waits("both", "approval"),
    unread("both", 4), unread("u", 5), unread("f", 6, "failed"),
  ] });
  const of = (key) => look(rowState(null, marks.get(key)));
  assert.deepEqual(of("a"), ["warning", "Awaiting approval"]);
  assert.deepEqual(of("q"), ["warning", "Question waiting"]);
  assert.deepEqual(of("both"), ["warning", "Awaiting approval"]);
  assert.deepEqual(of("u"), ["positive", "Completed (unread)"]);
  assert.deepEqual(of("f"), ["negative", "Failed"]);
  assert.equal(of("none"), null);
});

test("a running turn keeps its ring over an older unread reply, and a reply being read has no dot", () => {
  const mark = { waiting: null, turnId: null, unread: 5, failed: false };
  assert.equal(rowState("running", mark).meta.tone, "ring-positive");
  assert.equal(rowState(null, mark, { inView: true }).meta, null);
});

test("an answer given in this tab wins over the Host's last answer about the same turn", () => {
  const mark = { waiting: "question", turnId: "t-1", unread: 0, failed: false };
  assert.equal(rowState("running", mark, { record: { turnId: "t-1", status: "running" } }).meta.tone, "ring-positive");
  assert.equal(rowState(null, mark, { record: { turnId: "t-1", status: "completed" } }).meta, null);
  assert.deepEqual(look(rowState("awaiting_approval", mark, { record: { turnId: "t-1", status: "awaiting_approval" } })),
    ["warning", "Question waiting"]);
  assert.equal(rowState(null, mark, { record: { turnId: "t-0", status: "completed" } }).meta.tone, "warning", "a newer turn waits");
});

test("a chat stopped by a usage limit is blue while it goes on by itself, and yellow when it asks", () => {
  const marks = createConversationMarks();
  const at = new Date(Date.now() + 3_600_000).toISOString();
  marks.update({
    items: [unread("both", 4, "failed"), waits("w", "approval")],
    limits: {
      auto: { state: "waiting", resume_at: at, resets_at: at }, checking: { state: "checking" },
      ask: { state: "ask", resets_at: at }, both: { state: "waiting", resume_at: at, resets_at: at },
      w: { state: "waiting", resume_at: at, resets_at: at },
    },
  });
  const of = (key, status = null) => rowState(status, marks.get(key));
  assert.equal(of("auto").meta.tone, "scheduled");
  assert.match(of("auto").meta.label, /^Usage limit reached\. This chat continues by itself at /);
  assert.equal(of("auto").running, false);
  assert.equal(of("checking").meta.tone, "scheduled");
  assert.equal(of("ask").meta.tone, "warning");
  assert.equal(of("both").meta.tone, "scheduled", "over the failure the limit itself caused");
  assert.equal(of("auto", "failed").meta.tone, "scheduled", "also over the tab's own record of it");
  assert.equal(of("auto", "running").meta.tone, "ring-positive", "it went on");
  assert.deepEqual(look(of("w")), ["warning", "Awaiting approval"]);
  marks.settle("both", 4);
  assert.equal(of("both").meta.tone, "scheduled", "reading the failure keeps the plan");
});

test("the open chat's own news about its limit changes the mark at once", () => {
  const marks = createConversationMarks();
  let changes = 0;
  marks.onChange(() => { changes += 1; });
  marks.setLimit("a", null);
  assert.equal(changes, 0);
  marks.setLimit("a", { state: "waiting", resume_at: null, resets_at: null });
  assert.equal(rowState(null, marks.get("a")).meta.tone, "scheduled");
  marks.setLimit("a", null);
  assert.equal(marks.get("a"), null);
  assert.equal(changes, 2);
  marks.update({ items: [unread("u", 5)] });
  marks.setLimit("u", { state: "ask" });
  marks.setLimit("u", null);
  assert.equal(marks.get("u").unread, 5, "the unread reply stays");
});

test("a confirmed read drops the dot at once and a late older answer cannot bring it back", () => {
  const marks = createConversationMarks();
  let changes = 0;
  marks.onChange(() => { changes += 1; });
  marks.update({ items: [unread("u", 5)] });
  marks.update({ items: [unread("u", 5)] });
  assert.equal(changes, 1, "the same answer redraws nothing");
  marks.settle("u", 4);
  assert.equal(marks.get("u").unread, 5, "a newer reply stays unread");
  marks.settle("u", 5);
  assert.equal(marks.get("u"), null);
  marks.update({ items: [unread("u", 5)] });
  assert.equal(marks.get("u"), null);
  marks.update({ items: [unread("u", 6)] });
  assert.equal(marks.get("u").unread, 6);
  marks.clear();
  assert.equal(marks.get("u"), null);
});

test("the list draws the dots for conversations this tab never followed, and removes them", async (t) => {
  _resetForTest();
  turnStore._resetForTest();
  api.projects = async () => ({ projects: [] });
  api.sessions = async () => ({
    items: ["u", "q", "idle"].map((key) => ({ conversation_key: key, title: `chat ${key}`, last_seen_at: "2026-12-23T00:00:00Z" })),
    total: 3,
  });
  const chat = { isAlive: () => true, main: document.body, catalog: { aliases: [] }, resetToNewChat() {} };
  const sidebar = mountSidebar(chat);
  document.body.append(sidebar.node);
  t.after(() => { sidebar.cleanup(); sidebar.node.remove(); conversationMarks.clear(); });
  await chat.loadSessions();
  await flush();
  const dotOf = (key) => {
    const row = sidebar.node.all("a").find((a) => a.textContent.includes(`chat ${key}`));
    return row.all("span").find((n) => /^dot /.test(n.className))?.className ?? null;
  };
  assert.equal(dotOf("u"), null);
  conversationMarks.update({ items: [unread("u", 5), waits("q", "question")] });
  assert.equal(dotOf("u"), "dot positive");
  assert.equal(dotOf("q"), "dot warning");
  assert.equal(dotOf("idle"), null);
  conversationMarks.settle("u", 5);
  assert.equal(dotOf("u"), null);
});
