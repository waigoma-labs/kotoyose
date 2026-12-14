import assert from "node:assert/strict";
import test from "node:test";

import { deleteImpact, deleteNote } from "./connection-delete.js";

const config = { models: {
  "openai/only": { connections: ["a"] },
  "openai/shared": { connections: ["a", "b"] },
  "openai/other": { connections: ["b"] },
  "openai/free": {},
} };

test("delete impact separates models that lose a pin from models that lose every pin", () => {
  assert.deepEqual(deleteImpact(config, "a"), { unpinned: ["openai/only", "openai/shared"], unrestricted: ["openai/only"] });
  assert.deepEqual(deleteImpact(config, "zzz"), { unpinned: [], unrestricted: [] });
  assert.deepEqual(deleteImpact(undefined, "a"), { unpinned: [], unrestricted: [] });
});

test("delete note names both lists, and is empty when nothing is pinned", () => {
  assert.equal(deleteNote(deleteImpact(config, "a"), "OpenAI"),
    "Deleting this connection unpins: openai/only, openai/shared. After that, openai/only will be served by any OpenAI connection, including API-key billed ones.");
  assert.equal(deleteNote(deleteImpact(config, "b"), "OpenAI"),
    "Deleting this connection unpins: openai/other, openai/shared. After that, openai/other will be served by any OpenAI connection, including API-key billed ones.");
  assert.equal(deleteNote({ unpinned: ["m"], unrestricted: [] }, "X"), "Deleting this connection unpins: m.");
  assert.equal(deleteNote(deleteImpact(config, "zzz"), "OpenAI"), "");
});
