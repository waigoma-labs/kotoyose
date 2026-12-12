// Shared layout of the chat dialogs (Chat settings, New project): a setting is a row with its label and help on the
// left and its control on the right; sections group rows under a small heading. chat.css owns the look.
import { el } from "../../core/dom.js";

let rowIds = 0;

/**
 * One setting. `control` is the input, select or checklist; the label points at it when it is a single field.
 * @param {{ label: string, help?: string|null, control: Node, field?: HTMLElement|null }} row `field` is the element
 *   the label names (an input or select); omit it for a group of controls
 */
export function settingRow({ label, help = null, control, field = null }) {
  const id = `chat-setting-${++rowIds}`;
  if (field) field.setAttribute("id", id);
  const text = el("div", { class: "chat-setting-text" },
    field ? el("label", { for: id, class: "chat-setting-label" }, label) : el("span", { class: "chat-setting-label" }, label),
    help ? el("p", { class: "hint chat-setting-help" }, help) : null);
  return el("div", { class: "chat-setting-row" }, text, el("div", { class: "chat-setting-control" }, control));
}

/** A titled group of rows. `name` labels the region for assistive tech and for opening the dialog at it. */
export function settingSection(name, rows, { help = null } = {}) {
  return el("section", { class: "chat-setting-section", "aria-label": name, "data-section": name.toLowerCase().replace(/\s+/g, "-") },
    el("h3", {}, name),
    help ? el("p", { class: "hint chat-setting-section-help" }, help) : null,
    rows);
}

/** The scrolling middle of a dialog: the title above it and the action bar below it stay in view. */
export function dialogBody(...children) {
  return el("div", { class: "chat-dialog-body" }, children);
}

/** Save (the dialog's mint primary) and a quiet Cancel, bottom right. */
export function dialogActions({ save, cancel }) {
  return el("div", { class: "chat-dialog-actions" }, cancel, save);
}
