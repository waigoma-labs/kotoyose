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
