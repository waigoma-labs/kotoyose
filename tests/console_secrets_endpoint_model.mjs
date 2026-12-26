// Pure helpers behind the Keys and Connect other apps pages.
import assert from "node:assert/strict";
import { test } from "node:test";

const secrets = await import("../assets/console/js/pages/secrets/model.js");
const endpoint = await import("../assets/console/js/pages/endpoint/model.js");

test("suggestSecretName normalizes to a safe lowercase name", () => {
  assert.equal(secrets.suggestSecretName("OPENAI_API_KEY"), "openai_api_key");
  assert.equal(secrets.suggestSecretName("  a b/c  "), "a-b-c");
  assert.equal(secrets.suggestSecretName(""), "secret-key");
  assert.equal(secrets.suggestSecretName("x".repeat(200)).length, 128);
});

test("collectFallbackUnmanaged lists env: connections and literal MCP values only", () => {
  const items = secrets.collectFallbackUnmanaged({
    connections: { a: { provider: "openai", secret: "env:OPENAI_API_KEY" }, b: { provider: "x", secret: "secret:b" } },
    mcps: {
      hub: { headers: { Authorization: "Bearer abc", "X-Forward": "{{header:X-Forward}}", Empty: "" }, env: { TOKEN: "t" } },
      none: {},
    },
  });
  assert.deepEqual(items.map((item) => [item.label, item.current, item.suggested_name]), [
    ["connection:a (openai)", "env:OPENAI_API_KEY", "openai_api_key"],
    ["mcp:hub env.TOKEN", "literal", "hub-token"],
    ["mcp:hub headers.Authorization", "literal", "hub-authorization"],
  ]);
});

test("a secret says what it ends in and what uses it", () => {
  assert.equal(secrets.formatMasked({ set: false }), "—");
  assert.equal(secrets.formatMasked({ set: true }), "••••");
  assert.equal(secrets.formatMasked({ set: true, last4: "abcd" }), "••••abcd");
  assert.equal(secrets.usedByText([]), "Not used");
  assert.equal(secrets.usedByText(["connections.openai", "mcps.weather"]), "Used by openai, MCP weather");
});

test("the common kinds come before the tags already in use, each once", () => {
  assert.deepEqual(secrets.tagSuggestions(null), ["API key", "Token", "Password"]);
  assert.deepEqual(secrets.tagSuggestions({ a: ["Work", "Token"], b: ["Work"] }), ["API key", "Token", "Password", "Work"]);
});

test("an app is summed up in a line, and gets a key name that is free", () => {
  assert.equal(endpoint.clientSummary({ aliases: ["*"], max_surface: "write", workspace_roots: [] }), "All models · Chat only, no folders");
  assert.equal(endpoint.clientSummary({ aliases: ["a", "b"], max_surface: "write", workspace_roots: ["/w"] }), "2 models · Can read and edit files in 1 folder");
  assert.equal(endpoint.clientSummary({ aliases: ["a"], max_surface: "full", workspace_roots: ["/w", "/x"] }), "1 model · Can do everything in 2 folders");
  assert.equal(endpoint.nextKeyName("notes", []), "notes");
  assert.equal(endpoint.nextKeyName("notes", [{ name: "notes" }, { name: "notes-2" }]), "notes-3");
  assert.equal(endpoint.nextKeyName("admin", []), "admin-2");
  const client = { places: ["local", "child:win", "child:gone"] };
  assert.deepEqual(endpoint.unenrolledPlaces(client, new Set(["child:win"])), ["child:gone"]);
  assert.deepEqual(endpoint.unenrolledPlaces(client, null), []);
  assert.equal(endpoint.clientHash("a b"), "#/settings/apps/clients/a%20b");
});
