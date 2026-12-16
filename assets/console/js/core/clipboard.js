// Clipboard write that also works on a Console opened over plain http (a LAN address), where `navigator.clipboard`
// does not exist.

import { el } from "./dom.js";

/** Copies `text`; resolves true when it reached the clipboard. */
export async function writeClipboard(text) {
  if (globalThis.navigator?.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to the legacy path (permission denied, unfocused document, …).
    }
  }
  const scratch = el("textarea", { readonly: true, "aria-hidden": "true", style: "position:fixed;top:0;left:0;opacity:0" });
  scratch.value = text;
  const focused = document.activeElement;
  document.body.append(scratch);
  scratch.focus();
  scratch.select();
  try {
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    scratch.remove();
    focused?.focus?.();
  }
}
