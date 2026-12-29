// The tab strip in the side pane's head: one tab per open panel (icon, count and close button; the name is its tooltip and
// accessible name) and a "+" button with a menu of the panels. It draws what the pane tells it and reports what the owner did; it keeps no state.

import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { summaryLabel, tabForKey } from "./side-pane-model.js";

export const tabId = (panelId) => `chat-side-tab-${panelId}`;
export const tabpanelId = (panelId) => `chat-side-tabpanel-${panelId}`;

/** Rewrites a count element's parts in place; the aria text is the caller's. */
export function paintParts(target, parts) {
  target.replaceChildren(...parts.map((part) => el("span", { class: part.tone ? `is-${part.tone}` : "" }, part.text)));
}

/**
 * `panels`: `[{ id, label, icon, summary }]`; `summary()` is null or `{ parts, count, live }` (`live`: the count is work running now).
 * `handlers`: `onSelect(id)`, `onClose(id)`, `onOpen(id)` (a panel chosen in the "+" menu), `onTouch()` (the "+" button was used).
 */
export function mountSidePaneTabs({ panels, onSelect, onClose, onOpen, onTouch = () => {} }) {
  const byId = (id) => panels.find((panel) => panel.id === id);
  const list = el("div", { class: "chat-side-tablist", role: "tablist", "aria-label": t("Open panels"), "aria-orientation": "horizontal" });
  const addButton = el("button", {
    type: "button", class: "chat-quiet-icon chat-side-add", title: t("Open panel"), "aria-label": t("Open panel"),
    "aria-haspopup": "menu", "aria-expanded": "false",
  }, icon("plus"));
  const menu = el("div", { class: "chat-side-menu", role: "menu", "aria-label": t("Open panel"), hidden: true });
  const add = el("div", { class: "chat-side-add-wrap" }, addButton, menu);
  const node = el("div", { class: "chat-side-tabs" }, list, add);

  let state = { tabs: [], active: null };
  // Each tab is built once while it is open; its count is rewritten in place so a focused tab is never replaced.
  const items = new Map();
  const menuItems = new Map();

  function summaryOf(panel) {
    return panel.summary?.()?.parts ?? [];
  }

  function buildTab(panel) {
    // The tab's accessible name already says what is counted.
    const count = el("span", { class: "chat-side-tab-count mono", "aria-hidden": "true", hidden: true });
    const tab = el("button", {
      type: "button", class: "chat-side-tab", role: "tab", id: tabId(panel.id), "data-panel": panel.id,
      "aria-controls": tabpanelId(panel.id), title: panel.label,
      onclick: () => onSelect(panel.id),
      onkeydown: (event) => keyOnTab(event, panel.id),
    }, el("span", { class: "chat-side-tab-icon" }, icon(panel.icon)), count);
    // The x is part of the tab visually but not an element of its own: a button inside a tab (or in a tablist) is invalid
    // ARIA, so it is a pointer-only, hidden-from-AT target. The keyboard closes the tab with Delete (see keyOnTab).
    const close = el("span", {
      class: "chat-side-tab-close", "aria-hidden": "true", title: t`Close ${panel.label}`,
      onclick: (event) => {
        event.stopPropagation?.();
        onClose(panel.id);
      },
    }, icon("close"));
    tab.append(close);
    // The wrapper only carries the look (hover, active, dot); it is not part of the tab semantics.
    const wrap = el("div", { class: "chat-side-tab-item", role: "presentation", "data-panel": panel.id }, tab);
    // A middle click closes the tab; its mousedown is cancelled so the browser does not start autoscroll.
    wrap.addEventListener("mousedown", (event) => {
      if (event.button === 1) event.preventDefault();
    });
    wrap.addEventListener("auxclick", (event) => {
      if (event.button !== 1) return;
      event.preventDefault();
      onClose(panel.id);
    });
    return { wrap, tab, count, signature: null };
  }

  function keyOnTab(event, id) {
    if (event.key === "Delete") {
      event.preventDefault?.();
      onClose(id);
      return;
    }
    const next = tabForKey(state.tabs, id, event.key);
    if (next === null) return;
    event.preventDefault?.();
    onSelect(next);
    items.get(next)?.tab.focus();
  }

  // The strip fades at its right edge only while tabs wait off screen.
  function syncOverflow() {
    const more = list.scrollWidth > list.clientWidth + 1 && list.scrollLeft + list.clientWidth < list.scrollWidth - 1;
    if (more) list.setAttribute("data-overflow", "");
    else list.removeAttribute("data-overflow");
  }
  list.addEventListener("scroll", syncOverflow);

  function paintTabs() {
    for (const id of state.tabs) if (!items.has(id)) items.set(id, buildTab(byId(id)));
    for (const id of [...items.keys()]) if (!state.tabs.includes(id)) items.delete(id);
    list.replaceChildren(...state.tabs.map((id) => items.get(id).wrap));
    for (const [id, item] of items) {
      const selected = id === state.active;
      item.tab.setAttribute("aria-selected", String(selected));
      item.tab.setAttribute("tabindex", selected ? "0" : "-1");
      if (selected) item.wrap.setAttribute("data-active", "");
      else item.wrap.removeAttribute("data-active");
    }
    // The active tab must be on screen whatever opened it (auto-open, a restore, the Agents button).
    items.get(state.active)?.wrap.scrollIntoView?.({ inline: "nearest", block: "nearest" });
    syncOverflow();
  }

  function paintCounts() {
    for (const [id, item] of items) {
      const panel = byId(id);
      const { parts = [], count = 0, live = false } = panel.summary?.() ?? {};
      const next = JSON.stringify([parts, count, live]);
      if (next === item.signature) continue;
      item.signature = next;
      // Next to the icon: a bare number, and a dot when something needs the owner. The menu and the list say it in words.
      item.count.textContent = count > 99 ? "99+" : count > 0 ? String(count) : "";
      item.count.hidden = count <= 0;
      item.count.className = `chat-side-tab-count mono${live ? " is-live" : ""}`;
      item.tab.setAttribute("title", summaryLabel(panel.label, parts));
      if (parts.some((part) => part.tone === "warning")) item.wrap.setAttribute("data-attention", "");
      else item.wrap.removeAttribute("data-attention");
      item.tab.setAttribute("aria-label", summaryLabel(panel.label, parts));
    }
    paintMenuCounts();
    syncOverflow();
  }

  // ── "+" menu ──
  const menuButtons = () => Array.from(menu.querySelectorAll("button"));
  function buildMenu() {
    menu.replaceChildren(...panels.map((panel) => {
      const count = el("span", { class: "chat-side-row-count mono" });
      const button = el("button", {
        type: "button", role: "menuitem", tabindex: "-1", class: "chat-selection-option chat-side-menu-item", "data-panel": panel.id,
        onclick: () => {
          closeMenu();
          onOpen(panel.id);
        },
      }, el("span", { class: "chat-side-row-icon" }, icon(panel.icon)), el("span", { class: "chat-side-row-name" }, panel.label), count);
      menuItems.set(panel.id, { button, count });
      return button;
    }));
    paintMenuCounts();
  }
  function paintMenuCounts() {
    for (const panel of panels) {
      const entry = menuItems.get(panel.id);
      if (!entry) continue;
      const parts = summaryOf(panel);
      paintParts(entry.count, parts);
      entry.button.setAttribute("aria-label", summaryLabel(panel.label, parts));
    }
  }

  function outside(event) {
    if (!add.contains(event.target)) closeMenu();
  }
  function closeMenu(restoreFocus = false) {
    menu.hidden = true;
    addButton.setAttribute("aria-expanded", "false");
    document.removeEventListener("pointerdown", outside, true);
    if (restoreFocus) addButton.focus();
  }
  function openMenu(index = 0) {
    buildMenu();
    menu.hidden = false;
    addButton.setAttribute("aria-expanded", "true");
    document.addEventListener("pointerdown", outside, true);
    menuButtons().at(index)?.focus();
  }

  addButton.addEventListener("click", () => {
    onTouch();
    if (menu.hidden) openMenu(0);
    else closeMenu(true);
  });
  addButton.addEventListener("keydown", (event) => {
    if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
    event.preventDefault();
    onTouch();
    openMenu(event.key === "ArrowDown" ? 0 : -1);
  });
  menu.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeMenu(true);
      return;
    }
    if (event.key === "Tab") {
      closeMenu(true);
      return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const buttons = menuButtons();
    const index = buttons.indexOf(document.activeElement);
    const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1
      : (index + (event.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
    buttons[next].focus();
  });
  add.addEventListener("focusout", (event) => {
    if (event.relatedTarget && !add.contains(event.relatedTarget)) closeMenu();
  });

  return {
    node,
    /** Draws `{ tabs, active }`. */
    render(next) {
      state = next;
      paintTabs();
      paintCounts();
    },
    /** Rewrites the counts of the open tabs and of the menu, in place. */
    updateCounts: paintCounts,
    /** Re-checks whether tabs wait off screen (the pane or the window changed size). */
    syncOverflow,
    focusTab: (id) => items.get(id)?.tab.focus(),
    focusAdd: () => addButton.focus(),
    /** Whether the focus is on (or in) the tab of `id`. */
    isFocused: (id) => items.get(id)?.wrap.contains(document.activeElement) ?? false,
    closeMenu,
    hasFocus: () => node.contains(document.activeElement),
  };
}
