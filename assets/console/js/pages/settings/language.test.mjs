// The language of Settings > General, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { languageRow } = await import("./language.js");

test("choosing a language keeps it on the device and loads the page again; the browser's needs no choice", async () => {
  const kept = new Map();
  let blocked = false;
  globalThis.localStorage = {
    getItem: (key) => kept.get(key) ?? null,
    setItem: (key, value) => { if (blocked) throw new Error("The storage is full."); kept.set(key, value); },
    removeItem: (key) => kept.delete(key),
  };
  try {
    let loads = 0;
    const row = languageRow({ reload: () => { loads += 1; } });
    const choice = row.all("select")[0];
    assert.deepEqual(choice.all("option").map((item) => item.textContent), ["Same as the browser", "English", "日本語"]);
    assert.equal(choice.value, "");
    const choose = (value) => { choice.value = value; return choice.dispatchEvent({ type: "change" }); };
    await choose("ja");
    assert.deepEqual([kept.get("kotoyose.language"), loads], ["ja", 1]);
    assert.equal(languageRow().all("select")[0].value, "ja");
    await choose("");
    assert.deepEqual([kept.size, loads], [0, 2]);
    blocked = true;
    await choose("en");
    assert.equal(loads, 2);
    assert.match(row.textContent, /The storage is full/);
  } finally {
    delete globalThis.localStorage;
  }
});
