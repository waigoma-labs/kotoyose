import assert from "node:assert/strict";
import { test } from "node:test";
import { noticeDividerModel, stripNotices, wakeLimitDividerModel, wakeStatusDividerModel } from "./agent-notice.js";
import { hasUserMessage } from "./rewind-model.js";

const noticeXml = (id, agent, status, body = "Done") => [
  "<agent-notification>",
  `<task-id>${id}</task-id>`,
  `<agent>${agent}</agent>`,
  `<conversation-id>delegate-${id}</conversation-id>`,
  `<status>${status}</status>`,
  status === "completed" ? `<result>${body}</result>` : `<error>${body}</error>`,
  "</agent-notification>",
].join("\n");

test("stripNotices removes every notification block and keeps the owner's text", () => {
  assert.equal(stripNotices(null), "");
  assert.equal(stripNotices(""), "");
  assert.equal(stripNotices(noticeXml("t1", "writer", "completed", "ok")), "");
  assert.equal(
    stripNotices(`${noticeXml("t1", "writer", "completed")}\n\n${noticeXml("t2", "reviewer", "failed", "boom")}`),
    "",
  );
  assert.equal(
    stripNotices(`${noticeXml("t1", "writer", "completed")}\n\nPlease continue.\n\nSecond line.`),
    "Please continue.\n\nSecond line.",
  );
  assert.equal(
    stripNotices(`${noticeXml("t1", "writer", "completed")}\n\n${noticeXml("t2", "reviewer", "completed")}\n\nShip it`),
    "Ship it",
  );
  assert.equal(stripNotices("Plain owner text\n\nWith paragraphs"), "Plain owner text\n\nWith paragraphs");
});

test("the divider names one or several finished agents", () => {
  assert.equal(noticeDividerModel({ prompt: "Hello" }), null);

  const singleWake = noticeDividerModel({
    metadata: {
      turn_origin: "wake",
      wake_notices: [{ task_id: "t1", agent: "writer", status: "completed" }],
    },
  });
  assert.equal(singleWake.wake, true);
  assert.match(singleWake.text, /writer/);
  assert.match(singleWake.text, /completed/);
  assert.match(singleWake.text, /auto-resumed/i);

  const failedWake = noticeDividerModel({
    turn_origin: "wake",
    wake_notices: [{ task_id: "t2", agent: "tester", status: "failed" }],
  });
  assert.match(failedWake.text, /tester/);
  assert.match(failedWake.text, /failed/);

  const cancelledWake = noticeDividerModel({
    turn_origin: "wake",
    wake_notices: [{ task_id: "t3", agent: "tester", status: "cancelled" }],
  });
  assert.match(cancelledWake.text, /tester/);
  assert.match(cancelledWake.text, /cancelled/);

  const multiWake = noticeDividerModel({
    metadata: {
      turn_origin: "wake",
      wake_notices: [
        { task_id: "t1", agent: "writer", status: "completed" },
        { task_id: "t2", agent: "reviewer", status: "completed" },
      ],
    },
  });
  assert.equal(multiWake.wake, true);
  assert.match(multiWake.text, /2 agents/);
  assert.match(multiWake.text, /completed/);

  const attachedSend = noticeDividerModel({
    metadata: {
      wake_notices: [{ task_id: "t1", agent: "writer", status: "completed" }],
    },
  });
  assert.equal(attachedSend.wake, false);
  assert.match(attachedSend.text, /writer/);
  assert.match(attachedSend.text, /Sent with/);

  const attachedMulti = noticeDividerModel({
    wake_notices: [
      { task_id: "t1", agent: "writer", status: "completed" },
      { task_id: "t2", agent: "reviewer", status: "completed" },
    ],
  });
  assert.equal(attachedMulti.wake, false);
  assert.match(attachedMulti.text, /2 agents/);

  const paused = wakeStatusDividerModel({ chain: { count: 30, limit: 30, stopped: true }, wake_error: null });
  assert.equal(paused.isError, false);
  assert.match(paused.text, /30/);
  assert.match(paused.text, /Reply to continue/i);

  const errored = wakeStatusDividerModel({ chain: { count: 1, limit: 30, stopped: false }, wake_error: "Alias missing" });
  assert.equal(errored.isError, true);
  assert.match(errored.text, /Alias missing/);
});

