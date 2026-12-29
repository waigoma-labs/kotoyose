import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../tests/support/fake-dom.mjs";
import { createViewSwitch } from "./view-switch.js";

const views = [{ id: "console", icon: "console", label: "Console" }, { id: "chat", icon: "chat", label: "Chat" }];

test("two radios, the current view checked and the only tab stop", () => {
  installFakeDom();
  let view = "console";
  const made = createViewSwitch({ views, current: () => view, choose: (next) => { view = next; } });
  assert.equal(made.node.getAttribute("role"), "radiogroup");
  const [consoleRadio, chatRadio] = made.node.children;
  assert.deepEqual([consoleRadio, chatRadio].map((b) => b.getAttribute("aria-label")), ["Console", "Chat"]);
  assert.deepEqual([consoleRadio, chatRadio].map((b) => b.getAttribute("aria-checked")), ["true", "false"]);
  assert.deepEqual([consoleRadio, chatRadio].map((b) => b.getAttribute("tabindex")), ["0", "-1"]);
  view = "chat";
  made.sync();
  assert.deepEqual([consoleRadio, chatRadio].map((b) => b.getAttribute("aria-checked")), ["false", "true"]);
});

test("clicking the other radio chooses it; the current one does nothing; arrows flip", async () => {
  installFakeDom();
  const chosen = [];
  let view = "console";
  const made = createViewSwitch({ views, current: () => view, choose: (next) => { chosen.push(next); view = next; } });
  const [consoleRadio, chatRadio] = made.node.children;
  await consoleRadio.fire("click");
  assert.deepEqual(chosen, []);
  await chatRadio.fire("click");
  assert.deepEqual(chosen, ["chat"]);
  await chatRadio.fire("keydown", { key: "ArrowLeft", preventDefault() {} });
  assert.deepEqual(chosen, ["chat", "console"]);
});
