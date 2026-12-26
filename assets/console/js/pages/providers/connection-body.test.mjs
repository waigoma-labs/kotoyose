import assert from "node:assert/strict";
import test from "node:test";
import { connectionBody } from "./connection-body.js";

const base = {
  driver: "openai", provider: "groq", on: "local", kind: "api_key", baseUrl: "https://api.groq.com/openai/v1",
  dataPolicy: "no_training", showQuota: true, keyMode: "single", secret: "groq-key", env: "", keyRows: [], claudeEnvRows: [],
};

test("a single key sends the secret and no env or keys", () => {
  assert.deepEqual(connectionBody(base), {
    driver: "openai", provider: "groq", on: "local",
    auth: { kind: "api_key", secret: "groq-key", base_url: "https://api.groq.com/openai/v1" },
    data_policy: "no_training", show_quota: true,
  });
});

test("a single env variable is sent when no secret is chosen", () => {
  const body = connectionBody({ ...base, secret: "", env: " GROQ_KEY " });
  assert.deepEqual(body.auth, { kind: "api_key", secret: null, env: "GROQ_KEY", base_url: "https://api.groq.com/openai/v1" });
});

test("several keys send keys only, each with one source", () => {
  const body = connectionBody({
    ...base, keyMode: "multiple", secret: "ignored",
    keyRows: [{ name: "a", secret: "s1", env: "" }, { name: "b", secret: "", env: "E2" }],
  });
  assert.deepEqual(body.auth, {
    kind: "api_key", keys: [{ name: "a", secret: "s1" }, { name: "b", env: "E2" }], base_url: "https://api.groq.com/openai/v1",
  });
  assert.equal("secret" in body.auth, false);
});

test("claude with an api key sends env; others do not", () => {
  const claude = { ...base, driver: "claude", claudeEnvRows: [{ key: "API_TIMEOUT_MS", value: "1" }, { key: "", value: "" }] };
  assert.deepEqual(connectionBody(claude).env, { API_TIMEOUT_MS: "1" });
  assert.deepEqual(connectionBody({ ...claude, claudeEnvRows: [] }).env, {});
  assert.equal("env" in connectionBody({ ...claude, driver: "openai" }), false);
  assert.equal("env" in connectionBody({ ...claude, kind: "subscription" }), false);
});

test("a saved env is kept while the same secret stays chosen", () => {
  assert.equal(connectionBody(base, { secret: "groq-key", env: "OLD" }).auth.env, "OLD");
  assert.equal("env" in connectionBody(base, { secret: "other" }).auth, false);
});

test("subscription and local endpoints keep their shapes", () => {
  assert.deepEqual(connectionBody({ ...base, kind: "subscription", configDir: "~/c", home: "" }).auth,
    { kind: "subscription", config_dir: "~/c", home: null });
  assert.deepEqual(connectionBody({ ...base, kind: "local_llm", baseUrl: " http://x " }).auth,
    { kind: "local_llm", base_url: "http://x" });
});

test("a bridge connection sends the target and tools, no key fields, and keeps the extra env", () => {
  const body = connectionBody({
    ...base, driver: "claude", kind: "bridge", provider: "nvidia", bridgeConnection: "nv", bridgeTools: ["Read"],
    claudeEnvRows: [{ key: "MAX_THINKING_TOKENS", value: "0" }],
  });
  assert.deepEqual(body.auth, { kind: "bridge", connection: "nv", tools: ["Read"] });
  assert.equal(body.provider, null);
  assert.deepEqual(body.env, { MAX_THINKING_TOKENS: "0" });
  assert.equal(body.on, "local");
});

test("artifacts are sent only for a claude subscription on this machine", () => {
  const on = { ...base, driver: "claude", kind: "subscription", artifacts: true };
  assert.equal(connectionBody(on).artifacts, true);
  assert.equal(connectionBody({ ...on, on: "isolated" }).artifacts, true);
  for (const other of [{ artifacts: false }, { on: "child:win" }, { kind: "api_key" }, { driver: "codex" }]) {
    assert.equal("artifacts" in connectionBody({ ...on, ...other }), false);
  }
});