test("an owner message that quotes a notification later in its text keeps it verbatim", () => {
  const quoted = noticeXml("t9", "writer", "completed", "quoted");
  const message = `Here is the format I want:\n\n\`\`\`xml\n${quoted}\n\`\`\`\n\n> ${quoted}`;
  assert.equal(stripNotices(message), message);
  assert.equal(noticeDividerModel({ prompt: message }), null);
  assert.equal(noticeDividerModel({ prompt: `Example:\n\`\`\`\n${quoted}\n\`\`\`` }), null);
});

test("only the leading notification blocks are stripped and parsed", () => {
  const leading = noticeXml("t1", "writer", "completed");
  const quoted = noticeXml("t2", "reviewer", "failed", "boom");
  const prompt = `${leading}\n\nReview this snippet:\n\n\`\`\`\n${quoted}\n\`\`\``;
  assert.equal(stripNotices(prompt), `Review this snippet:\n\n\`\`\`\n${quoted}\n\`\`\``);
  assert.deepEqual(noticeDividerModel({ prompt }), {
    text: "Sent with result from writer",
    wake: false,
    count: 1,
    tone: "neutral",
  });
});

test("leading whitespace before the notification blocks is allowed", () => {
  const leading = noticeXml("t1", "writer", "completed");
  assert.equal(stripNotices(`  \n${leading}\n\nHi`), "Hi");
  assert.equal(noticeDividerModel({ prompt: `\n\n${leading}\n\nHi` }).text, "Sent with result from writer");
});

test("the limit line names the wakes and the limit once, and nothing without the metadata", () => {
  assert.equal(wakeLimitDividerModel({ metadata: {} }), null);
  assert.equal(wakeLimitDividerModel({ metadata: { wake_limit_reached: "30" } }), null);
  assert.equal(wakeLimitDividerModel({ metadata: { wake_limit_reached: { limit: 30 } } }), null);

  const reached = wakeLimitDividerModel({ metadata: { wake_limit_reached: { limit: 30, count: 30 } } });
  assert.equal(reached.text, "Auto-wake paused after 30 wakes (limit 30).");
  assert.equal(reached.tone, "neutral");

  const single = wakeLimitDividerModel({ metadata: { wake_limit_reached: { limit: 1, count: 1 } } });
  assert.equal(single.text, "Auto-wake paused after 1 wake (limit 1).");
});

const approvalXml = (id, agent, body = "rm -rf /") => [
  "<approval-request>",
  `<request-id>${id}</request-id>`,
  `<agent>${agent}</agent>`,
  "<class>execute</class>",
  `<tool>Run ${body}</tool>`,
  `<input>${body}</input>`,
  "<judge>unsure — writes outside the repo</judge>",
  "<allow>possible</allow>",
  "<expires-in-seconds>90</expires-in-seconds>",
  "<note>A delegated agent asked permission for one tool call and is waiting.</note>",
  "</approval-request>",
].join("\n");

const commandXml = (id, label, status, code = null, tail = "built ok") => [
  "<command-notification>",
  `<command-id>${id}</command-id>`,
  `<label>${label}</label>`,
  `<status>${status}</status>`,
  code === null ? null : `<exit-code>${code}</exit-code>`,
  `<output-tail>${tail}</output-tail>`,
  "<output-note>This is the whole output kept.</output-note>",
  "</command-notification>",
].filter(Boolean).join("\n");

test("approval requests and command notifications are stripped like agent results, never shown as the turn's words", () => {
  const all = `${approvalXml("r1", "writer")}\n\n${commandXml("c1", "build", "exited", 0)}\n\n${noticeXml("t1", "writer", "completed")}`;
  assert.equal(stripNotices(all), "");
  assert.equal(stripNotices(`${approvalXml("r1", "writer", "SECRET-CHILD-TEXT")}\n\nPlease continue.`), "Please continue.");
  assert.equal(stripNotices(`${commandXml("c1", "build", "exited", 0)}\n\nNext step`), "Next step");
  // Quoted later in the text, they stay.
  const quoted = `Look at this:\n\n${approvalXml("r2", "writer")}`;
  assert.equal(stripNotices(quoted), quoted);
});

