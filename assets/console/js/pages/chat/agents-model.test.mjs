import assert from "node:assert/strict";
import { test } from "node:test";
import {
  agentRows,
  commandRows,
  panelRows,
  RECENT_FINISHED_COMMANDS,
  agentsButtonLabel,
  summaryFromPayload,
  panelBadge,
  shouldAutoOpen,
  wakeAction,
  wakeNotice,
} from "./agents-model.js";

test("agentRows shows elapsed minutes and the current tool", () => {
  const now = Date.parse("2026-12-07T12:12:00Z");
  const rows = agentRows({
    agents: [
      {
        task_id: "t-1",
        conversation_id: "delegate-1",
        label: "researcher",
        status: "running",
        started_at: "2026-12-07T12:00:00Z",
        ended_at: null,
        tool: { title: "Bash", status: "running" },
        approvals: [],
        delivered: false,
        error: null,
      },
    ],
  }, now);

  assert.equal(rows.length, 1);
  assert.deepEqual(rows[0], {
    taskId: "t-1",
    conversationId: "delegate-1",
    label: "researcher",
    elapsed: "12m",
    startedMs: Date.parse("2026-12-07T12:00:00Z"),
    state: "running",
    tool: "Bash — running",
    approvals: [],
    canStop: true,
    errorText: null,
  });
});

test("agentRows marks an agent waiting for approval", () => {
  const now = Date.parse("2026-12-07T12:03:00Z");
  const approval = { request_id: "req-1", title: "Run cargo test", tool_kind: "execute" };
  const rows = agentRows({
    agents: [
      {
        task_id: "t-2",
        conversation_id: "delegate-2",
        label: "writer",
        status: "running",
        started_at: "2026-12-07T12:00:00Z",
        ended_at: null,
        tool: { title: "Bash", status: "in_progress" },
        approvals: [approval],
        delivered: false,
        error: null,
      },
    ],
  }, now);

  assert.equal(rows.length, 1);
  assert.equal(rows[0].state, "approval");
  assert.equal(rows[0].canStop, true);
  assert.equal(rows[0].tool, "Bash — running");
  assert.deepEqual(rows[0].approvals, [approval]);
});

test("panelBadge turns attention when approvals are pending", () => {
  assert.deepEqual(panelBadge(null), { count: 0, tone: "neutral" });
  assert.deepEqual(panelBadge({ running: 2, approvals: 0 }), { count: 2, tone: "neutral" });
  assert.deepEqual(panelBadge({ running: 2, approvals: 1 }), { count: 2, tone: "attention" });
});

test("shouldAutoOpen only fires when approvals appear", () => {
  assert.equal(shouldAutoOpen(0, 1), true);
  assert.equal(shouldAutoOpen(0, 2), true);
  assert.equal(shouldAutoOpen(1, 1), false);
  assert.equal(shouldAutoOpen(1, 2), false);
  assert.equal(shouldAutoOpen(1, 0), false);
  assert.equal(shouldAutoOpen({ approvals: 0 }, { approvals: 1 }), true);
  assert.equal(shouldAutoOpen({ approvals: 1 }, { approvals: 1 }), false);
  assert.equal(shouldAutoOpen({ approvals: 1 }, { approvals: 0 }), false);
});

test("agentRows lists only undelivered agents for the panel", () => {
  const now = Date.parse("2026-12-07T12:10:00Z");
  const rows = agentRows({
    agents: [
      {
        task_id: "t-delivered",
        label: "done-old",
        status: "completed",
        started_at: "2026-12-07T12:00:00Z",
        ended_at: "2026-12-07T12:02:00Z",
        tool: null,
        approvals: [],
        delivered: true,
        error: null,
      },
      {
        task_id: "t-undelivered-done",
        label: "done-new",
        status: "completed",
        started_at: "2026-12-07T12:05:00Z",
        ended_at: "2026-12-07T12:08:00Z",
        tool: null,
        approvals: [],
        delivered: false,
        error: null,
      },
      {
        task_id: "t-failed",
        label: "broken",
        status: "failed",
        started_at: "2026-12-07T12:06:00Z",
        ended_at: "2026-12-07T12:07:00Z",
        tool: null,
        approvals: [],
        delivered: false,
        error: "Process exited with status 1",
      },
    ],
  }, now);

  assert.deepEqual(rows.map((r) => r.taskId), ["t-undelivered-done", "t-failed"]);
  assert.equal(rows[0].state, "completed");
  assert.equal(rows[0].elapsed, "3m");
  assert.equal(rows[0].canStop, false);
  assert.equal(rows[1].state, "failed");
  assert.equal(rows[1].errorText, "Process exited with status 1");
});

