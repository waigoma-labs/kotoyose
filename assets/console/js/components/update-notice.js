// The desktop app's notice that a newer version of itself is installed: "Update ready" with a Restart button. The app
// says so with an event (see desktop-app/src/page.rs); when it also asks (`check`) whether it may restart on its own,
// the page answers only if closing would lose nothing.

import { UPDATE_EVENT, hasDesktopIpc, restartDesktop, sendUpdateIdle, updateDetail } from "../core/desktop-bridge.js";
import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { hasUnsavedWork } from "../core/unsaved.js";
import { confirmDialog } from "./confirm.js";

let notice = null;

async function restart() {
  if (hasUnsavedWork() && !(await confirmDialog({
    title: t("Restart Kotoyose?"),
    message: t("Text, attachments and edits in this window that are not sent or saved will be lost. Turns already running keep going."),
    confirmLabel: t("Restart"),
    cancelLabel: t("Not now"),
  }))) return;
  restartDesktop();
}

function buildNotice() {
  const text = el("span", { class: "update-notice-text", role: "status" });
  const button = el("button", { type: "button", class: "btn btn-sm update-notice-restart", onclick: restart }, t("Restart"));
  const node = el("div", { class: "update-notice", hidden: true }, text, button);
  globalThis.window.addEventListener(UPDATE_EVENT, (event) => {
    const detail = updateDetail(event.detail);
    if (!detail) return;
    node.hidden = !detail.ready;
    const words = !detail.ready ? "" : detail.failed ? t("Restart failed") : t("Update ready");
    // The app says it again every few seconds: rewriting the same words would be read out each time.
    if (text.textContent !== words) text.textContent = words;
    if (detail.ready && detail.check !== null && !hasUnsavedWork()) sendUpdateIdle(detail.check);
  });
  return node;
}

/** Starts listening to the app. Does nothing in a browser. */
export function startDesktopUpdates() {
  if (notice || !hasDesktopIpc()) return;
  notice = buildNotice();
}

/** The one notice, for the sidebar to place (null outside the desktop app). It stays hidden until the app speaks. */
export const updateNotice = () => notice;
