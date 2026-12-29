import assert from "node:assert/strict";
import { test } from "node:test";
import { forgetMenu, provideMenu, showMenu } from "./left-menus.js";

test("a menu asked for before its page opens with it, and only for that visit", () => {
  const opened = [];
  const visit = () => provideMenu("chat", (options) => opened.push(options));
  showMenu("chat");
  let leave = visit();
  assert.deepEqual(opened, [{ slide: false }]);
  leave();
  leave = visit();
  assert.equal(opened.length, 1, "asked for once");
  leave();

  showMenu("chat");
  forgetMenu();
  visit()();
  assert.equal(opened.length, 1, "the page did not come: nothing opens by itself later");
});
