import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { buildSegmentView } from "./segment-view.js";
import {
  appendSegmentText,
  appendSegmentThinking,
  appendSegmentApproval,
  appendSegmentSteer,
  applySegmentEvent,
  buildSegments,
  createSegmentBuilder,
} from "./segments.js";

const bash = (id, extra = {}) => ({ kind: "tool_call", id, name: "Bash", tool_kind: "execute", title: `run ${id}`, status: "in_progress", input: { command: id }, ...extra });
const kinds = (view) => view.node.children.map((child) => child.className.split(" ").find((name) => name.startsWith("chat-segment--")));
const toolGroups = (view) => view.node.all("div").filter((child) => child.className.includes("chat-segment--tools"));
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

  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--steps", "chat-segment--text"]);
  const steps = view.node.children[1];
  assert.equal(steps.open, false, "the step group starts closed");
  assert.equal(steps.querySelector("summary").textContent, "Thought, ran 1 command");
  assert.deepEqual(steps.children[1].children.map((child) => child.className.split(" ").find((name) => name.startsWith("chat-segment--"))),
    ["chat-segment--tools", "chat-segment--thinking"]);
  const group = activityOf(toolGroups(view)[0]);
  assert.equal(group.open, false);
  assert.equal(group.querySelector("summary").textContent, "Ran 1 command");
  assert.equal(group.all("li").length, 0, "rows are lazy");
  assert.equal(view.activityCount(), 1);
  assert.equal(view.hasActivity(), true);
  assert.equal(view.isAnyOpen(), false);

  view.setAllOpen(true);
  assert.equal(steps.open, true, "Activity opens the step group too");
  assert.equal(group.all("li").length, 1, "opening builds the rows");
  assert.equal(view.isAnyOpen(), true);
  view.setAllOpen(false);
  assert.equal(view.isAnyOpen(), false);
});

test("a single Thinking or tool row between texts stays on its own, without a step group", () => {
  installFakeDom();
  const view = buildSegmentView();
  view.setHistorical(buildSegments([
    { seq: 0, kind: "text_delta", payload: { type: "text_delta", text: "Start." } },
    { seq: 1, kind: "thinking_delta", payload: { type: "thinking_delta", text: "Reflect." } },
    { seq: 2, kind: "text_delta", payload: { type: "text_delta", text: "Done." } },
  ]), { turnStatus: "completed" });
  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--thinking", "chat-segment--text"]);
});

test("live rows fold into a step group once a second one arrives, and a failure marks the group", () => {
  installFakeDom();
  const view = buildSegmentView();
  const builder = createSegmentBuilder();
  applySegmentEvent(builder, { object: "kotoyose.event", kind: "thinking_delta", text: "Plan." });
  view.sync(builder.items, { live: true });
  assert.deepEqual(kinds(view), ["chat-segment--thinking"]);
  applySegmentEvent(builder, { object: "kotoyose.event", kind: "tool_call", id: "c1", name: "Bash", tool_kind: "execute", status: "in_progress", input: { command: "ls" } });
  view.sync(builder.items, { live: true });
  assert.deepEqual(kinds(view), ["chat-segment--steps"]);
  const steps = view.node.children[0];
  assert.equal(steps.open, false);
  assert.equal(steps.querySelector("summary").textContent, "Thought, running 1 command");
  applySegmentEvent(builder, { object: "kotoyose.event", kind: "tool_result", id: "c1", ok: false, output: { text: "boom", exit_code: 1 } });
  view.sync(builder.items, { live: true });
  assert.ok(steps.classList.contains("is-error"));
  assert.match(steps.querySelector("summary").textContent, /1 failed/);
});