test("an approval wake is a neutral line naming the child, not a green completed", () => {
  const fromMeta = noticeDividerModel({
    metadata: { turn_origin: "wake", wake_notices: [{ task_id: "r1", agent: "writer", status: "approval_request", kind: "approval_request" }] },
  });
  assert.equal(fromMeta.text, "approval request from writer (auto-resumed)");
  assert.equal(fromMeta.tone, "neutral");
  assert.equal(fromMeta.wake, true);

  const fromPrompt = noticeDividerModel({ turn_origin: "wake", prompt: `${approvalXml("r1", "writer", "SECRET-CHILD-TEXT")}\n\nGo on` });
  assert.equal(fromPrompt.text, "approval request from writer (auto-resumed)");
  assert.doesNotMatch(fromPrompt.text, /SECRET-CHILD-TEXT/);
  assert.equal(fromPrompt.tone, "neutral");
});

test("a command wake names the command and how it ended", () => {
  const exited = noticeDividerModel({ turn_origin: "wake", prompt: commandXml("c1", "build", "exited", 0) });
  assert.equal(exited.text, "command build exited 0 (auto-resumed)");
  assert.equal(exited.tone, "positive");

  const failed = noticeDividerModel({ turn_origin: "wake", prompt: commandXml("c1", "build", "exited", 2) });
  assert.equal(failed.text, "command build exited 2 (auto-resumed)");
  assert.equal(failed.tone, "negative");

  const fromMeta = noticeDividerModel({
    turn_origin: "wake",
    wake_notices: [{ task_id: "c1", agent: "build", status: "timeout", kind: "command" }],
  });
  assert.equal(fromMeta.text, "command build timed out (auto-resumed)");
  assert.equal(fromMeta.tone, "negative");

  const killed = noticeDividerModel({ turn_origin: "wake", wake_notices: [{ task_id: "c1", agent: "build", status: "killed", kind: "command" }] });
  assert.equal(killed.tone, "neutral");
});

test("an unknown status is never read as completed", () => {
  const odd = noticeDividerModel({ turn_origin: "wake", wake_notices: [{ task_id: "t1", agent: "writer", status: "mystery" }] });
  assert.equal(odd.text, "writer mystery (auto-resumed)");
  assert.equal(odd.tone, "neutral");
  const none = noticeDividerModel({ turn_origin: "wake", wake_notices: [{ task_id: "t1", agent: "writer" }] });
  assert.doesNotMatch(none.text, /completed/);
  assert.equal(none.tone, "neutral");
  const blockWithoutStatus = noticeDividerModel({ turn_origin: "wake", prompt: "<agent-notification>\n<task-id>t1</task-id>\n<agent>writer</agent>\n</agent-notification>" });
  assert.doesNotMatch(blockWithoutStatus.text, /completed/);
});

test("mixed kinds in one turn are counted as notifications", () => {
  const prompt = `${approvalXml("r1", "writer")}\n\n${commandXml("c1", "build", "exited", 0)}\n\nHi`;
  assert.equal(noticeDividerModel({ turn_origin: "wake", prompt }).text, "2 notifications (auto-resumed)");
  assert.equal(noticeDividerModel({ prompt }).text, "Sent with 2 notifications");
  assert.equal(noticeDividerModel({ prompt: `${approvalXml("r1", "writer")}\n\nHi` }).text, "Sent with an approval request from writer");
  assert.equal(noticeDividerModel({ prompt: `${commandXml("c1", "build", "exited", 0)}\n\nHi` }).text, "Sent with result of command build");
});

