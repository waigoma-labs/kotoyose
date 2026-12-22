import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import { lastChatHash, rememberChat, startupChatHash } from "./last-chat.js";

const memory = () => {
  const values = new Map();
  return { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
};
const install = (name, value) => Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });

beforeEach(() => {
  install("sessionStorage", memory());
  install("localStorage", memory());
});

test("a way back to Chat goes to the conversation that was open, and to a new chat when none was", () => {
  assert.equal(lastChatHash(), "#/chat");
  rememberChat("#/chat/chat%3Aone/claude/abc");
  assert.equal(lastChatHash(), "#/chat/chat%3Aone/claude/abc");
  rememberChat("#/chat");
  assert.equal(lastChatHash(), "#/chat");
});

test("other pages are not remembered, and a one-time fork is not repeated", () => {
  rememberChat("#/chat/one?fork=1");
  rememberChat("#/models");
  rememberChat("#/chatty");
  rememberChat(undefined);
  assert.equal(lastChatHash(), "#/chat/one");
});

test("another tab's conversation is used only when a window starts", () => {
  rememberChat("#/chat/one");
  install("sessionStorage", memory());
  assert.equal(lastChatHash(), "#/chat");
  assert.equal(startupChatHash(), "#/chat/one");
});

test("storage that throws or holds something else falls back to a new chat", () => {
  const broken = () => { throw new Error("denied"); };
  install("sessionStorage", { getItem: broken, setItem: broken });
  install("localStorage", { getItem: () => "javascript:alert(1)", setItem: broken });
  rememberChat("#/chat/one");
  assert.equal(lastChatHash(), "#/chat");
  assert.equal(startupChatHash(), "#/chat");
});
