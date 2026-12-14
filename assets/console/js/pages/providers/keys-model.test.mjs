import assert from "node:assert/strict";
import test from "node:test";
import {
  claudeEnvFromRows, firstKeyRow, keyRowToWire, keyRowsFromAuth, keyTableRow, keyTableRows,
  presetFields, presetNote, presetSecret, secretOptions, seedKeyRows, staleReferenceLabel, validKeyName, validateKeyRows, windowText,
} from "./keys-model.js";

test("a single-key auth becomes one default row", () => {
  assert.deepEqual(keyRowsFromAuth({ kind: "api_key", secret: "secret:groq" }), [{ name: "default", secret: "secret:groq", env: "" }]);
  assert.deepEqual(keyRowsFromAuth({ kind: "api_key", env: "GROQ_KEY" }), [{ name: "default", secret: "", env: "GROQ_KEY" }]);
  assert.deepEqual(keyRowsFromAuth({ kind: "api_key", secret: "env:GROQ_KEY" }), [{ name: "default", secret: "", env: "GROQ_KEY" }]);
});

test("saved keys keep their order and source", () => {
  const rows = keyRowsFromAuth({ keys: [{ name: "a", secret: "s1" }, { name: "b", env: "E" }] });
  assert.deepEqual(rows, [{ name: "a", secret: "s1", env: "" }, { name: "b", secret: "", env: "E" }]);
});

test("rows go on the wire with exactly one source", () => {
  assert.deepEqual(keyRowToWire({ name: " a ", secret: "s", env: "ignored" }), { name: "a", secret: "s" });
  assert.deepEqual(keyRowToWire({ name: "b", secret: "", env: " E " }), { name: "b", env: "E" });
});

test("validates names, duplicates and sources", () => {
  assert.match(validateKeyRows([]), /at least one/);
  assert.match(validateKeyRows([{ name: "", secret: "s" }]), /needs a name/);
  assert.match(validateKeyRows([{ name: "a/b", secret: "s" }]), /not a valid key name/);
  assert.match(validateKeyRows([{ name: "a", secret: "s" }, { name: "a", secret: "s" }]), /unique/);
  assert.match(validateKeyRows([{ name: "a", secret: "", env: " " }]), /secret or an environment/);
  assert.equal(validateKeyRows([{ name: "a", secret: "s" }, { name: "b", env: "E" }]), null);
});

test("switching modes carries the first key over", () => {
  assert.deepEqual(seedKeyRows("s", "E"), [{ name: "default", secret: "s", env: "" }]);
  assert.deepEqual(seedKeyRows("", "E"), [{ name: "default", secret: "", env: "E" }]);
  assert.deepEqual(firstKeyRow([{ name: "a", secret: "", env: "E" }, { name: "b", secret: "s", env: "" }]), { secret: "", env: "E" });
  assert.deepEqual(firstKeyRow([]), { secret: "", env: "" });
});

test("a preset picks only a secret that exists and keeps allowlisted env", () => {
  assert.equal(presetSecret({ secret_hint: "groq-key" }, [{ name: "groq-key" }]), "groq-key");
  assert.equal(presetSecret({ secret_hint: "groq-key" }, [{ name: "other" }]), "");
  const fields = presetFields({ driver: "claude", provider: "kimi", base_url: "https://x", env: { API_TIMEOUT_MS: "1", EVIL: "2" }, note: "n" }, ["API_TIMEOUT_MS"]);
  assert.deepEqual(fields.env, { API_TIMEOUT_MS: "1" });
  assert.equal(fields.baseUrl, "https://x");
});

test("claude env rows are checked against the allowlist", () => {
  const allow = ["A", "B"];
  assert.deepEqual(claudeEnvFromRows([{ key: "A", value: "1" }, { key: "", value: "x" }], allow), { env: { A: "1" } });
  assert.match(claudeEnvFromRows([{ key: "C", value: "1" }], allow).error, /not an allowed/);
  assert.match(claudeEnvFromRows([{ key: "A", value: "1" }, { key: "A", value: "2" }], allow).error, /twice/);
  assert.match(claudeEnvFromRows([{ key: "A", value: "x".repeat(4097) }], allow).error, /4 KiB/);
});

