import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { buildSegmentView } from "./segment-view.js";
import {
  appendSegmentText,
  appendSegmentThinking,
  applySegmentEvent,
  buildSegments,
  createSegmentBuilder,
} from "./segments.js";

const bash = (id, extra = {}) => ({ kind: "tool_call", id, name: "Bash", tool_kind: "execute", title: `run ${id}`, status: "in_progress", input: { command: id }, ...extra });
const kinds = (view) => view.node.children.map((child) => child.className.split(" ").find((name) => name.startsWith("chat-segment--")));
const toolGroups = (view) => view.node.children.filter((child) => child.className.includes("chat-segment--tools"));
const activityOf = (group) => group.all("details").find((d) => d.className.includes("chat-activity"));

test("live segments render in arrival order and only the current group stays open", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();

  appendSegmentText(builder, "Checking.");
  view.sync(builder.items, { live: true });
  applySegmentEvent(builder, bash("a"));
  view.sync(builder.items, { live: true });
  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--tools"]);
  const first = activityOf(toolGroups(view)[0]);
  assert.equal(first.open, true, "the running group is open");
  assert.equal(first.querySelector("summary").textContent, "Running 1 command");

  applySegmentEvent(builder, { kind: "tool_result", id: "a", ok: true });
  appendSegmentText(builder, "Now the second.");
  applySegmentEvent(builder, bash("b"));
  view.sync(builder.items, { live: true });
  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--tools", "chat-segment--text", "chat-segment--tools"]);
  const [older, current] = toolGroups(view).map(activityOf);
  assert.equal(older.open, false, "an earlier group collapses once a later segment starts");
  assert.equal(older.querySelector("summary").textContent, "Ran 1 command");
  assert.equal(current.open, true);

  view.finalize("completed");
  assert.equal(activityOf(toolGroups(view)[1]).open, false, "everything collapses when the turn ends");
});

test("a text delta re-renders only the text segment that received it", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  appendSegmentText(builder, "First.");
  applySegmentEvent(builder, bash("a"));
  appendSegmentText(builder, "Second");
  view.sync(builder.items, { live: true });
  const [firstText, , secondText] = view.node.children;
  const firstBody = firstText.children[0];
  const secondBody = secondText.children[0];

  appendSegmentText(builder, " more.");
  view.sync(builder.items, { live: true });
  assert.equal(firstText.children[0], firstBody, "an earlier text segment is left alone");
  assert.notEqual(secondText.children[0], secondBody);
  assert.equal(secondText.textContent, "Second more.");
});

test("a late update reaches the group that owns the tool id, and a failure re-opens a collapsed group", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  applySegmentEvent(builder, bash("a"));
  appendSegmentText(builder, "Meanwhile.");
  view.sync(builder.items, { live: true });
  assert.equal(activityOf(toolGroups(view)[0]).open, false);

  applySegmentEvent(builder, { kind: "tool_result", id: "a", ok: false, output: { text: "boom", exit_code: 1 } });
  view.sync(builder.items, { live: true });
  assert.equal(toolGroups(view).length, 1, "no new group for an update");
  const group = activityOf(toolGroups(view)[0]);
  assert.equal(group.querySelector("summary").textContent, "Ran 1 command · 1 failed");
  assert.equal(group.open, true, "a failed tool is never hidden");
});

test("a thinking segment streams while current and settles when the next segment starts", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  appendSegmentThinking(builder, "Hmm");
  view.sync(builder.items, { live: true });
  const thinking = view.node.children[0];
  assert.equal(thinking.querySelector("summary").textContent, "Thinking…");
  assert.equal(thinking.textContent, "Thinking…Hmm");
  appendSegmentText(builder, "Answer.");
  view.sync(builder.items, { live: true });
  assert.equal(thinking.querySelector("summary").textContent, "Thinking");
});

test("history renders every group collapsed with rows built on first open", async () => {
  installFakeDom();
  const view = buildSegmentView();
  view.setHistorical(buildSegments([
    { seq: 0, kind: "text_delta", payload: { type: "text_delta", text: "Start." } },
    { seq: 1, kind: "tool_call", payload: { type: "tool_call", id: "a", name: "Bash", kind: "execute", input: { command: "ls" } } },
    { seq: 2, kind: "tool_result", payload: { type: "tool_result", id: "a", ok: true, output: { text: "ok", exit_code: 0 } } },
    { seq: 3, kind: "thinking_delta", payload: { type: "thinking_delta", text: "Reflect." } },
    { seq: 4, kind: "text_delta", payload: { type: "text_delta", text: "Done." } },
  ]), { turnStatus: "completed" });

  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--tools", "chat-segment--thinking", "chat-segment--text"]);
  const group = activityOf(toolGroups(view)[0]);
  assert.equal(group.open, false);
  assert.equal(group.querySelector("summary").textContent, "Ran 1 command");
  assert.equal(group.all("li").length, 0, "rows are lazy");
  assert.equal(view.activityCount(), 1);
  assert.equal(view.hasActivity(), true);
  assert.equal(view.isAnyOpen(), false);

  view.setAllOpen(true);
  assert.equal(group.all("li").length, 1, "opening builds the rows");
  assert.equal(view.isAnyOpen(), true);
  view.setAllOpen(false);
  assert.equal(view.isAnyOpen(), false);
});
