import assert from "node:assert/strict";
import { test } from "node:test";
import {
  HISTORY_PAGE_SIZE, delegatedParent, emptyPaging, mergeLatestPage, prependOlderPage, withLegacyHandoff,
} from "./history-paging.js";

const turns = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => ({ id: from + i, prompt: `q${from + i}` }));
const ids = (list) => list.map((turn) => turn.id);
const latestPage = (list, total, hasOlder = true) => ({
  turns: list, has_older: hasOlder, older_cursor: hasOlder ? list[0].id : null, turn_total: total, first_turn: hasOlder ? { id: 1 } : null,
});

test("the page size is 40", () => assert.equal(HISTORY_PAGE_SIZE, 40));

test("the first page sets the cursor and counts the turns before it", () => {
  const merged = mergeLatestPage([], emptyPaging(), latestPage(turns(61, 100), 100));
  assert.deepEqual(ids(merged.turns), ids(turns(61, 100)));
  assert.deepEqual(merged.paging, { hasOlder: true, olderCursor: 61, olderCount: 60, firstTurn: { id: 1 } });
  const whole = mergeLatestPage([], emptyPaging(), latestPage(turns(1, 3), 3, false));
  assert.deepEqual(whole.paging, emptyPaging());
});

test("a newer page replaces the turns it overlaps and keeps the older ones loaded", () => {
  const loaded = turns(21, 100);
  const paging = { hasOlder: true, olderCursor: 21, olderCount: 20, firstTurn: { id: 1 } };
  const fresh = turns(62, 101).map((turn) => ({ ...turn, fresh: true }));
  const merged = mergeLatestPage(loaded, paging, latestPage(fresh, 101));
  assert.deepEqual(ids(merged.turns), ids(turns(21, 61)).concat(ids(fresh)));
  assert.equal(merged.turns.find((turn) => turn.id === 100).fresh, true, "an overlapped turn is the new one");
  assert.equal(merged.turns.find((turn) => turn.id === 30).fresh, undefined);
  assert.deepEqual(merged.paging, paging, "the cursor to the older pages is untouched");
});

test("a page that does not reach the loaded turns replaces everything", () => {
  const merged = mergeLatestPage(turns(21, 60), { hasOlder: true, olderCursor: 21, olderCount: 20, firstTurn: null }, latestPage(turns(101, 140), 140));
  assert.deepEqual(ids(merged.turns), ids(turns(101, 140)));
  assert.equal(merged.paging.olderCursor, 101);
  assert.equal(merged.paging.olderCount, 100);
});

test("an older page goes in front, without turns already loaded, and moves the cursor", () => {
  const paging = { hasOlder: true, olderCursor: 61, olderCount: 60, firstTurn: { id: 1 } };
  const next = prependOlderPage(turns(61, 100), paging, { turns: turns(21, 61), has_older: true, older_cursor: 21 });
  assert.deepEqual(ids(next.turns), ids(turns(21, 100)));
  assert.deepEqual(ids(next.added), ids(turns(21, 60)));
  assert.deepEqual(next.paging, { hasOlder: true, olderCursor: 21, olderCount: 20, firstTurn: { id: 1 } });
  const last = prependOlderPage(next.turns, next.paging, { turns: turns(1, 20), has_older: false, older_cursor: null });
  assert.deepEqual(last.paging, emptyPaging());
  assert.deepEqual(ids(last.turns), ids(turns(1, 100)));
});

const LEGACY = "Previous conversation:\nUser: hi\nAssistant: hello\n\nthe real question";

test("the old handoff text is read from first_turn while that turn is not loaded", () => {
  const first = { id: 1, prompt: LEGACY, model: "m" };
  const paging = { hasOlder: true, olderCursor: 5, olderCount: 4, firstTurn: first };
  const result = withLegacyHandoff(turns(5, 8), paging, false);
  assert.equal(result.handoff.turns_included, 1);
  assert.equal(result.turns[0].id, 5, "the loaded turns are left alone");
  assert.equal(withLegacyHandoff(turns(5, 8), paging, true).handoff, null, "a real handoff wins");
});

test("once loaded, the first turn's prompt is cut to the user's part and keeps its record", () => {
  const first = { id: 1, prompt: LEGACY, model: "m" };
  const paging = emptyPaging();
  const result = withLegacyHandoff([first, ...turns(2, 3)], paging, false);
  assert.equal(result.turns[0].prompt, "the real question");
  assert.equal(result.handoff.tail, "User: hi\nAssistant: hello");
  // Read again (the turn is kept as it is): the record is still found.
  const again = withLegacyHandoff(result.turns, paging, false);
  assert.equal(again.handoff, result.handoff);
  assert.equal(again.turns, result.turns);
});

test("the delegating conversation is found in the unloaded first turn too", () => {
  const first = { id: 1, metadata: { parent_conversation_key: "chat:parent" } };
  assert.equal(delegatedParent(turns(5, 6), { ...emptyPaging(), hasOlder: true, firstTurn: first }), "chat:parent");
  assert.equal(delegatedParent([first, ...turns(5, 6)], emptyPaging()), "chat:parent");
  assert.equal(delegatedParent(turns(5, 6), emptyPaging()), undefined);
});
