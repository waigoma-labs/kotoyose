// Whether an Enter keydown sends the message. Touch screens are also used with physical keyboards, so
// `pointer: coarse` alone never turns Enter-to-send off; only an on-screen keyboard that is actually open does.

import { t } from "../../core/i18n.js";

export const SEND_KEY = Object.freeze({ AUTO: "auto", ENTER: "enter", MOD_ENTER: "mod-enter" });

// The on-screen keyboard shrinks the visual viewport; a physical keyboard does not.
const KEYBOARD_SHRINK = 0.8;

export function shouldSubmitOnEnter(event, { sendKey = SEND_KEY.AUTO, softKeyboard = false } = {}) {
  if (event.key !== "Enter" || event.isComposing || event.keyCode === 229 || event.shiftKey || event.altKey) return false;
  if (sendKey === SEND_KEY.MOD_ENTER) return Boolean(event.ctrlKey || event.metaKey);
  if (sendKey === SEND_KEY.ENTER) return true;
  return !softKeyboard;
}

export function softKeyboardVisible({ matchMedia, visualViewport, innerHeight } = {}) {
  if (typeof matchMedia !== "function" || !visualViewport || !innerHeight) return false;
  if (!matchMedia("(pointer: coarse)")?.matches) return false;
  // Pinch zoom shrinks the visual viewport's height too; its scale undoes that.
  return visualViewport.height * (visualViewport.scale || 1) < innerHeight * KEYBOARD_SHRINK;
}

/** The textarea's tooltip for a send-key setting. */
export function sendKeyHint(sendKey) {
  return sendKey === SEND_KEY.MOD_ENTER ? t("Ctrl+Enter to send") : t("Enter to send, Shift+Enter for a new line");
}
