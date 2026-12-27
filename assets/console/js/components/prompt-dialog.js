// A modal single-line question (`.confirm-dialog` look, role dialog) for a value that has no control of its own on
// screen, such as the new title of a conversation that is not open. confirmDialog is the yes/no counterpart.

import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";

/**
 * Resolves the trimmed text on Save (an empty string clears the value), or null for Cancel, Esc or a click outside.
 * @param {object} options
 * @param {string} options.title
 * @param {string} options.label accessible name of the input
 * @param {string} [options.value] initial text, selected on open
 * @param {string} [options.confirmLabel]
 * @param {number} [options.maxLength]
 * @returns {Promise<string|null>}
 */
export function promptDialog({ title, label, value = "", confirmLabel = t("Save"), maxLength = 160 }) {
  const previous = document.activeElement || null;
  return new Promise((resolve) => {
    const input = el("input", { type: "text", class: "input", maxlength: maxLength, "aria-label": label, value });
    const save = el("button", { type: "submit", class: "btn btn-primary" }, confirmLabel);
    const cancel = el("button", { type: "button", class: "btn" }, t("Cancel"));
    const backdrop = el("div", { class: "confirm-dialog-backdrop", "aria-hidden": "true" });
    const form = el("form", {
      class: "confirm-dialog confirm-dialog--primary", role: "dialog", "aria-modal": "true",
      "aria-labelledby": "prompt-dialog-title",
    },
    el("h2", { class: "confirm-dialog-title", id: "prompt-dialog-title" }, title),
    input,
    el("div", { class: "confirm-dialog-actions" }, cancel, save));
    const root = el("div", { class: "confirm-dialog-root" }, backdrop, form);
    const finish = (result) => {
      root.remove();
      if (previous?.isConnected && typeof previous.focus === "function") previous.focus({ preventScroll: true });
      resolve(result);
    };
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      finish(input.value.trim());
    });
    cancel.addEventListener("click", () => finish(null));
    backdrop.addEventListener("click", () => finish(null));
    root.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        finish(null);
      } else if (event.key === "Tab") {
        // Keep focus on the three controls.
        const list = [input, cancel, save];
        const next = list.indexOf(document.activeElement) + (event.shiftKey ? -1 : 1);
        event.preventDefault();
        list[(next + list.length) % list.length].focus({ preventScroll: true });
      }
    });
    document.body.append(root);
    input.focus({ preventScroll: true });
    input.select?.();
  });
}
