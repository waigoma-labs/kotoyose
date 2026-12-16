import { el } from "../../core/dom.js";
import { moveChoices } from "./projects-model.js";

const MARGIN = 8;

let current = null;

/** Closes the open conversation context menu, if any. */
export function closeSessionContextMenu(restoreFocus = false) {
  current?.close(restoreFocus);
}

/**
 * Opens the "Move to project" menu for a conversation row at the pointer (or under the row for the keyboard).
 * `onChoose(project)` runs after the menu has closed; `onNewProject` adds a trailing "New project…" entry.
 */
export function openSessionContextMenu(event, row, { projects, project, onChoose, onNewProject }) {
  closeSessionContextMenu();
  const items = moveChoices(projects, project).map((choice) => el("button", {
    type: "button", role: "menuitemradio", tabindex: "-1", class: "chat-selection-option",
    "aria-checked": String(choice.current),
    onclick: () => {
      close(true);
      if (!choice.current) onChoose(choice.project);
    },
  }, choice.label));
  if (onNewProject) {
    items.push(el("button", {
      type: "button", role: "menuitem", tabindex: "-1", class: "chat-selection-option",
      onclick: () => { close(true); onNewProject(); },
    }, "New project…"));
  }
  const menu = el("div", { class: "chat-session-menu", role: "menu", "aria-label": "Move to project" },
    el("div", { class: "chat-selection-group", "aria-hidden": "true" }, "Move to project"), items);
  document.body.append(menu);

  // Keyboard invocations carry no useful pointer position; anchor those at the row.
  const box = row.getBoundingClientRect();
  const pointer = event.clientX > 0 || event.clientY > 0;
  const x = pointer ? event.clientX : box.left + 24;
  const y = pointer ? event.clientY : box.bottom;
  const rect = menu.getBoundingClientRect();
  const vw = document.documentElement.clientWidth;
  const vh = document.documentElement.clientHeight;
  menu.style.left = `${Math.max(MARGIN, Math.min(x, vw - rect.width - MARGIN))}px`;
  menu.style.top = `${Math.max(MARGIN, Math.min(y, vh - rect.height - MARGIN))}px`;

  const buttons = () => Array.from(menu.querySelectorAll("button"));
  function onKey(event2) {
    if (event2.key === "Escape") {
      event2.preventDefault();
      event2.stopPropagation();
      close(true);
    } else if (event2.key === "Tab") {
      close(true);
    } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event2.key)) {
      event2.preventDefault();
      const list = buttons();
      const index = list.indexOf(document.activeElement);
      const next = event2.key === "Home" ? 0 : event2.key === "End" ? list.length - 1
        : (index + (event2.key === "ArrowDown" ? 1 : -1) + list.length) % list.length;
      list[next].focus();
    }
  }
  const outside = (event2) => { if (!menu.contains(event2.target)) close(); };
  const dismiss = () => close();
  function close(restoreFocus = false) {
    if (current?.menu !== menu) return;
    current = null;
    document.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("scroll", dismiss, true);
    window.removeEventListener("resize", dismiss);
    window.removeEventListener("blur", dismiss);
    menu.remove();
    if (restoreFocus && row.isConnected) row.focus();
  }
  menu.addEventListener("keydown", onKey);
  document.addEventListener("pointerdown", outside, true);
  window.addEventListener("scroll", dismiss, true);
  window.addEventListener("resize", dismiss);
  window.addEventListener("blur", dismiss);
  current = { menu, close };
  (buttons().find((b) => b.getAttribute("aria-checked") === "true") ?? buttons()[0]).focus();
}