test("wakeAction picks sync for a live unknown wake and reload for a finished one", () => {
  const known = new Set();
  const live = new Set();

  // Wake turn is currently running and not yet in turnStore
  assert.equal(
    wakeAction({
      parent_turn_id: "t-wake-1",
      last_wake: { turn_id: "t-wake-1", started_at: "2026-12-07T12:00:00Z" },
    }, known, live),
    "sync",
  );

  // Already tracked as live in turnStore
  assert.equal(
    wakeAction({
      parent_turn_id: "t-wake-1",
      last_wake: { turn_id: "t-wake-1", started_at: "2026-12-07T12:00:00Z" },
    }, known, new Set(["t-wake-1"])),
    "noop",
  );

  // Wake turn finished between polls (parent_turn_id is null, not in known or live)
  assert.equal(
    wakeAction({
      parent_turn_id: null,
      last_wake: { turn_id: "t-wake-1", started_at: "2026-12-07T12:00:00Z" },
    }, known, live),
    "reload",
  );

  // Non-wake live parent turn not yet in turnStore
  assert.equal(
    wakeAction({
      parent_turn_id: "t-user-2",
      last_wake: null,
    }, known, live),
    "sync",
  );
});

test("wakeAction does not reload the same wake twice", () => {
  const known = new Set(["t-wake-1"]);
  const live = new Set();

  assert.equal(
    wakeAction({
      parent_turn_id: null,
      last_wake: { turn_id: "t-wake-1", started_at: "2026-12-07T12:00:00Z" },
    }, known, live),
    "noop",
  );
  assert.equal(wakeAction(null, known, live), "noop");
});

test("wakeNotice shows why the conversation was not woken", () => {
  assert.equal(wakeNotice(null), null);
  assert.equal(wakeNotice({ chain: { count: 2, limit: 30, stopped: false }, wake_error: null }), null);

  const stoppedMsg = wakeNotice({ chain: { count: 30, limit: 30, stopped: true }, wake_error: null });
  assert.ok(stoppedMsg && stoppedMsg.includes("30") && /reply/i.test(stoppedMsg), stoppedMsg);

  const errorMsg = wakeNotice({ chain: { count: 1, limit: 30, stopped: false }, wake_error: "Alias not found" });
  assert.ok(errorMsg && errorMsg.includes("Alias not found"), errorMsg);
});

test("launcherSummary names the running count and the approval state, or nothing", async () => {
  const { launcherSummary } = await import("./agents-model.js");
  assert.equal(launcherSummary({ running: 0, approvals: 0 }), null);
  assert.equal(launcherSummary(null), null);
  assert.deepEqual(launcherSummary({ running: 2, approvals: 0 }), { parts: [{ text: "2 running", tone: "" }] });
  assert.deepEqual(launcherSummary({ running: 1, approvals: 1 }),
    { parts: [{ text: "1 running", tone: "" }, { text: "needs approval", tone: "warning" }] });
});

test("summaryFromPayload counts running agents and their approvals, ignoring finished ones", () => {
  assert.deepEqual(summaryFromPayload({ agents: [
    { status: "running", approvals: [{}, {}] }, { status: "running" }, { status: "completed", approvals: [{}] },
  ] }), { running: 2, approvals: 2 });
  assert.deepEqual(summaryFromPayload(null), { running: 0, approvals: 0 });
});

