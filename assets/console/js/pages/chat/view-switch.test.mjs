import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { createViewSwitch } from "./view-switch.js";

test("two radios, the current view checked and the only tab stop", () => {
  installFakeDom();
  let focus = false;
  const made = createViewSwitch({ isFocus: () => focus, choose: (next) => { focus = next; } });
  assert.equal(made.node.getAttribute("role"), "radiogroup");
  const [consoleRadio, focusRadio] = made.node.children;
  assert.deepEqual([consoleRadio, focusRadio].map((b) => b.getAttribute("aria-label")), ["Console view", "Focus view"]);
  assert.deepEqual([consoleRadio, focusRadio].map((b) => b.getAttribute("aria-checked")), ["true", "false"]);
  assert.deepEqual([consoleRadio, focusRadio].map((b) => b.getAttribute("tabindex")), ["0", "-1"]);
  focus = true;
  made.sync();
  assert.deepEqual([consoleRadio, focusRadio].map((b) => b.getAttribute("aria-checked")), ["false", "true"]);
});

test("clicking the other radio chooses it; the current one does nothing; arrows flip", async () => {
  installFakeDom();
  const chosen = [];
  let focus = false;
  const made = createViewSwitch({ isFocus: () => focus, choose: (next) => { chosen.push(next); focus = next; } });
  const [consoleRadio, focusRadio] = made.node.children;
  await consoleRadio.fire("click");
  assert.deepEqual(chosen, []);
  await focusRadio.fire("click");
  assert.deepEqual(chosen, [true]);
  await focusRadio.fire("keydown", { key: "ArrowLeft", preventDefault() {} });
  assert.deepEqual(chosen, [true, false]);
});
