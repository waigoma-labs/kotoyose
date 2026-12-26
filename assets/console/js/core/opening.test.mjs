// What makes the Console open and stay up to date with few round trips: early.js and poll-reader.js.
import assert from "node:assert/strict";
import { test } from "node:test";
import { takeEarly } from "./early.js";
import { createPollReader } from "./poll-reader.js";

test("a read started early is handed out once, and not when it is old", () => {
  const env = { kotoyoseEarly: { at: 1000, reads: { "/a": "A", "/b": "B" } } };
  assert.equal(takeEarly("/a", env, 2000), "A");
  assert.equal(takeEarly("/a", env, 2000), null);
  assert.equal(takeEarly("/b", env, 60_000), null);
  assert.equal(takeEarly("/c", env, 2000), null);
  assert.equal(takeEarly("/a", {}, 2000), null);
});

function reader(answer = { summary: "S", agents: "A", queue: "Q" }) {
  const calls = [];
  const one = (part) => async (key) => { calls.push([part, key]); return part; };
  return {
    calls,
    poll: createPollReader({
      one: { summary: one("summary"), agents: one("agents"), queue: one("queue") },
      all: async (key) => { calls.push(["all", key]); return answer; },
    }),
  };
}

test("the parts of one conversation asked for together are one request", async () => {
  const { calls, poll } = reader();
  assert.deepEqual(await Promise.all([poll.read("summary"), poll.read("agents", "k"), poll.read("queue", "k")]), ["S", "A", "Q"]);
  assert.deepEqual(calls, [["all", "k"]]);
});

test("a part alone, or parts of two conversations, are read by themselves", async () => {
  const { calls, poll } = reader();
  await poll.read("queue", "k");
  await Promise.all([poll.read("summary"), poll.read("agents", "k"), poll.read("queue", "other")]);
  assert.deepEqual(calls, [["queue", "k"], ["summary", undefined], ["agents", "k"], ["queue", "other"]]);
});

test("a part the Host could not read fails alone", async () => {
  const { poll } = reader({ summary: "S", agents: "A", queue: null });
  const results = await Promise.allSettled([poll.read("summary"), poll.read("agents", "k"), poll.read("queue", "k")]);
  assert.deepEqual(results.map(({ status }) => status), ["fulfilled", "fulfilled", "rejected"]);
});
