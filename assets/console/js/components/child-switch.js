// The Console's end of the desktop app's switch: asks the app to show this computer's Child.

import { CHILD_FAILED_EVENT, canOpenChild, openChild } from "../core/desktop-bridge.js";
import { brandMark } from "./brand-mark.js";
import { desktopSwitch } from "./desktop-switch.js";

/**
 * The switch, or null outside the desktop app (or when no Child is installed with it). The app starts the Child when
 * it is not running, so the icon stays busy until the window moves on or the app says why it could not.
 * @param {string} [maskId] set when a second mark is on the same page
 */
export function childSwitch(maskId) {
  if (!canOpenChild()) return null;
  const button = desktopSwitch({
    mark: brandMark(maskId), label: "Switch to Kotoyose Child",
    onSwitch: () => {
      button.setFailed(null);
      button.setBusy(openChild());
    },
  });
  const failed = (event) => {
    // A page that was redrawn leaves its old button behind.
    if (!button.isConnected) {
      globalThis.window.removeEventListener(CHILD_FAILED_EVENT, failed);
      return;
    }
    if (button.getAttribute("aria-busy") !== "true") return;
    button.setBusy(false);
    button.setFailed(String(event.detail?.reason || "Could not open Kotoyose Child"));
  };
  globalThis.window.addEventListener?.(CHILD_FAILED_EVENT, failed);
  return button;
}