test("an approval keeps its place in the flow: later output goes below it and does not fold across it", () => {
  installFakeDom();
  const view = buildSegmentView();
  const builder = createSegmentBuilder();
  applySegmentEvent(builder, { object: "kotoyose.event", kind: "tool_call", id: "c1", name: "Bash", tool_kind: "execute", status: "pending", input: { command: "rm x" } });
  appendSegmentApproval(builder, "req-1");
  appendSegmentApproval(builder, "req-1");
  applySegmentEvent(builder, { object: "kotoyose.event", kind: "tool_call", id: "c2", name: "Bash", tool_kind: "execute", status: "in_progress", input: { command: "ls" } });
  appendSegmentText(builder, "Done.");
  view.sync(builder.items, { live: true });
  assert.deepEqual(kinds(view), ["chat-segment--tools", "chat-segment--approval", "chat-segment--tools", "chat-segment--text"]);
  const slot = view.approvalSlot("req-1");
  assert.equal(slot, view.node.children[1]);
  assert.equal(view.approvalSlot("missing"), null);
});

test("a warning adds a count to the Activity and group headings without opening Activity; a tool row opens it", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  appendSegmentThinking(builder, "Plan.");
  applySegmentEvent(builder, { object: "kotoyose.event", kind: "warning", message: "Host MCP skipped." });
  view.sync(builder.items, { live: true });

  const group = view.node.all("details").find((d) => d.className.includes("chat-steps"));
  assert.equal(group.querySelector("summary").textContent, "Thought · 1 warning", "the group heading counts the warning");
  const activity = activityOf(toolGroups(view)[0]);
  assert.equal(activity.open, false, "a warning alone does not open Activity");
  assert.equal(activity.querySelector("summary").textContent, "Activity · 1 warning");

  applySegmentEvent(builder, bash("a"));
  view.sync(builder.items, { live: true });
  assert.equal(activityOf(toolGroups(view)[0]).open, true, "a tool row opens Activity while the turn runs");
  assert.equal(activityOf(toolGroups(view)[0]).querySelector("summary").textContent, "Running 1 command · 1 warning");
  assert.equal(group.querySelector("summary").textContent.includes("1 warning"), true);
});

test("a segment with no warning keeps its heading text", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  applySegmentEvent(builder, bash("a"));
  view.sync(builder.items, { live: true });
  assert.equal(activityOf(toolGroups(view)[0]).querySelector("summary").textContent, "Running 1 command");
});

test("a steer sits at its place as text: no markup is made from it, and later syncs leave it alone", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  appendSegmentText(builder, "Before.");
  appendSegmentSteer(builder, "**literal** <b>x</b>");
  applySegmentEvent(builder, bash("a"));
  view.sync(builder.items, { live: true });
  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--steer", "chat-segment--tools"]);
  const steer = view.node.children[1];
  assert.equal(steer.textContent, "You (mid-turn): **literal** <b>x</b>");
  assert.equal(steer.all("b").length, 0, "the text is not parsed as markup");
  assert.equal(steer.all("strong").length, 0, "nor as markdown");

  appendSegmentText(builder, "After.");
  view.sync(builder.items, { live: true });
  assert.equal(view.node.children[1], steer, "the steer's node is kept as it is");
  assert.equal(steer.textContent, "You (mid-turn): **literal** <b>x</b>");
});

test("history renders a stored steer in the same place, as text", () => {
  installFakeDom();
  const view = buildSegmentView();
  view.setHistorical(buildSegments([
    { seq: 1, kind: "text_delta", payload: { type: "text_delta", text: "Working." } },
    { seq: 2, kind: "user_steer", payload: { type: "user_steer", text: "keep the tests" } },
  ]));
  assert.deepEqual(kinds(view), ["chat-segment--text", "chat-segment--steer"]);
  assert.equal(view.node.children[1].textContent, "You (mid-turn): keep the tests");
});

test("a steer keeps its line breaks, and its body is a plain text node in a text-wrapping span", () => {
  installFakeDom();
  const builder = createSegmentBuilder();
  const view = buildSegmentView();
  appendSegmentSteer(builder, "first line\nsecond line");
  view.sync(builder.items, { live: true });
  const steer = view.node.children[0];
  const body = steer.all("span").find((node) => node.className.includes("chat-msg-text"));
  assert.ok(body, "the body sits in the message-text span, which keeps line breaks");
  assert.equal(body.textContent, "first line\nsecond line");
  assert.equal(steer.textContent, "You (mid-turn): first line\nsecond line");
});