test("the Agents button's name carries its count and approval state", () => {
  assert.equal(agentsButtonLabel({ count: 0, tone: "neutral" }), "Agents");
  assert.equal(agentsButtonLabel({ count: 2, tone: "neutral" }), "Agents (2 running)");
  assert.equal(agentsButtonLabel({ count: 1, tone: "attention" }), "Agents (1 running, needs approval)");
});

const command = (over = {}) => ({
  command_id: "cmd_1",
  label: null,
  status: "running",
  exit_code: null,
  started_at: "2026-12-21T12:00:00Z",
  ended_at: null,
  elapsed_seconds: 0,
  command: "cargo test",
  ...over,
});

test("commandRows names a command by its label, else by the start of its text, else by its id", () => {
  const now = Date.parse("2026-12-21T12:12:00Z");
  const long = `npm run ${"x".repeat(80)}`;
  const rows = commandRows({
    commands: [
      command({ command_id: "a", label: " build " }),
      command({ command_id: "b", started_at: "2026-12-21T12:01:00Z" }),
      command({ command_id: "c", command: long, started_at: "2026-12-21T12:02:00Z" }),
      command({ command_id: "d", command: null, started_at: "2026-12-21T12:03:00Z" }),
    ],
  }, now);
  const byId = Object.fromEntries(rows.map((row) => [row.commandId, row]));
  assert.deepEqual([byId.a.label, byId.a.hasLabel], ["build", true]);
  assert.deepEqual([byId.b.label, byId.b.hasLabel], ["cargo test", false]);
  assert.equal(byId.c.label, `${long.slice(0, 40)}…`);
  assert.equal(byId.d.label, "d", "no text at all: the id");
  assert.deepEqual([byId.a.state, byId.a.elapsed, byId.a.canStop, byId.a.command], ["running", "12m", true, "cargo test"]);
});

test("panelRows puts agents and commands in one list, the one started last first", () => {
  const now = Date.parse("2026-12-21T12:30:00Z");
  const agent = (task_id, started_at) => ({ task_id, label: task_id, status: "running", started_at, approvals: [], delivered: false });
  const rows = panelRows(
    { agents: [agent("old-agent", "2026-12-21T12:00:00Z"), agent("new-agent", "2026-12-21T12:20:00Z")] },
    { commands: [
      command({ command_id: "mid-cmd", label: "mid", started_at: "2026-12-21T12:10:00Z" }),
      command({ command_id: "last-cmd", label: "last", started_at: "2026-12-21T12:25:00Z" }),
      command({ command_id: "no-time", label: "none", started_at: null }),
    ] },
    now,
  );
  assert.deepEqual(rows.map((row) => [row.kind, row.label]), [
    ["command", "last"], ["agent", "new-agent"], ["command", "mid"], ["agent", "old-agent"], ["command", "none"],
  ]);
});

test("commandRows maps how a command ended to the state and a small detail line", () => {
  const ended = { started_at: "2026-12-21T12:00:00Z", ended_at: "2026-12-21T12:00:42Z" };
  const now = Date.parse("2026-12-21T13:00:00Z");
  const summarize = (specs) => commandRows({
    commands: specs.map(([command_id, status, exit_code]) => command({ command_id, status, exit_code, ...ended })),
  }, now).map((row) => [row.commandId, row.state, row.detail]).sort();
  assert.deepEqual(summarize([["ok", "exited", 0], ["bad", "exited", 3], ["late", "timeout", null]]), [
    ["bad", "failed", "exit 3"],
    ["late", "failed", "timed out"],
    ["ok", "completed", "exit 0"],
  ]);
  assert.deepEqual(summarize([["gone", "lost", null], ["stopped", "killed", null]]), [
    ["gone", "failed", "lost (restarted or disconnected)"],
    ["stopped", "cancelled", null],
  ]);
  const [row] = commandRows({ commands: [command({ status: "exited", exit_code: 0, ...ended })] }, now);
  assert.equal(row.canStop, false);
  // Elapsed time of a finished command stops at its end.
  assert.equal(row.elapsed, "42s");
});

