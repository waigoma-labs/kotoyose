import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

test("a warning row's inspector shows the full message as text, and its title stays one line", async () => {
  installFakeDom();
  const { buildTurnTrajectoryRows, inspectorBody } = await import("./trajectory.js");
  const message = `Host MCP "search" was not passed.\n${"Approve it in Settings. ".repeat(8)}end`;
  const [row] = buildTurnTrajectoryRows({
    events: [{ seq: 0, kind: "warning", payload: { type: "warning", message } }],
    status: "running",
    model: "harness-oneshot",
    startedAt: null,
    usage: null,
  }, 0);

  assert.equal(row.kind, "warning");
  assert.equal(row.isError, false);
  assert.ok(!row.title.includes("\n"), "the row title is one line");
  assert.ok(row.title.length <= 120, "the row title is capped");

  const body = inspectorBody(row);
  assert.equal(body.textContent, message, "the inspector shows the whole message");
  assert.match(body.className, /is-warning/);
});
