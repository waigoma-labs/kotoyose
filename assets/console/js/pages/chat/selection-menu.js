// 選択ポップオーバーの部品: 検索欄・行・見出し。モデル・フォルダ・ツールセット・承認のピッカーで共有する。
// 行は `data-menu-item` を持ち、ポップオーバーの ↑/↓ はこの印の付いたものだけを順に移る。
import { el, svgEl } from "../../core/dom.js";

function searchIcon() {
  return svgEl("svg", {
    class: "chat-menu-search-icon", width: 14, height: 14, viewBox: "0 0 16 16", "aria-hidden": "true",
    fill: "none", stroke: "currentColor", "stroke-width": 1.6, "stroke-linecap": "round",
  }, svgEl("circle", { cx: 7, cy: 7, r: 4.5 }), svgEl("path", { d: "M10.5 10.5L14 14" }));
}

/**
 * A search box with a leading icon. Enter never reaches the composer form; it calls `onEnter` with the trimmed text.
 * @returns {{ node: HTMLElement, input: HTMLInputElement }}
 */
export function searchField(label, onEnter = () => {}) {
  const input = el("input", {
    type: "search", class: "chat-menu-search-input", placeholder: label, "aria-label": label,
    autocomplete: "off", spellcheck: "false",
  });
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    onEnter(input.value.trim());
  });
  return { node: el("div", { class: "chat-menu-search" }, searchIcon(), input), input };
}

/**
 * One row: a choice (a radio, or a plain action with `action: true`) with an optional muted detail.
 * The check mark of the current choice and the `icon` ("folder", "machine") come from CSS, so the row's
 * text stays its label and detail.
 * @returns {{ node: HTMLElement, option: HTMLButtonElement }}
 */
export function menuRow({ label, detail, title, icon, checked = false, disabled = false, action = false, onSelect }) {
  const option = el("button", {
    type: "button", class: "chat-selection-option", "data-menu-item": "", "data-icon": icon, title, disabled, onclick: onSelect,
    role: action ? null : "radio", "aria-checked": action ? null : String(checked),
  }, el("span", { class: "chat-menu-label" }, label), detail && el("span", { class: "chat-menu-detail" }, detail));
  return { node: el("div", { class: "chat-menu-row" }, option), option };
}

let headingIds = 0;

/**
 * A muted heading over rows indented one step; nothing when no row is left. With `radio`, the rows form a
 * radiogroup named by the heading.
 */
export function menuGroup(title, rows, { sub = false, radio = false } = {}) {
  const items = rows.filter(Boolean);
  if (!items.length) return null;
  const id = radio ? `chat-menu-heading-${++headingIds}` : null;
  return el("div", { class: "chat-menu-group" },
    el("div", { class: sub ? "chat-selection-group chat-selection-subgroup" : "chat-selection-group", id }, title),
    el("div", { class: "chat-menu-items", role: radio ? "radiogroup" : null, "aria-labelledby": id }, items));
}

/** The last lines of a popup: a way to add what is missing from the list (`href` leaves the chat, `onSelect` stays). */
export function menuFooter({ label, href, onSelect }) {
  return href ? el("a", { class: "chat-menu-footer", href, "data-menu-item": "", onclick: onSelect }, label)
    : el("button", { type: "button", class: "chat-menu-footer", "data-menu-item": "", onclick: onSelect }, label);
}

export const emptyLine = (text) => el("p", { class: "chat-menu-empty" }, text);

/** Whether `node` or an ancestor below `pane` is hidden. */
function hiddenIn(node, pane) {
  for (let at = node; at && at !== pane; at = at.parentElement) if (at.hidden) return true;
  return false;
}

/** The rows, toggles and links of a popup that ↑/↓ can reach, in order. */
export const menuItems = (pane) => [...pane.querySelectorAll("button"), ...pane.querySelectorAll("a")]
  .filter((node) => node.getAttribute("data-menu-item") != null && !node.disabled && !hiddenIn(node, pane));

/** Moves the focus to the next or previous item of `pane` on ↓ / ↑, wrapping around; other keys are left alone. */
export function moveByArrow(event, pane) {
  if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
  const items = menuItems(pane);
  if (!items.length) return;
  event.preventDefault();
  const current = items.indexOf(document.activeElement);
  const forward = event.key === "ArrowDown";
  const index = current < 0 ? (forward ? 0 : items.length - 1) : current + (forward ? 1 : -1);
  items[(index + items.length) % items.length].focus();
}
