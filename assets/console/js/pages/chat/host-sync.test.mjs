// What a finished turn may have changed on the Host (the agent's tools): the title and the working folder.

import assert from "node:assert/strict";
import { test } from "node:test";
import { adoptedFolder, createHostSync } from "./host-sync.js";

function fakeChat(over = {}) {
  const calls = { title: 0, folders: [] };
  const chat = {
    conversationKey: "k",
    sessionTitle: "Old",
    sessionCustomTitle: null,
    isAlive: () => true,
    syncTitle: () => { calls.title += 1; },
    loadSessions: async () => {},
    adoptSavedFolder: async (key, cwd) => { calls.folders.push([key, cwd]); },
    ...over,
  };
  return { chat, calls };
}

const detail = { title: "New name", custom_title: "New name", settings: { cwd: "/work/tree" } };

test("takes the manual title and the saved folder from the detail", async () => {
  const { chat, calls } = fakeChat();
  await createHostSync(chat, { fetchDetail: async () => detail })();
  assert.equal(chat.sessionCustomTitle, "New name");
  assert.equal(chat.sessionTitle, "New name");
  assert.equal(calls.title, 1);
  assert.deepEqual(calls.folders, [["k", "/work/tree"]]);
});

test("a rename made while reading wins, and another conversation is left alone", async () => {
  const renamed = fakeChat();
  await createHostSync(renamed.chat, {
    fetchDetail: async () => { renamed.chat.sessionCustomTitle = "Mine"; return detail; },
  })();
  assert.equal(renamed.chat.sessionCustomTitle, "Mine");

  const moved = fakeChat();
  await createHostSync(moved.chat, {
    fetchDetail: async () => { moved.chat.conversationKey = "other"; return detail; },
  })();
  assert.equal(moved.chat.sessionTitle, "Old");
  assert.deepEqual(moved.calls.folders, []);
});

test("a failed read changes nothing", async () => {
  const { chat, calls } = fakeChat();
  await createHostSync(chat, { fetchDetail: async () => { throw new Error("offline"); } })();
  assert.equal(chat.sessionTitle, "Old");
  assert.deepEqual(calls.folders, []);
});

test("the saved folder replaces the one on screen unless the user chose another meanwhile", () => {
  const selection = { folder: "/work", noFolder: false };
  assert.deepEqual(adoptedFolder(selection, "/work", "/work/tree"), { folder: "/work/tree", noFolder: false });
  // The place's own folder (nothing chosen, nothing saved before) and "No folder" follow the move too.
  assert.equal(adoptedFolder({ folder: null }, null, "/work/tree").folder, "/work/tree");
  assert.equal(adoptedFolder({ folder: "/work", noFolder: true }, "/work", "/work/tree").noFolder, false);
  assert.equal(adoptedFolder({ folder: "/mine" }, "/work", "/work/tree"), null, "the user's choice stays");
  assert.equal(adoptedFolder(selection, "/work", "/work"), null, "nothing moved");
  assert.equal(adoptedFolder(selection, "/work", null), null);
});