test("windows read in human form", () => {
  assert.equal(windowText({ name: "requests_day", remaining: 812, limit: 1000 }), "requests today 812/1,000");
  assert.equal(windowText({ name: "credits", remaining: 3.2, limit: 5 }), "credits $3.20/$5.00");
  assert.equal(windowText({ name: "free_requests_day", remaining: 41, limit: 50 }), "free requests 41/50");
  assert.equal(windowText({ name: "usage_daily", used: 0.4 }), "used today $0.40");
  assert.equal(windowText({ name: "tokens_minute", remaining: 4200 }), "tokens / min 4,200 left");
  assert.equal(windowText({ name: "tokens", remaining: 5000, limit: 6000 }), "tokens 5,000/6,000");
  assert.equal(windowText({ name: "requests" }), "requests not reported");
  assert.equal(windowText({ name: "mystery_window", remaining: 2, limit: 3 }), "mystery window 2/3");
  assert.equal(windowText({ name: "requests", used: 3, limit: 30 }), "requests 3/30 used");
});

test("a key row drops expired cooldowns and reports missing windows", () => {
  const now = Date.parse("2026-12-15T00:00:00Z");
  const row = keyTableRow({
    name: "a", status: "ok",
    cooldowns: [{ model: "*", until: "2026-12-15T01:00:00Z", reason: "credits" }, { model: "g/x", until: "2026-12-14T00:00:00Z" }],
    windows: [],
  }, now);
  assert.equal(row.status, "Cooling down");
  assert.equal(row.tone, "warning");
  assert.deepEqual(row.cooldowns, [{ model: null, until: "2026-12-15T01:00:00Z", reason: "credits" }]);
  assert.equal(row.notReported, true);
  assert.equal(keyTableRow({ name: "b", status: "weird" }, now).status, "Unknown");
  assert.equal(keyTableRows({}, now), null);
  assert.equal(keyTableRows({ keys: [{ name: "a", status: "rejected" }] }, now)[0].tone, "negative");
});

test("secret options keep a saved reference form", () => {
  assert.deepEqual(secretOptions([{ name: "a", set: true }, { name: "b", set: false }], ["secret:a"]),
    [{ value: "secret:a", label: "a" }, { value: "b", label: "b (not set)" }]);
});

test("key names cannot hold the cooldown separators", () => {
  assert.equal(validKeyName("team-a"), true);
  assert.equal(validKeyName("a#b"), false);
  assert.equal(validKeyName("a|b"), false);
  assert.match(validateKeyRows([{ name: "a#b", secret: "s" }]), /not a valid key name/);
});

test("an active key-wide cooldown shows Cooling down unless rejected", () => {
  const now = Date.parse("2026-12-15T00:00:00Z");
  const cooldowns = [{ model: "*", until: "2026-12-15T01:00:00Z" }];
  assert.deepEqual([keyTableRow({ name: "a", status: "ok", cooldowns }, now).tone, keyTableRow({ name: "a", status: "ok", cooldowns }, now).status], ["warning", "Cooling down"]);
  assert.equal(keyTableRow({ name: "a", status: "unknown", cooldowns }, now).status, "Cooling down");
  assert.equal(keyTableRow({ name: "a", status: "rejected", cooldowns }, now).status, "Rejected");
  assert.equal(keyTableRow({ name: "a", status: "ok", cooldowns: [{ model: "g/x", until: "2026-12-15T01:00:00Z" }] }, now).status, "OK");
});

test("several, single, several keeps rows 2..N", () => {
  const previous = [{ name: "main", secret: "s1", env: "" }, { name: "b", secret: "s2", env: "" }, { name: "c", secret: "", env: "E" }];
  assert.deepEqual(seedKeyRows("s9", "", previous), [{ name: "main", secret: "s9", env: "" }, previous[1], previous[2]]);
  assert.deepEqual(seedKeyRows("", "E", []), [{ name: "default", secret: "", env: "E" }]);
});

test("the preset note names a missing suggested secret", () => {
  const preset = { note: "n", docs: "https://d", secret_hint: "groq-key" };
  assert.equal(presetNote(preset, []).suggestedSecret, "groq-key");
  assert.equal(presetNote(preset, [{ name: "groq-key" }]).suggestedSecret, "");
  assert.equal(presetNote(preset, []).docs, "https://d");
});

test("stale references have readable labels", () => {
  assert.equal(staleReferenceLabel("env:X"), "env: X");
  assert.equal(staleReferenceLabel("secret:foo"), "foo (not set)");
});