test("commandRows keeps every running command and only the newest few finished ones", () => {
  const finished = Array.from({ length: RECENT_FINISHED_COMMANDS + 2 }, (_, i) => command({
    command_id: `done_${i}`,
    status: "exited",
    exit_code: 0,
    ended_at: `2026-12-21T12:0${i}:00Z`,
  }));
  const rows = commandRows({ commands: [...finished, command({ command_id: "live" })] }, Date.parse("2026-12-21T13:00:00Z"));
  // The newest three that ended are kept (by their end), and the list is in the order they were started.
  assert.deepEqual(rows.map((row) => row.commandId).sort(), ["done_2", "done_3", "done_4", "live"]);
  assert.deepEqual(rows.map((row) => row.startedMs), rows.map((row) => row.startedMs).sort((a, b) => b - a));
  assert.deepEqual(commandRows(null), []);
  assert.deepEqual(commandRows({ commands: [null, {}, { command_id: 5 }] }), []);
});

test("decisionHistory groups the newest rows per child, three at most, in the order given", async () => {
  const { decisionHistory, DECISIONS_PER_AGENT } = await import("./agents-model.js");
  const row = (id, task_id, stage, decision, extra = {}) => ({ id, task_id, stage, decision, reason: "", tool_title: "Run ls", ...extra });
  const map = decisionHistory({
    decisions: [
      row(9, "t1", "judge", "deny", { reason: "writes outside the repo" }),
      row(8, "t1", "judge", "pass", { judge_decision: "unsure", reason: "cannot tell" }),
      row(7, "t2", "user", "allow"),
      row(6, "t1", "parent", "allow"),
      row(5, "t1", "rule", "allow"),
      row(4, null, "judge", "allow"),
      row(3, "t1", "mystery", "allow"),
    ],
  });
  assert.equal(DECISIONS_PER_AGENT, 3);
  assert.deepEqual(map.get("t1").map((line) => line.text), [
    "Judge: denied — writes outside the repo",
    "Judge: unsure — cannot tell",
    "Parent: allowed",
  ]);
  assert.deepEqual(map.get("t2").map((line) => line.text), ["You: allowed"]);
  assert.equal(map.size, 2, "a row with no task or an unknown stage is dropped");
  assert.equal(map.get("t1")[0].tool, "Run ls");
});

test("a judge answer that could not be applied says so instead of reading as a decision", async () => {
  const { decisionHistory } = await import("./agents-model.js");
  const map = decisionHistory({ decisions: [
    { id: 1, task_id: "t1", stage: "judge", decision: "pass", judge_decision: "allow", reason: "limit" },
    { id: 2, task_id: "t1", stage: "judge", decision: "pass", judge_decision: null, reason: "" },
  ] });
  assert.deepEqual(map.get("t1").map((line) => line.text), ["Judge: not applied — limit", "Judge: no decision"]);
  assert.deepEqual(map.get("t1").map((line) => line.outcome), ["pass", "pass"]);
});

test("decisions are fetched when a child is there and changes, or every so often while one runs", async () => {
  const { decisionsSignature, shouldFetchDecisions } = await import("./agents-model.js");
  const running = { agents: [{ task_id: "t1", status: "running", approvals: [] }] };
  const done = { agents: [{ task_id: "t1", status: "completed", approvals: [] }] };
  assert.equal(decisionsSignature({ agents: [] }), "");
  assert.equal(decisionsSignature({ agents: [{ task_id: "t1", status: "completed", delivered: true }] }), "");
  assert.equal(shouldFetchDecisions({ agents: [] }, "", 0, 100_000, 9000), false, "no child: nothing to ask");
  assert.equal(shouldFetchDecisions(running, "", 0, 0, 9000), true, "first time");
  const seen = decisionsSignature(running);
  assert.equal(shouldFetchDecisions(running, seen, 1000, 5000, 9000), false, "too soon");
  assert.equal(shouldFetchDecisions(running, seen, 1000, 10_000, 9000), true, "a running child: again after the interval");
  assert.equal(shouldFetchDecisions(done, decisionsSignature(done), 1000, 99_000, 9000), false, "finished and read: no more");
  assert.equal(shouldFetchDecisions(done, seen, 1000, 1001, 9000), true, "its state changed");
});
