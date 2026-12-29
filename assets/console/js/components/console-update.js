// The Host now serves another Console than the one this window runs (it was updated and restarted while the window stayed
// open). The window loads the new one by itself while it is out of view and has nothing to lose; until then a notice
// offers it. The attention poll says which Console the Host serves (`seen`).

import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { hasUnsavedWork } from "../core/unsaved.js";
import { forgetProgram } from "../core/service-worker.js";
import { confirmDialog } from "./confirm.js";

const TRIED_KEY = "kotoyose.consoleReload";

function defaultStorage() {
  try {
    return globalThis.sessionStorage ?? null;
  } catch {
    return null;
  }
}

/** The Console this page was loaded as: the Host puts it in the address of every asset. */
const loadedVersion = (url) => /\/admin\/ui\/console\/([^/]+)\//.exec(url)?.[1] ?? null;

export function createConsoleUpdate({
  isHidden, onVisibilityChange, reload = () => forgetProgram().then(() => globalThis.location.reload()), unsaved = hasUnsavedWork, confirm = confirmDialog,
  running = loadedVersion(import.meta.url), storage = defaultStorage(),
}) {
  let served = null;
  let stale = false;
  let reloading = false;

  const text = el("span", { class: "update-notice-text", role: "status" });
  const node = el("div", { class: "update-notice", hidden: true }, text,
    el("button", { type: "button", class: "btn btn-sm update-notice-restart", onclick: ask }, t("Reload")));

  function go() {
    if (reloading) return;
    reloading = true;
    reload();
  }

  async function ask() {
    if (unsaved() && !(await confirm({
      title: t("Reload the Console?"),
      message: t("Text, attachments and edits in this window that are not sent or saved will be lost. Turns already running keep going."),
      confirmLabel: t("Reload"),
      cancelLabel: t("Not now"),
    }))) return;
    go();
  }

  function settle() {
    if (!stale || !isHidden() || unsaved()) return;
    // Once per Console: if the old page comes back all the same (a cache in between), it must not go round for ever.
    try {
      if (!storage || storage.getItem(TRIED_KEY) === served) return;
      storage.setItem(TRIED_KEY, served);
    } catch {
      return;
    }
    go();
  }
  onVisibilityChange(settle);

  return {
    node,
    /** `version` is the Console the Host serves now; without `running`, the first one seen is taken as it. */
    seen(version) {
      if (!version) return;
      running ??= version;
      served = version;
      stale = version !== running;
      node.hidden = !stale;
      const words = stale ? t("Console updated") : "";
      if (text.textContent !== words) text.textContent = words;
      settle();
    },
  };
}

let shared = null;

/** Starts watching; the page's one instance. */
export function startConsoleUpdate(options) {
  shared ??= createConsoleUpdate(options);
  return shared;
}

/** The one notice, for the sidebar to place (null before the start). */
export const consoleUpdateNotice = () => shared?.node ?? null;