test("a command wake from the metadata names its exit code", () => {
  const failed = noticeDividerModel({
    turn_origin: "wake",
    wake_notices: [{ task_id: "c1", agent: "build", status: "exited", exit_code: 2, kind: "command" }],
  });
  assert.equal(failed.text, "command build exited 2 (auto-resumed)");
  assert.equal(failed.tone, "negative");
  const ok = noticeDividerModel({
    metadata: { turn_origin: "wake", wake_notices: [{ task_id: "c1", agent: "build", status: "exited", exit_code: 0, kind: "command" }] },
  });
  assert.equal(ok.text, "command build exited 0 (auto-resumed)");
  assert.equal(ok.tone, "positive");
  const noCode = noticeDividerModel({
    turn_origin: "wake", wake_notices: [{ task_id: "c1", agent: "build", status: "exited", kind: "command" }],
  });
  assert.equal(noCode.text, "command build exited (auto-resumed)");
  assert.equal(noCode.tone, "neutral");
  const text = noticeDividerModel({
    turn_origin: "wake", wake_notices: [{ task_id: "c1", agent: "build", status: "exited", exit_code: "2", kind: "command" }],
  });
  assert.equal(text.text, "command build exited (auto-resumed)", "only an integer counts");
});

test("only the newer kinds cut a long label; an agent's label shows as it always did", () => {
  const long = "x".repeat(100);
  const agent = noticeDividerModel({ turn_origin: "wake", wake_notices: [{ task_id: "t1", agent: long, status: "completed" }] });
  assert.equal(agent.text, `${long} completed (auto-resumed)`);
  const command = noticeDividerModel({ turn_origin: "wake", wake_notices: [{ task_id: "c1", agent: long, status: "killed", kind: "command" }] });
  assert.equal(command.text, `command ${"x".repeat(60)}… killed (auto-resumed)`);
  const approval = noticeDividerModel({ turn_origin: "wake", wake_notices: [{ task_id: "r1", agent: long, kind: "approval_request" }] });
  assert.equal(approval.text, `approval request from ${"x".repeat(60)}… (auto-resumed)`);
});

test("a field is read only at the start of a line, so text inside another field cannot stand in for it", () => {
  const prompt = "<agent-notification>\n<task-id>t1</task-id>\n<result>see <agent>spoof</agent> and <status>failed</status></result>\n</agent-notification>";
  const model = noticeDividerModel({ turn_origin: "wake", prompt });
  assert.equal(model.text, "t1 updated (auto-resumed)");
  assert.equal(model.tone, "neutral");
});

test("a block that holds a neutralized closing tag is stripped whole", () => {
  const body = approvalXml("r1", "writer", "echo <\\/approval-request> then <\\/agent-notification>");
  assert.match(body, /<\\\/approval-request>/);
  assert.equal(stripNotices(`${body}\n\nKeep this`), "Keep this");
  const model = noticeDividerModel({ turn_origin: "wake", prompt: `${body}\n\nKeep this` });
  assert.equal(model.text, "approval request from writer (auto-resumed)");
});

test("a turn resumed after a Host restart shows one line and no owner message", () => {
  const prompt = "<restart-notification>\nThe Host restarted and interrupted your previous turn.\n</restart-notification>";
  assert.equal(stripNotices(prompt), "");
  assert.deepEqual(noticeDividerModel({ turn_origin: "resume", prompt }), {
    text: "Resumed after a Host restart", wake: false, count: 0, tone: "neutral",
  });
  const carried = `<agent-notification>\n<task-id>7</task-id>\n<agent>writer</agent>\n<status>completed</status>\n</agent-notification>\n\n${prompt}`;
  assert.equal(stripNotices(carried), "");
  assert.equal(
    noticeDividerModel({ turnOrigin: "resume", prompt: carried }).text,
    "Resumed after a Host restart (writer completed)",
  );
  assert.equal(hasUserMessage({ turn_origin: "resume", prompt }), false);
});

test("a turn resumed after a usage limit shows its own line and no owner message", () => {
  const prompt = "<limit-notification>\nA usage limit stopped your previous turn.\n</limit-notification>";
  assert.equal(stripNotices(prompt), "");
  assert.equal(noticeDividerModel({ turn_origin: "limit_resume", prompt }).text, "Resumed after a usage limit");
  assert.equal(hasUserMessage({ turn_origin: "limit_resume", prompt }), false);
});
