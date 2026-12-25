import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import { _resetForTest, keepConversation, keptConversation, sameTurns, shownPage } from "./conversation-cache.js";

beforeEach(_resetForTest);

const turn = (id, more = {}) => ({ id, prompt: `q${id}`, status: "completed", ...more });

test("the kept page starts where the read page started and holds the turns finished since", () => {
  const detail = { turns: [turn(3), turn(4)], turn_total: 4, has_older: true, older_cursor: 3 };
  const page = shownPage(detail, [turn(1), turn(2), turn(3), turn(4), turn(5)]);
  assert.deepEqual(page.turns.map(({ id }) => id), [3, 4, 5]);
  assert.equal(page.turn_total, 5);
  assert.equal(page.older_cursor, 3);
});

test("a turn still running is not kept, and a page that does not line up is not kept at all", () => {
  const detail = { turns: [turn(3)] };
  assert.deepEqual(shownPage(detail, [turn(3), turn(4, { status: "in_progress" })]).turns.map(({ id }) => id), [3]);
  assert.equal(shownPage(detail, [turn(8)]), null);
  assert.equal(shownPage({ turns: [] }, []), null);
});

test("only the last few conversations are kept", () => {
  for (let i = 0; i < 10; i += 1) keepConversation(`k${i}`, { detail: {} });
  assert.equal(keptConversation("k3"), null);
  assert.ok(keptConversation("k4") && keptConversation("k9"));
  keepConversation("k9", { detail: null });
  assert.equal(keptConversation("k9"), null);
});

test("a turn finished on this screen never counts as the stored one", () => {
  assert.ok(sameTurns([turn(1)], [turn(1)]));
  assert.ok(!sameTurns([turn(1)], [turn(1, { response: "x" })]));
  const cyclic = turn(1); cyclic._turnRecord = { cyclic };
  assert.ok(!sameTurns([cyclic], [turn(1)]));
});
