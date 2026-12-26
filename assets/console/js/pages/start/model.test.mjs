import assert from "node:assert/strict";
import test from "node:test";

import { connectionFor, firstModel, isFresh, placeFor, toolRows } from "./model.js";

const sub = (id, provider, auth, on = "local") => ({ id, provider, kind: "subscription", on, state: { auth } });

test("only a Host without connections is fresh", () => {
  assert.equal(isFresh({ connections: {} }), true);
  assert.equal(isFresh({ connections: { a: {} } }), false);
  assert.equal(isFresh(null), false);
});

test("tools show the working connection of this machine, installed ones first", () => {
  const rows = toolRows(
    { codex: { installed: false }, cursor: { installed: true }, claude: { installed: true } },
    [sub("old", "claude", "logged_out"), sub("good", "claude", "ok"), sub("away", "cursor", "ok", "child:lab")]);
  assert.deepEqual(rows.map((row) => [row.provider, row.connection?.id ?? null, row.ready]),
    [["claude", "good", true], ["cursor", null, false], ["codex", null, false]]);
});

test("a tool is connected with the login its CLI already has", () => {
  assert.equal(connectionFor("claude").body.auth.config_dir, "~/.claude");
  const cursor = connectionFor("cursor", ["cursor-sub", "cursor-sub-2"]);
  assert.deepEqual([cursor.name, cursor.body.driver, cursor.body.auth.config_dir], ["cursor-sub-3", "acp", null]);
});

test("choosing a folder keeps the place's other settings", () => {
  assert.deepEqual(placeFor(undefined, null), { on: "host", isolation: "local", cwd: null, roots: [], description: null });
  const place = { on: "host", isolation: "isolated", cwd: "/srv/a", roots: ["/srv/a"], description: "Work" };
  assert.deepEqual(placeFor(place, "/srv/b"), { ...place, cwd: "/srv/b", roots: ["/srv/a", "/srv/b"] });
  assert.deepEqual(placeFor(place, "/srv/a"), place);
});

test("the first chat opens with a model that can run", () => {
  const model = (ref, connection) => ({ model_ref: ref, places: { host: { connection } } });
  const catalog = { models: [model("claude/x", "claude-sub"), model("codex/y", "codex-sub")] };
  const connections = [sub("claude-sub", "claude", "logged_out"), sub("codex-sub", "codex", "ok")];
  assert.equal(firstModel(catalog, connections), "codex/y");
  assert.equal(firstModel(catalog, []), null);
});
