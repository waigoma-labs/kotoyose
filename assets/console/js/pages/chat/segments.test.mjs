import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SEGMENT_TYPE,
  appendSegmentText,
  appendSegmentThinking,
  applySegmentEvent,
  buildSegments,
  createSegmentBuilder,
  hasTextSegment,
  markSegmentTextBlock,
  textOnlySegments,
} from "./segments.js";
import { applyTurnFrame, createTurnRecord } from "./turn-reducer.js";

const row = (seq, type, extra = {}) => ({ seq, kind: type, payload: { type, ...extra } });
const shape = (items) => items.map((segment) => (segment.type === SEGMENT_TYPE.TOOLS
  ? { type: segment.type, ids: segment.ids }
  : { type: segment.type, text: segment.text }));

test("segments keep arrival order and coalesce consecutive items of one type", () => {
  const items = buildSegments([
    row(0, "thinking_delta", { text: "Plan " }),
    row(1, "thinking_delta", { text: "it." }),
    row(2, "text_delta", { text: "Let me " }),
    row(3, "text_delta", { text: "look." }),
    row(4, "tool_call", { id: "a", name: "Read" }),
    row(5, "tool_call", { id: "b", name: "Bash" }),
    row(6, "text_delta", { text: "Found it." }),
    row(7, "tool_call", { id: "c", name: "Edit" }),
  ]);
  assert.deepEqual(shape(items), [
    { type: "thinking", text: "Plan it." },
    { type: "text", text: "Let me look." },
    { type: "tools", ids: ["a", "b"] },
    { type: "text", text: "Found it." },
    { type: "tools", ids: ["c"] },
  ]);
});

test("a tool update or result lands in the group that owns its id and never opens a group", () => {
  const items = buildSegments([
    row(0, "tool_call", { id: "a", name: "Bash" }),
    row(1, "text_delta", { text: "Waiting." }),
    row(2, "tool_call", { id: "b", name: "Read" }),
    row(3, "tool_result", { id: "a", ok: true }),
    row(4, "tool_call_update", { id: "b", status: "completed" }),
  ]);
  assert.deepEqual(shape(items), [
    { type: "tools", ids: ["a"] },
    { type: "text", text: "Waiting." },
    { type: "tools", ids: ["b"] },
  ]);
  assert.equal(items[0].events.length, 2, "the result joins the first group");
  assert.equal(items[2].events.length, 2, "the update joins the second group");
});

test("controls (usage, permission_request, done, run_target) never produce a segment", () => {
  const items = buildSegments([
    row(0, "run_target", { model_ref: "claude/opus" }),
    row(1, "usage", { prompt_tokens: 1 }),
    row(2, "permission_request", { request_id: "r1", tool_call_id: "a" }),
    row(3, "done", {}),
  ]);
  assert.deepEqual(items, []);
});

test("a text block change joins the current text segment but a tool between starts a new one", () => {
  const joined = buildSegments([
    row(0, "text_delta", { text: "One.", block: "b1" }),
    row(1, "text_delta", { text: "Two.", block: "b2" }),
  ]);
  assert.deepEqual(shape(joined), [{ type: "text", text: "One.\n\nTwo." }]);

  const split = buildSegments([
    row(0, "text_delta", { text: "One.", block: "b1" }),
    row(1, "tool_call", { id: "a", name: "Bash" }),
    row(2, "text_delta", { text: "Two.", block: "b2" }),
  ]);
  assert.deepEqual(shape(split), [
    { type: "text", text: "One." },
    { type: "tools", ids: ["a"] },
    { type: "text", text: "Two." },
  ]);

  const absent = buildSegments([
    row(0, "text_delta", { text: "A" }),
    row(1, "text_delta", { text: "B" }),
  ]);
  assert.deepEqual(shape(absent), [{ type: "text", text: "AB" }], "an absent block never guesses a break");
});

test("text_block_start breaks only when the current segment is text", () => {
  const builder = createSegmentBuilder();
  markSegmentTextBlock(builder);
  assert.deepEqual(builder.items, [], "a boundary before any text creates nothing");
  appendSegmentText(builder, "One.");
  markSegmentTextBlock(builder);
  appendSegmentText(builder, "Two.");
  assert.deepEqual(shape(builder.items), [{ type: "text", text: "One.\n\nTwo." }]);
  appendSegmentThinking(builder, "hm");
  markSegmentTextBlock(builder);
  appendSegmentText(builder, "Three.");
  assert.deepEqual(shape(builder.items).map((item) => item.type), ["text", "thinking", "text"]);
});

test("a tool event without a known id joins the current tools segment or opens one", () => {
  const builder = createSegmentBuilder();
  applySegmentEvent(builder, { kind: "tool_call_update", id: "late" });
  applySegmentEvent(builder, { kind: "tool_call", title: "no id" });
  assert.equal(builder.items.length, 1);
  assert.deepEqual(builder.items[0].ids, ["late"]);
  assert.equal(builder.items[0].events.length, 2);
});

test("text only turns render one text segment and an empty text none", () => {
  assert.deepEqual(shape(textOnlySegments("Hello")), [{ type: "text", text: "Hello" }]);
  assert.deepEqual(textOnlySegments(""), []);
  assert.equal(hasTextSegment(textOnlySegments("Hello")), true);
  assert.equal(hasTextSegment(buildSegments([row(0, "tool_call", { id: "a" })])), false);
});

