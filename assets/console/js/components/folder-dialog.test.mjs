import assert from "node:assert/strict";
import { test } from "node:test";
import { flush, installFakeDom } from "../../../../tests/support/fake-dom.mjs";
import { openFolderDialog } from "./folder-dialog.js";

const loader = async (path) => path === "/work/site"
  ? { current: path, parent: "/work", entries: [] }
  : { current: "/work", parent: "/", entries: [{ name: "site", path: "/work/site", is_dir: true }] };
const button = (dialog, label) => dialog.all("button").find((node) => node.textContent === label);

test("opens at the loader's first listing and resolves the chosen folder", async () => {
  const { body } = installFakeDom();
  const paths = [];
  const choice = openFolderDialog({
    where: "on win (child)",
    loader: (path) => { paths.push(path); return loader(path); },
  });
  await flush();
  const dialog = body.querySelector("dialog");
  assert.equal(dialog.className, "folder-dialog");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.match(dialog.textContent, /Choose a folder.*on win \(child\)/);
  assert.deepEqual(paths, [""]);
  await button(dialog, "site").fire("click");
  await button(dialog, "Choose this folder").fire("click");
  assert.equal(await choice, "/work/site");
  assert.equal(dialog.isConnected, false);
});

test("Cancel, Escape and close resolve null and call no choose", async () => {
  const { body, document } = installFakeDom();
  const opener = document.createElement("button");
  body.append(opener);
  opener.focus();
  let bubbled = false;
  body.addEventListener("keydown", () => { bubbled = true; });
  const cancel = (dialog) => button(dialog, "Cancel").fire("click");
  const escape = (dialog) => dialog.querySelector("input").fire("keydown", {
    key: "Escape", bubbles: true, preventDefault() {}, stopPropagation() { this.stopped = true; },
  });
  const close = (dialog) => button(dialog, "✕").fire("click");
  for (const dismiss of [cancel, escape, close]) {
    const choice = openFolderDialog({ loader, onChoose: () => assert.fail("unexpected choice") });
    await flush();
    const dialog = body.querySelector("dialog");
    await dismiss(dialog);
    assert.equal(await choice, null);
    assert.equal(dialog.isConnected, false);
    assert.equal(document.activeElement, opener);
  }
  assert.equal(bubbled, false);
});

test("a folder row is a list row, not a tagged button", async () => {
  const { body } = installFakeDom();
  const choice = openFolderDialog({ loader });
  await flush();
  const dialog = body.querySelector("dialog");
  const row = button(dialog, "site");
  assert.equal(row.className, "folder-row");
  assert.equal(row.getAttribute("title"), "/work/site");
  assert.doesNotMatch(dialog.textContent, /Directory/);
  await button(dialog, "Cancel").fire("click");
  assert.equal(await choice, null);
});

test("a new folder is made in the one shown and opened", async () => {
  const { body } = installFakeDom();
  const made = [];
  const choice = openFolderDialog({
    loader,
    createFolder: async (path) => {
      made.push(path);
      if (made.length === 1) throw new Error("Name not allowed");
      return { path };
    },
    canCreate: (path) => path === "/work",
  });
  await flush();
  const dialog = body.querySelector("dialog");
  const byLabel = (label) => [...dialog.querySelectorAll("button"), ...dialog.querySelectorAll("input")].find((node) => node.getAttribute("aria-label") === label);
  assert.equal(byLabel("New folder name"), undefined);
  await byLabel("New folder").fire("click");
  const field = byLabel("New folder name");
  field.value = "..";
  await button(dialog, "Create").fire("click");
  await flush();
  assert.match(dialog.textContent, /Name not allowed/);
  field.value = " site ";
  await field.fire("keydown", { key: "Enter", preventDefault() {}, stopPropagation() {} });
  await flush();
  assert.deepEqual(made, ["/work/..", "/work/site"]);
  assert.equal(byLabel("New folder"), undefined, "a listing that cannot hold one has no button");
  await button(dialog, "Choose this folder").fire("click");
  assert.equal(await choice, "/work/site");
});

test("choosing is disabled on the roots listing until a folder is open", async () => {
  const { body } = installFakeDom();
  const paths = [];
  const chosen = [];
  const choice = openFolderDialog({
    loader: async (path) => {
      paths.push(path);
      return path ? loader(path) : {
        current: null, parent: null, entries: [{ name: "work", path: "/work", is_dir: true }],
      };
    },
    onChoose: (path) => { chosen.push(path); },
  });
  await flush();
  const dialog = body.querySelector("dialog");
  const choose = button(dialog, "Choose this folder");
  assert.equal(choose.disabled, true);
  await choose.fire("click");
  await dialog.querySelector("input").fire("keydown", {
    key: "Enter", bubbles: true, preventDefault() {}, stopPropagation() { this.stopped = true; },
  });
  assert.deepEqual(paths, [""]);
  assert.deepEqual(chosen, []);
  assert.equal(dialog.isConnected, true);
  await button(dialog, "work").fire("click");
  assert.equal(choose.disabled, false);
  await choose.fire("click");
  assert.equal(await choice, "/work");
  assert.deepEqual(chosen, ["/work"]);
});

test("the dialog focuses the path field only without touch input", async () => {
  const { body, document } = installFakeDom();
  const original = globalThis.matchMedia;
  try {
    for (const touch of [true, false]) {
      globalThis.matchMedia = (query) => ({ matches: touch && query === "(pointer: coarse)" });
      const pending = openFolderDialog({ loader, title: "Choose" });
      await flush();
      const dialog = body.querySelector("dialog");
      assert.equal(document.activeElement === dialog.querySelector("input"), !touch);
      await button(dialog, "Cancel").fire("click");
      assert.equal(await pending, null);
    }
  } finally {
    globalThis.matchMedia = original;
  }
});
