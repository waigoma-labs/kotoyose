import assert from "node:assert/strict";
import test from "node:test";
import { cooldownSource, parseCooldownKey } from "./cooldown-key.js";

test("parses the plain connection and model key", () => {
  assert.deepEqual(parseCooldownKey("groq|groq/llama"), { connection: "groq", key: "", model: "groq/llama" });
});

test("parses a per-key cooldown", () => {
  assert.deepEqual(parseCooldownKey("groq#team-a|groq/llama"), { connection: "groq", key: "team-a", model: "groq/llama" });
});

test("a wildcard means every model, with or without a key", () => {
  assert.equal(parseCooldownKey("groq#a|*").model, null);
  assert.deepEqual(parseCooldownKey("groq|*"), { connection: "groq", key: "", model: null });
});

test("keeps a model ref that has its own separators", () => {
  assert.equal(parseCooldownKey("c#k|openrouter/a|b").model, "openrouter/a|b");
});

test("names the connection and key", () => {
  assert.equal(cooldownSource({ connection: "groq", key: "a" }), "groq · key a");
  assert.equal(cooldownSource({ connection: "groq", key: "" }), "groq");
});

test("known connection ids resolve ids that contain #", () => {
  const ids = ["a", "a#b", "team"];
  assert.deepEqual(parseCooldownKey("a#b|openai/gpt", ids), { connection: "a#b", key: "", model: "openai/gpt" });
  assert.deepEqual(parseCooldownKey("a#b#k1|openai/gpt", ids), { connection: "a#b", key: "k1", model: "openai/gpt" });
  assert.deepEqual(parseCooldownKey("a#b|*", ids), { connection: "a#b", key: "", model: null });
});

test("a key named like a longer connection prefers the longest known id", () => {
  assert.deepEqual(parseCooldownKey("a#b|m", ["a", "a#b"]).connection, "a#b");
  assert.deepEqual(parseCooldownKey("a#c|m", ["a", "a#b"]), { connection: "a", key: "c", model: "m" });
});

test("model refs with slashes and colons survive", () => {
  assert.deepEqual(parseCooldownKey("team#k|openrouter/qwen:free", ["team"]), { connection: "team", key: "k", model: "openrouter/qwen:free" });
  assert.deepEqual(parseCooldownKey("team|ollama/llama3:8b", ["team"]), { connection: "team", key: "", model: "ollama/llama3:8b" });
});

test("falls back to the plain split when no id is known", () => {
  assert.deepEqual(parseCooldownKey("x#k|m", ["other"]), { connection: "x", key: "k", model: "m" });
});
