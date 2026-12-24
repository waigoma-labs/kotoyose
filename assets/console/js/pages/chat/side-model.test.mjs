import assert from "node:assert/strict";
import { test } from "node:test";
import { SIDE_TEXT_MAX_BYTES, isTooLong, mergeTurns, sideReasonText, turnFromServer } from "./side-model.js";

const served = (request_id, extra = {}) => ({
  interaction_id: 1, request_id, question: `q ${request_id}`, response: "a", status: "completed", error: null, ...extra,
});

test("each known reason has its own text and an unknown one shows the server's", () => {
  const codes = [
    "side_unsupported_driver", "side_unsupported_child", "side_consent_required", "side_connection_missing",
    "side_parent_not_ready", "side_parent_not_found", "side_of_side",
  ];
  const texts = codes.map((code) => sideReasonText({ code, message: "from the server" }));
  assert.equal(new Set(texts).size, codes.length);
  assert.ok(!texts.includes("from the server"));
  assert.equal(sideReasonText({ code: "side_new_thing", message: "from the server" }), "from the server");
  assert.ok(sideReasonText({ code: "side_new_thing" }));
});

test("the question limit is counted in UTF-8 bytes", () => {
  assert.equal(isTooLong("a".repeat(SIDE_TEXT_MAX_BYTES)), false);
  assert.equal(isTooLong("a".repeat(SIDE_TEXT_MAX_BYTES + 1)), true);
  assert.equal(isTooLong("あ".repeat(SIDE_TEXT_MAX_BYTES / 2)), true);
});

test("a stopped turn is told from a failed one", () => {
  assert.equal(turnFromServer(served("r", { status: "failed", error: "turn cancelled" })).status, "stopped");
  assert.equal(turnFromServer(served("r", { status: "failed", error: "model unavailable" })).status, "failed");
  assert.equal(turnFromServer(served("r", { status: "in_progress", response: null })).response, "");
  assert.notEqual(turnFromServer({ ...served(null), interaction_id: 4 }).id, turnFromServer({ ...served(null), interaction_id: 5 }).id);
});

test("merging keeps the finished turn this tab streamed and otherwise takes the server's", () => {
  const streamed = { ...turnFromServer(served("a")), record: { text: "a" } };
  const unfinished = turnFromServer(served("b", { status: "in_progress", response: "" }));
  const merged = mergeTurns([streamed, unfinished], [
    served("a", { status: "in_progress", response: "" }), served("b", { response: "done" }), served("c"),
  ]);
  assert.equal(merged[0], streamed, "an older read does not take a finished answer back");
  assert.deepEqual(merged.map((turn) => [turn.requestId, turn.status, turn.response]), [
    ["a", "completed", "a"], ["b", "completed", "done"], ["c", "completed", "a"],
  ]);
  assert.deepEqual(mergeTurns([streamed], []), [], "a side chat deleted elsewhere is gone here");
});
