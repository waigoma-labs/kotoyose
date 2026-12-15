import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_BRIDGE_TOOLS, bridgeAuth, bridgeNote, bridgeTargets, parseTools, toolsText } from "./bridge-model.js";

const connections = [
  { id: "nv", driver: "openai", kind: "api_key" },
  { id: "box", driver: "openai", kind: "endpoint" },
  { id: "box2", driver: "openai", auth: { kind: "local_llm" } },
  { id: "claude-sub", driver: "claude", kind: "subscription" },
  { id: "claude-key", driver: "claude", kind: "api_key" },
  { id: "oa-sub", driver: "openai", kind: "subscription" },
  { id: "nv-claude", driver: "claude", kind: "bridge", connection: "nv" },
];

test("bridgeTargets keeps only OpenAI-compatible connections with a key or an endpoint", () => {
  assert.deepEqual(bridgeTargets(connections), ["nv", "box", "box2"]);
  assert.deepEqual(bridgeTargets(undefined), []);
});

test("bridgeAuth omits the default tools and keeps an empty list", () => {
  assert.deepEqual(bridgeAuth({ connection: "nv", tools: [...DEFAULT_BRIDGE_TOOLS] }), { kind: "bridge", connection: "nv" });
  assert.deepEqual(bridgeAuth({ connection: "nv", tools: ["Read", "Bash"] }), { kind: "bridge", connection: "nv", tools: ["Read", "Bash"] });
  assert.deepEqual(bridgeAuth({ connection: "nv", tools: [] }), { kind: "bridge", connection: "nv", tools: [] });
  assert.deepEqual(bridgeAuth({ connection: "nv" }), { kind: "bridge", connection: "nv" });
});

test("parseTools and toolsText round-trip the comma separated field", () => {
  assert.deepEqual(parseTools(" Read, Edit ,, Bash "), ["Read", "Edit", "Bash"]);
  assert.deepEqual(parseTools("  "), []);
  assert.equal(toolsText(undefined), "Read, Edit, Write, Bash, Glob, Grep");
  assert.equal(toolsText([]), "");
  assert.equal(toolsText(["Read"]), "Read");
});

test("bridgeNote names the target of a bridge connection only", () => {
  assert.equal(bridgeNote(connections[6]), "Claude Code via nv");
  assert.equal(bridgeNote({ id: "x", auth: { kind: "bridge", connection: "box" } }), "Claude Code via box");
  assert.equal(bridgeNote(connections[0]), "");
  assert.equal(bridgeNote(undefined), "");
});
