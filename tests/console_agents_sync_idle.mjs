// How often the open chat asks the Host what runs (pages/chat/agents-sync.js): every 3 seconds while something does, less
// often once nothing has for a while.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const memory = () => ({ getItem: () => null, setItem() {}, removeItem() {}, clear() {} });
globalThis.sessionStorage ??= memory();
globalThis.localStorage ??= memory();

const load = (path) => import(new URL(`../assets/console/js/${path}`, import.meta.url));
const { api } = await load("core/api.js");
const { createAgentsSync } = await load("pages/chat/agents-sync.js");

const settle = async () => { for (let i = 0; i < 30; i += 1) await Promise.resolve(); };

/** Runs the sync on a clock of its own; `seconds(n)` returns how many times it asked in the next n seconds. */
async function setUp(t, { conversations = () => ({}), busy = () => false } = {}) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let clock = 0;
  let asked = 0;
  let key = "chat:a";
  api.agentsSummary = async () => { asked += 1; return { conversations: conversations() }; };
  api.conversationAgents = async () => ({ agents: [], commands: 0, parent_turn_id: null });
  const sync = createAgentsSync({ getConversationKey: () => key, isBusy: busy, isAlive: () => true, now: () => clock });
  t.after(() => sync.cleanup());
  sync.start();
  await settle();
  return {
    sync,
    open: (next) => { key = next; },
    seconds: async (count) => {
      const before = asked;
      for (let i = 0; i < count; i += 1) { clock += 1000; t.mock.timers.tick(1000); await settle(); }
      return asked - before;
    },
  };
}

test("while a child agent runs anywhere it asks every 3 seconds", async (t) => {
  const { seconds } = await setUp(t, { conversations: () => ({ "chat:b": { running: 1 } }) });
  assert.equal(await seconds(120), 40);
});

test("a chat where nothing runs is asked about less and less, up to every 12 seconds", async (t) => {
  const { seconds } = await setUp(t);
  assert.ok(await seconds(9) >= 3);
  await seconds(60);
  assert.equal(await seconds(120), 10);
});

test("something started here, a refresh or another chat brings the short interval back", async (t) => {
  let busy = false;
  const { seconds, sync, open } = await setUp(t, { busy: () => busy });
  await seconds(120);
  busy = true;
  assert.ok(await seconds(3) >= 1, "asked at once");
  assert.equal(await seconds(30), 10);
  busy = false;
  await seconds(120);
  sync.refreshNow();
  await settle();
  assert.ok(await seconds(9) >= 2);
  await seconds(120);
  open("chat:c");
  await seconds(12);
  assert.ok(await seconds(9) >= 2);
});
