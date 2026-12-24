import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SIDE_TEXT_MAX_BYTES, isTooLong, mergeTurns, pickSideModel, settleSideChoice, sideReasonText, turnFromServer,
} from "./side-model.js";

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

const sel = (model, effort = null, connection = "local") => ({ model, effort, connection });
const offering = (...names) => names.map((name) => ({ name, auth: "subscription", disabled: null }));
const option = (model, extra = {}) => ({
  model, default_effort: null, disabled: null, connections: offering("local"), default_connection: "local", ...extra,
});
const models = {
  current: sel("claude/other", "low"), main: sel("claude/main", "high"),
  options: [option("claude/main", { default_effort: "medium" }), option("claude/other"),
    option("claude/third", { default_effort: "medium" }), option("claude/no", { disabled: "why" })],
};

test("a picked model keeps the effort it runs with, else takes its own; the running one is no choice", () => {
  assert.deepEqual(pickSideModel(models, null, "claude/main"), sel("claude/main", "high"));
  assert.deepEqual(pickSideModel(models, null, "claude/third"), sel("claude/third", "medium"));
  assert.deepEqual(pickSideModel(models, null, "claude/third", null), sel("claude/third"));
  assert.equal(pickSideModel(models, sel("claude/third"), "claude/other"), null);
  assert.deepEqual(pickSideModel(models, null, "claude/other", "high"), sel("claude/other", "high"));
  assert.deepEqual(pickSideModel(models, sel("claude/third"), "claude/no"), sel("claude/third"), "a disabled row");
});

test("a connection stays with the model that runs on it; only an offered one can be picked", () => {
  const two = offering("local", "work");
  const running = {
    current: sel("claude/a", "low", "work"), main: sel("claude/a", "low"),
    options: [
      option("claude/a", { connections: two }),
      option("claude/b", { connections: [...two, { name: "free", disabled: "why" }], default_connection: "work" }),
    ],
  };
  assert.deepEqual(pickSideModel(running, null, "claude/b"), sel("claude/b", null, "work"), "the model's default");
  assert.equal(pickSideModel(running, null, "claude/a"), null, "the running model keeps its connection");
  assert.deepEqual(pickSideModel(running, null, "claude/a", undefined, "local"), sel("claude/a", "low"));
  for (const refused of ["free", "gone"]) {
    assert.equal(pickSideModel(running, null, "claude/b", undefined, refused), null, refused);
  }
  assert.equal(settleSideChoice(running, sel("claude/b", null, "free")), null);
  assert.equal(settleSideChoice(running, sel("claude/b", null, "gone")), null);
});

test("a choice that now runs, or is not offered, is dropped", () => {
  assert.equal(settleSideChoice(models, sel("claude/other", "low")), null);
  assert.equal(settleSideChoice(models, sel("claude/no")), null);
  assert.equal(settleSideChoice(models, sel("claude/gone")), null);
  assert.deepEqual(settleSideChoice(models, sel("claude/main")), sel("claude/main"));
  assert.deepEqual(settleSideChoice(null, sel("claude/main")), sel("claude/main"), "nothing known yet");
});
