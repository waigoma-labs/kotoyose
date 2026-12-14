import assert from "node:assert/strict";
import test from "node:test";
import { attentionItems } from "./index.js";

const config = { connections: { "a#b": { driver: "openai", provider: "groq", auth: { kind: "api_key" } }, team: {} } };
const connections = [{ id: "a#b", driver: "openai", provider: "groq", kind: "api_key", state: {} }];
const until = new Date(Date.now() + 60_000).toISOString();
const pool = (key) => ({ pools: { [key]: { cooldown_until: until, last_error: "429" } } });

test("a key cooldown names the key and links the model", () => {
  const [item] = attentionItems(config, pool("team#k1|groq/llama"), [], null);
  assert.match(item.title, /^team · key k1 · .*llama.* cooling down$/);
  assert.equal(item.action.href, "#/models/groq%2Fllama");
});

test("an all-models cooldown links the connection, not a model", () => {
  const [item] = attentionItems(config, pool("a#b#k2|*"), connections, null);
  assert.match(item.title, /^a#b · key k2 · All models cooling down$/);
  assert.match(item.action.href, /\/connection\/a%23b$/);
  assert.equal(item.action.href.includes("/models/"), false);
});

test("a connection id with # is not split into a key", () => {
  const [item] = attentionItems(config, pool("a#b|*"), connections, null);
  assert.match(item.title, /^a#b · All models cooling down$/);
});

test("an unknown connection with a wildcard has no action", () => {
  const [item] = attentionItems({ connections: {} }, pool("ghost|*"), [], null);
  assert.equal(item.action, undefined);
});