test("the live reducer and persisted history build the same segments", () => {
  const entry = {
    record: createTurnRecord({ conversationKey: "chat:seg" }),
    unread: false,
    cancelRequested: false,
    authoritativePendingIds: null,
    unseenPendingIds: null,
    snapshotSeq: null,
  };
  const kotoyose = (id, payload) => ({ id, event: "kotoyose", data: JSON.stringify({ object: "kotoyose.event", ...payload }) });
  const text = (id, content) => ({ id, event: "", data: JSON.stringify({ choices: [{ delta: { content } }] }) });
  const frames = [
    kotoyose(0, { kind: "turn_started", turn_id: "t1" }),
    kotoyose(1, { kind: "thinking_delta", text: "Plan." }),
    text(2, "I will check."),
    kotoyose(3, { kind: "tool_call", id: "a", name: "Bash", tool_kind: "execute" }),
    kotoyose(4, { kind: "tool_call", id: "b", name: "Bash", tool_kind: "execute" }),
    kotoyose(5, { kind: "tool_result", id: "a", ok: true }),
    kotoyose(6, { kind: "usage", prompt_tokens: 3 }),
    kotoyose(7, { kind: "text_block_start" }),
    text(8, "Both ran."),
    kotoyose(9, { kind: "thinking_delta", text: "More." }),
    kotoyose(10, { kind: "tool_call", id: "c", name: "Read" }),
  ];
  for (const frame of frames) applyTurnFrame(entry, frame);

  const history = buildSegments([
    row(0, "thinking_delta", { text: "Plan." }),
    row(1, "text_delta", { text: "I will check." }),
    row(2, "tool_call", { id: "a", name: "Bash", tool_kind: "execute" }),
    row(3, "tool_call", { id: "b", name: "Bash", tool_kind: "execute" }),
    row(4, "tool_result", { id: "a", ok: true }),
    row(5, "usage", { prompt_tokens: 3 }),
    row(6, "text_block_start", {}),
    row(7, "text_delta", { text: "Both ran." }),
    row(8, "thinking_delta", { text: "More." }),
    row(9, "tool_call", { id: "c", name: "Read" }),
  ]);
  assert.deepEqual(shape(entry.record.segments.items), shape(history));
  assert.deepEqual(entry.record.segments.items.map((s) => s.events?.length), history.map((s) => s.events?.length));
  // The flat views the metrics and Trajectory read are untouched.
  assert.equal(entry.record.text, "I will check.\n\nBoth ran.");
  assert.equal(entry.record.events.length, 4);
  assert.equal(entry.record.thinking, "Plan.More.");
});

test("user_steer sits between the text and the tools around it, live and from history", () => {
  const live = [
    { kind: "text_delta", text: "Checking." },
    { kind: "tool_call", id: "a", name: "Bash", tool_kind: "execute", title: "run a", status: "in_progress" },
    { kind: "user_steer", text: "use the other file" },
    { kind: "text_delta", text: "Done." },
  ];
  const builder = createSegmentBuilder();
  for (const raw of live) applySegmentEvent(builder, raw);
  assert.deepEqual(shape(builder.items), [
    { type: SEGMENT_TYPE.TEXT, text: "Checking." },
    { type: SEGMENT_TYPE.TOOLS, ids: ["a"] },
    { type: SEGMENT_TYPE.STEER, text: "use the other file" },
    { type: SEGMENT_TYPE.TEXT, text: "Done." },
  ]);

  // History stores the row as `{kind, payload}`: the same segments come out of it.
  const stored = [
    row(1, "text_delta", { text: "Checking." }),
    row(2, "tool_call", { id: "a", name: "Bash", tool_kind: "execute", title: "run a", status: "in_progress" }),
    { seq: 3, kind: "user_steer", payload: { type: "user_steer", text: "use the other file" } },
    row(4, "text_delta", { text: "Done." }),
  ];
  assert.deepEqual(shape(buildSegments(stored)), shape(builder.items));
});

test("user_steer is never a tool row, a thinking part, or a segment that coalesces with another steer", () => {
  const items = buildSegments([
    { kind: "user_steer", text: "first" },
    { kind: "user_steer", text: "second" },
  ]);
  assert.deepEqual(shape(items), [
    { type: SEGMENT_TYPE.STEER, text: "first" },
    { type: SEGMENT_TYPE.STEER, text: "second" },
  ]);
  assert.equal(items.some((segment) => segment.type === SEGMENT_TYPE.TOOLS), false);
  assert.deepEqual(buildSegments([{ kind: "user_steer", text: "" }]), [], "an empty steer shows nothing");
});

test("a live user_steer frame changes the segments only: the status and the tool count stay", () => {
  const record = createTurnRecord({ conversationKey: "chat:steer" });
  const entry = { record, unread: false, cancelRequested: false, authoritativePendingIds: null, unseenPendingIds: null, snapshotSeq: null };
  applyTurnFrame(entry, { id: 0, event: "kotoyose", data: JSON.stringify({ object: "kotoyose.event", kind: "tool_call", id: "a", name: "Bash" }) });
  const status = record.status;
  applyTurnFrame(entry, {
    id: 1,
    event: "kotoyose",
    data: JSON.stringify({ object: "kotoyose.event", kind: "user_steer", text: "stop the build" }),
  });
  assert.equal(record.status, status);
  assert.deepEqual(shape(record.segments.items).map((segment) => segment.type), [SEGMENT_TYPE.TOOLS, SEGMENT_TYPE.STEER]);
  assert.equal(record.segments.items[1].text, "stop the build");
  assert.equal(record.events.at(-1).kind, "user_steer", "the flat event list keeps it, as history does");
});
