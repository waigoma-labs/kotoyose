// The Console's end of the desktop app's switch: asks the app to show this computer's Child.

import { CHILD_FAILED_EVENT, canOpenChild, openChild } from "../core/desktop-bridge.js";
import { t } from "../core/i18n.js";
import { brandMark } from "./brand-mark.js";
import { desktopSwitch } from "./desktop-switch.js";

/**
 * The switch, or null outside the desktop app (or when no Child is installed with it). The app starts the Child when
 * it is not running, so the mark stays busy until the window moves on or the app says why it could not.
 */
export function childSwitch() {
  if (!canOpenChild()) return null;
  let waiting = false;
  const node = desktopSwitch({
    mark: brandMark(),
    name: "Kotoyose",
    label: t("Switch app"),
    apps: [
      { name: "Kotoyose Desktop", current: true },
      {
        name: "Kotoyose Child",
        onSelect: () => {
          node.setFailed(null);
          waiting = openChild();
          node.setBusy(waiting);
        },
      },
    ],
  });
  const failed = (event) => {
    // A page that was redrawn leaves its old switch behind.
    if (!node.isConnected) {
      globalThis.window.removeEventListener(CHILD_FAILED_EVENT, failed);
      return;
    }
    if (!waiting) return;
    waiting = false;
    node.setBusy(false);
    node.setFailed(String(event.detail?.reason || t("Could not open Kotoyose Child")));
  };
  globalThis.window.addEventListener?.(CHILD_FAILED_EVENT, failed);
  return node;
}
