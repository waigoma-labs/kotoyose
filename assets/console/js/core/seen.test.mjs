// The read-position tracker: sends a position once, never moves back, and does not hide a position the Host rounded down.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createSeenTracker } from "./seen.js";

function fakeHost(overrides = {}) {
  const calls = [];
  const send = async (key, id) => {
    calls.push([key, id]);
    if (overrides.fail) throw new Error("offline");
    return { conversation_key: key, seen_interaction_id: overrides.seen ? overrides.seen(id) : id };
  };
  return { calls, send };
}

test("a_position_is_sent_once_and_a_smaller_or_equal_one_never_again", async () => {
  const host = fakeHost();
  const tracker = createSeenTracker({ send: host.send });
  assert.equal(await tracker.mark("chat:a", 10), true);
  assert.equal(await tracker.mark("chat:a", 10), false);
  assert.equal(await tracker.mark("chat:a", 7), false);
  assert.equal(await tracker.mark("chat:a", 11), true);
  assert.equal(await tracker.mark("chat:b", 10), true);
  assert.deepEqual(host.calls, [["chat:a", 10], ["chat:a", 11], ["chat:b", 10]]);
});

test("a_second_call_while_the_first_is_on_its_way_sends_nothing", async () => {
  const host = fakeHost();
  const tracker = createSeenTracker({ send: host.send });
  const [first, second, smaller] = await Promise.all([
    tracker.mark("chat:a", 5),
    tracker.mark("chat:a", 5),
    tracker.mark("chat:a", 4),
  ]);
  assert.deepEqual([first, second, smaller], [true, false, false]);
  assert.equal(host.calls.length, 1);
});

test("invalid_input_sends_nothing", async () => {
  const host = fakeHost();
  const tracker = createSeenTracker({ send: host.send });
  for (const [key, id] of [["", 3], [null, 3], ["chat:a", 0], ["chat:a", -2], ["chat:a", null], ["chat:a", "x"], ["chat:a", 1.5], ["chat:a", undefined]]) {
    assert.equal(await tracker.mark(key, id), false);
  }
  assert.equal(host.calls.length, 0);
  // A numeric string is what the Host's JSON never gives, but it is an id all the same.
  assert.equal(await tracker.mark("chat:a", "12"), true);
  assert.deepEqual(host.calls, [["chat:a", 12]]);
});

test("a_failure_is_swallowed_and_the_same_position_can_be_sent_again", async () => {
  let fail = true;
  const calls = [];
  const tracker = createSeenTracker({
    send: async (key, id) => {
      calls.push(id);
      if (fail) throw new Error("401");
      return { seen_interaction_id: id };
    },
  });
  assert.equal(await tracker.mark("chat:a", 3), false);
  fail = false;
  assert.equal(await tracker.mark("chat:a", 3), true);
  assert.deepEqual(calls, [3, 3]);
});

test("an_id_the_host_rounded_down_is_not_sent_again_until_a_larger_one_comes", async () => {
  // The turn was not finished when the request arrived: the Host kept an older position.
  const calls = [];
  let finished = false;
  const tracker = createSeenTracker({
    send: async (key, id) => {
      calls.push(id);
      return { seen_interaction_id: finished || id < 9 ? id : id - 1 };
    },
  });
  assert.equal(await tracker.mark("chat:a", 9), false);
  assert.equal(await tracker.mark("chat:a", 9), false, "not again, as a poll every 15 seconds would");
  assert.equal(await tracker.mark("chat:a", 8), false, "a smaller id is covered too");
  assert.deepEqual(calls, [9]);
  finished = true;
  assert.equal(await tracker.mark("chat:a", 10), true, "a larger id is sent");
  assert.deepEqual(calls, [9, 10]);
});

test("force_sends_a_rounded_down_id_again_once_the_turn_is_known_to_be_finished", async () => {
  let finished = false;
  const calls = [];
  const tracker = createSeenTracker({
    send: async (key, id) => { calls.push(id); return { seen_interaction_id: finished ? id : id - 1 }; },
  });
  assert.equal(await tracker.mark("chat:a", 9), false);
  finished = true;
  assert.equal(await tracker.mark("chat:a", 9), false);
  assert.equal(await tracker.mark("chat:a", 9, { force: true }), true);
  assert.equal(await tracker.mark("chat:a", 9, { force: true }), false, "confirmed now: nothing more is sent");
  assert.deepEqual(calls, [9, 9]);
});

test("listeners_hear_only_confirmed_positions", async () => {
  const heard = [];
  const host = fakeHost({ seen: (id) => (id === 2 ? 1 : id) });
  const tracker = createSeenTracker({ send: host.send });
  const stop = tracker.onConfirmed((key, id) => heard.push([key, id]));
  await tracker.mark("chat:a", 1);
  await tracker.mark("chat:a", 2);
  stop();
  await tracker.mark("chat:a", 3);
  assert.deepEqual(heard, [["chat:a", 1]]);
});

test("the_memory_is_bounded_and_forgets_the_oldest_conversation_first", async () => {
  const host = fakeHost();
  const tracker = createSeenTracker({ send: host.send, limit: 2 });
  await tracker.mark("chat:a", 1);
  await tracker.mark("chat:b", 1);
  await tracker.mark("chat:c", 1);
  assert.equal(await tracker.mark("chat:b", 1), false);
  assert.equal(await tracker.mark("chat:a", 1), true, "forgotten, so it is sent again (harmless: the Host never moves back)");
});
