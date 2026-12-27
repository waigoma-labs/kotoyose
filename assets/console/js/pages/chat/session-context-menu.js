import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const MARGIN = 8;

let current = null;

/** Closes the open conversation context menu, if any. */
export function closeSessionContextMenu(restoreFocus = false) {
  current?.close(restoreFocus);
}

/** Keeps a fixed panel of its measured size inside the viewport. */
function place(panel, x, y) {
  const rect = panel.getBoundingClientRect();
  const vw = document.documentElement.clientWidth;
  const vh = document.documentElement.clientHeight;
  panel.style.left = `${Math.max(MARGIN, Math.min(x, vw - rect.width - MARGIN))}px`;
  panel.style.top = `${Math.max(MARGIN, Math.min(y, vh - rect.height - MARGIN))}px`;
}

/**
 * Opens the conversation menu of a row at the pointer (or under the row for the keyboard).
 * `groups` come from `sessionMenuGroups`; `onAction(entry)` runs after the menu has closed, never for a disabled entry.
 */
export function openSessionContextMenu(event, row, { groups, onAction }) {
  closeSessionContextMenu();
  let submenu = null;
  let submenuOwner = null;
  const parents = new Map();

  function choose(entry) {
    close(true);
    onAction(entry);
  }
  function entryButton(entry, inSubmenu) {
    const attrs = {
      type: "button", tabindex: "-1",
      class: `chat-selection-option${entry.danger ? " chat-session-menu-danger" : ""}`,
      role: inSubmenu && entry.id === "move" ? "menuitemradio" : "menuitem",
    };
    if (inSubmenu && entry.id === "move") attrs["aria-checked"] = String(Boolean(entry.current));
    const button = el("button", attrs, entry.label);
    if (entry.disabled) {
      button.setAttribute("aria-disabled", "true");
      if (entry.reason) button.setAttribute("title", entry.reason);
    }
    if (entry.submenu) {
      button.setAttribute("aria-haspopup", "menu");
      button.setAttribute("aria-expanded", "false");
      button.classList.add("chat-session-menu-parent");
      parents.set(button, entry);
      // A click from the keyboard (detail 0) goes into the list; a pointer click toggles it.
      button.addEventListener("click", (event2) => {
        if (event2?.detail === 0) enterSubmenu(button);
        else if (submenuOwner === button) closeSubmenu();
        else openSubmenu(button, entry, false);
      });
      button.addEventListener("mouseenter", () => { if (submenuOwner !== button) openSubmenu(button, entry, false); });
    } else {
      button.addEventListener("click", () => {
        if (entry.disabled) return;
        // Choosing the project the chat already has is a no-op.
        if (inSubmenu && entry.current) close(true);
        else choose(entry);
      });
      if (!inSubmenu) button.addEventListener("mouseenter", closeSubmenu);
    }
    return button;
  }

  const menu = el("div", { class: "chat-session-menu", role: "menu", "aria-label": t("Conversation") },
    groups.flatMap((group, index) => [
      index ? el("div", { class: "chat-session-menu-sep", role: "separator" }) : null,
      ...group.map((entry) => entryButton(entry, false)),
    ]).filter(Boolean));
  document.body.append(menu);

  // Keyboard invocations carry no useful pointer position; anchor those at the row.
  const box = row.getBoundingClientRect();
  const pointer = event.clientX > 0 || event.clientY > 0;
  place(menu, pointer ? event.clientX : box.left + 24, pointer ? event.clientY : box.bottom);

  function openSubmenu(owner, entry, focus) {
    closeSubmenu();
    submenuOwner = owner;
    owner.setAttribute("aria-expanded", "true");
    submenu = el("div", { class: "chat-session-menu chat-session-submenu", role: "menu", "aria-label": entry.label },
      entry.submenu.map((item) => entryButton(item, true)));
    const panel = submenu;
    submenu.addEventListener("keydown", (event2) => onKey(event2, panel));
    document.body.append(submenu);
    const at = owner.getBoundingClientRect();
    const width = submenu.getBoundingClientRect().width;
    const vw = document.documentElement.clientWidth;
    // Open to the right of the item, or to its left when the viewport edge is in the way.
    const x = at.right + width + MARGIN > vw ? at.left - width : at.right;
    place(submenu, x, at.top - 4);
    if (focus) (submenu.querySelector("[aria-checked=\"true\"]") ?? submenu.querySelector("button"))?.focus();
  }
  /** Opens the list of a parent item (if it is not open) and moves focus into it. */
  function enterSubmenu(button) {
    if (submenuOwner !== button) openSubmenu(button, parents.get(button), false);
    (submenu.querySelector("[aria-checked=\"true\"]") ?? submenu.querySelector("button"))?.focus();
  }
  function closeSubmenu(restoreFocus = false) {
    if (!submenu) return;
    // Focus inside the list must not fall to the page when the list goes away.
    const hadFocus = submenu.contains(document.activeElement);
    submenu.remove();
    submenuOwner.setAttribute("aria-expanded", "false");
    if (restoreFocus || hadFocus) submenuOwner.focus();
    submenu = null;
    submenuOwner = null;
  }

  function onKey(event2, panel) {
    const list = Array.from(panel.querySelectorAll("button"));
    const inSubmenu = panel !== menu;
    const key = event2.key;
    if (key === "Escape") {
      event2.preventDefault();
      event2.stopPropagation();
      if (inSubmenu) closeSubmenu(true);
      else close(true);
    } else if (key === "Tab") {
      close(true);
    } else if (key === "ArrowLeft" && inSubmenu) {
      event2.preventDefault();
      closeSubmenu(true);
    } else if (!inSubmenu && parents.has(document.activeElement) && ["ArrowRight", "Enter", " "].includes(key)) {
      event2.preventDefault();
      enterSubmenu(document.activeElement);
    } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(key)) {
      event2.preventDefault();
      const index = list.indexOf(document.activeElement);
      const next = key === "Home" ? 0 : key === "End" ? list.length - 1
        : (index + (key === "ArrowDown" ? 1 : -1) + list.length) % list.length;
      list[next].focus();
    }
  }
  const outside = (event2) => { if (!menu.contains(event2.target) && !submenu?.contains(event2.target)) close(); };
  const dismiss = () => close();
  // The menu and its list scroll on their own; only a scroll elsewhere closes them.
  const dismissOnScroll = (event2) => {
    if (!menu.contains(event2.target) && !submenu?.contains(event2.target)) close();
  };
  function close(restoreFocus = false) {
    if (current?.menu !== menu) return;
    current = null;
    document.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("scroll", dismissOnScroll, true);
    window.removeEventListener("resize", dismiss);
    window.removeEventListener("blur", dismiss);
    closeSubmenu();
    menu.remove();
    if (restoreFocus && row.isConnected) row.focus();
  }
  menu.addEventListener("keydown", (event2) => onKey(event2, menu));
  document.addEventListener("pointerdown", outside, true);
  window.addEventListener("scroll", dismissOnScroll, true);
  window.addEventListener("resize", dismiss);
  window.addEventListener("blur", dismiss);
  current = { menu, close };
  menu.querySelector("button")?.focus();
}
