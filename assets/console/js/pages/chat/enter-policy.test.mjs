import assert from "node:assert/strict";
import { test } from "node:test";
import { SEND_KEY, sendKeyHint, shouldSubmitOnEnter, softKeyboardVisible } from "./enter-policy.js";

const enter = (extra = {}) => ({ key: "Enter", ...extra });
const submits = (event, sendKey, softKeyboard = false) => shouldSubmitOnEnter(event, { sendKey, softKeyboard });

test("auto: Enter sends on a touch device with a physical keyboard, not while the soft keyboard is open", () => {
  assert.equal(submits(enter(), SEND_KEY.AUTO, false), true);
  assert.equal(submits(enter(), SEND_KEY.AUTO, true), false);
});

test("enter: sends whatever the soft keyboard does", () => {
  assert.equal(submits(enter(), SEND_KEY.ENTER, true), true);
  assert.equal(submits(enter(), SEND_KEY.ENTER, false), true);
});

test("mod-enter: only Ctrl+Enter or Cmd+Enter sends", () => {
  assert.equal(submits(enter(), SEND_KEY.MOD_ENTER), false);
  assert.equal(submits(enter({ ctrlKey: true }), SEND_KEY.MOD_ENTER), true);
  assert.equal(submits(enter({ metaKey: true }), SEND_KEY.MOD_ENTER), true);
});

test("Ctrl+Enter and Cmd+Enter also send under enter and auto (as before), unless the soft keyboard is open on auto", () => {
  assert.equal(submits(enter({ ctrlKey: true }), SEND_KEY.ENTER, true), true);
  assert.equal(submits(enter({ metaKey: true }), SEND_KEY.ENTER), true);
  assert.equal(submits(enter({ ctrlKey: true }), SEND_KEY.AUTO, false), true);
  assert.equal(submits(enter({ ctrlKey: true }), SEND_KEY.AUTO, true), false);
});

test("Alt+Enter never sends, for every setting", () => {
  for (const sendKey of Object.values(SEND_KEY)) {
    assert.equal(submits(enter({ altKey: true }), sendKey), false, sendKey);
    assert.equal(submits(enter({ altKey: true, ctrlKey: true }), sendKey), false, sendKey);
  }
});

test("Shift+Enter, composition, keyCode 229 and other keys never send, for every setting", () => {
  for (const sendKey of Object.values(SEND_KEY)) {
    assert.equal(submits(enter({ shiftKey: true, ctrlKey: true }), sendKey), false, sendKey);
    assert.equal(submits(enter({ isComposing: true, ctrlKey: true }), sendKey), false, sendKey);
    assert.equal(submits(enter({ keyCode: 229, ctrlKey: true }), sendKey), false, sendKey);
    assert.equal(submits({ key: "a", ctrlKey: true }, sendKey), false, sendKey);
  }
});

test("softKeyboardVisible needs a coarse pointer and a shrunk visual viewport", () => {
  const media = (coarse) => (query) => ({ matches: query === "(pointer: coarse)" && coarse });
  const env = (coarse, height) => ({ matchMedia: media(coarse), visualViewport: { height }, innerHeight: 800 });
  assert.equal(softKeyboardVisible(env(true, 800)), false, "coarse alone is a touch device with a keyboard attached");
  assert.equal(softKeyboardVisible(env(true, 500)), true);
  assert.equal(softKeyboardVisible(env(false, 500)), false);
  assert.equal(softKeyboardVisible({ ...env(true, 300), visualViewport: { height: 300, scale: 3 } }), false, "pinch zoom is not the keyboard");
  assert.equal(softKeyboardVisible({ ...env(true, 300), visualViewport: { height: 300, scale: 1 } }), true);
  assert.equal(softKeyboardVisible({ matchMedia: media(true), innerHeight: 800 }), false, "no visualViewport");
  assert.equal(softKeyboardVisible({}), false);
});

test("the textarea hint follows the send key", () => {
  assert.equal(sendKeyHint(SEND_KEY.AUTO), "Enter to send, Shift+Enter for a new line");
  assert.equal(sendKeyHint(SEND_KEY.ENTER), "Enter to send, Shift+Enter for a new line");
  assert.equal(sendKeyHint(SEND_KEY.MOD_ENTER), "Ctrl+Enter to send");
});
