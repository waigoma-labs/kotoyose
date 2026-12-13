// The Chat side pane: one container on the right of the chat in both views. It lists its panels (Changes, Agents) as a
// launcher and shows one at a time. On a desktop it is a column with a drag handle; on a phone it is a modal drawer.
// Panels are plain `{ id, label, icon, node, summary }` objects, so another panel is one more entry, not new pane code.

import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { createBackgroundBlocker } from "./background-blocker.js";
import {
  SIDE_PANE_LIMITS, clampWidth, createSidePaneStorage, createTemporaryShowing, widthBounds, widthForKey,
} from "./side-pane-model.js";

const PANE_ID = "chat-side-pane";
const WIDTH_PROPERTY = "--side-pane-w";
const NARROW_QUERY = "(max-width: 640px)";

/**
 * `panels`: `[{ id, label, icon, node, summary }]`; `summary()` returns `{ parts: [{ text, tone }] }` or null.
 * `getKey`: the open conversation's key (a chosen panel is remembered per conversation).
 * `onChange({ open, panel })` runs after every state change.
 */
export function mountSidePane({ panels, getKey = () => null, onChange = () => {}, storage = createSidePaneStorage() }) {
  const viewport = globalThis.window;
  const showing = createTemporaryShowing();
  let layoutEl = null;
  let stageEl = null;
  let open = false;
  let current = null;
  let opener = null;
  let width = storage.loadWidth() ?? SIDE_PANE_LIMITS.fallback;
  let resizing = null;

  // `window.matchMedia` and the global one are the same in a browser; tests may set either.
  const isNarrow = () => Boolean(globalThis.matchMedia?.(NARROW_QUERY)?.matches || viewport?.matchMedia?.(NARROW_QUERY)?.matches);
  const byId = (id) => panels.find((panel) => panel.id === id) ?? null;

  const toggle = el("button", {
    type: "button", class: "chat-icon-btn chat-side-toggle", title: "Side panel", "aria-label": "Side panel",
    "aria-expanded": "false", "aria-controls": PANE_ID,
    onclick: () => (open ? close({ restoreFocus: true }) : show(current, { opener: toggle })),
  }, icon("panel-right"));

  const allPanels = el("button", {
    type: "button", class: "chat-quiet-icon chat-side-all", title: "All panels", "aria-label": "All panels", hidden: true,
    onclick: () => select(null),
  }, icon("list"));
  const title = el("h2", { class: "chat-side-title" }, "Panels");
  const closeButton = el("button", {
    type: "button", class: "chat-quiet-icon chat-side-close", title: "Close side panel", "aria-label": "Close side panel",
    onclick: () => close({ restoreFocus: true }),
  }, icon("close"));
  const launcher = el("ul", { class: "chat-side-launcher" });
  const wrappers = new Map(panels.map((panel) => [panel.id,
    el("div", { class: "chat-side-panel", "data-panel": panel.id, hidden: true }, panel.node)]));
  const body = el("div", { class: "chat-side-body" }, launcher, ...wrappers.values());

  const handle = el("div", {
    class: "chat-side-handle", role: "separator", "aria-orientation": "vertical", "aria-label": "Resize side panel", tabindex: "0",
  });
  const node = el("aside", { id: PANE_ID, class: "card chat-side-pane", "aria-label": "Side panel", hidden: true },
    handle,
    el("div", { class: "chat-side-inner" },
      el("header", { class: "chat-side-head" }, allPanels, title, closeButton),
      body));
  const backdrop = el("div", {
    class: "chat-drawer-backdrop chat-side-backdrop", hidden: true, "aria-hidden": "true",
    onclick: () => close({ restoreFocus: true }),
  });
  const blocker = createBackgroundBlocker(node, backdrop);

  // ── width ──
  function available() {
    const stageWidth = stageEl?.getBoundingClientRect?.().width ?? 0;
    return stageWidth > 0 ? stageWidth + (open && !isNarrow() ? width : 0) : 0;
  }

  function applyWidth(next, { persist = false } = {}) {
    width = clampWidth(next, available());
    const { min, max } = widthBounds(available());
    layoutEl?.style.setProperty(WIDTH_PROPERTY, `${width}px`);
    handle.setAttribute("aria-valuenow", String(width));
    handle.setAttribute("aria-valuemin", String(min));
    handle.setAttribute("aria-valuemax", String(max));
    if (persist) storage.saveWidth(width);
  }

  handle.addEventListener("pointerdown", (event) => {
    if (event.button !== undefined && event.button !== 0) return;
    showing.touch();
    resizing = { startX: event.clientX, startWidth: width };
    handle.setPointerCapture?.(event.pointerId);
    layoutEl?.setAttribute("data-side-resizing", "");
    event.preventDefault?.();
  });
  handle.addEventListener("pointermove", (event) => {
    if (resizing) applyWidth(resizing.startWidth + (resizing.startX - event.clientX));
  });
  const endDrag = (event) => {
    if (!resizing) return;
    resizing = null;
    handle.releasePointerCapture?.(event.pointerId);
    layoutEl?.removeAttribute("data-side-resizing");
    storage.saveWidth(width);
  };
  handle.addEventListener("pointerup", endDrag);
  handle.addEventListener("pointercancel", endDrag);
  handle.addEventListener("keydown", (event) => {
    const next = widthForKey(event.key, width, available());
    if (next === null) return;
    event.preventDefault?.();
    showing.touch();
    applyWidth(next, { persist: true });
  });

  // ── state ──
  function renderLauncher() {
    launcher.replaceChildren(...panels.map((panel) => {
      const parts = panel.summary?.()?.parts ?? [];
      return el("li", {},
        el("button", {
          type: "button", class: "chat-side-row", "data-panel": panel.id,
          onclick: () => select(panel.id),
        },
        el("span", { class: "chat-side-row-icon" }, icon(panel.icon)),
        el("span", { class: "chat-side-row-name" }, panel.label),
        el("span", { class: "chat-side-row-count mono" },
          parts.map((part) => el("span", { class: part.tone ? `is-${part.tone}` : "" }, part.text)))));
    }));
  }

  function syncViewport({ focus = false } = {}) {
    const drawer = open && isNarrow();
    backdrop.hidden = !drawer;
    if (drawer) {
      node.setAttribute("data-drawer-open", "");
      blocker.block();
      if (focus) closeButton.focus();
    } else {
      node.removeAttribute("data-drawer-open");
      blocker.restore();
    }
  }

  function render({ focus = false } = {}) {
    node.hidden = !open;
    if (open) layoutEl?.setAttribute("data-side-open", "");
    else layoutEl?.removeAttribute("data-side-open");
    toggle.setAttribute("aria-expanded", String(open));
    const panel = byId(current);
    title.textContent = panel ? panel.label : "Panels";
    allPanels.hidden = !panel;
    launcher.hidden = Boolean(panel);
    for (const [id, wrapper] of wrappers) wrapper.hidden = id !== current;
    if (open) {
      renderLauncher();
      applyWidth(width);
    }
    syncViewport({ focus });
    onChange({ open, panel: open ? current : null });
  }

  function show(panelId, { opener: from = null, user = true } = {}) {
    if (user) showing.touch();
    const wasOpen = open;
    open = true;
    current = byId(panelId) ? panelId : null;
    if (from) opener = from;
    else if (!wasOpen) opener = null;
    if (user) {
      storage.saveOpen(true);
      storage.savePanel(current, getKey());
    }
    render({ focus: isNarrow() });
  }

  function close({ restoreFocus = false, user = true } = {}) {
    if (!open) return;
    if (user) showing.touch();
    open = false;
    if (user) storage.saveOpen(false);
    render();
    const target = opener?.isConnected ? opener : toggle;
    opener = null;
    if (restoreFocus) target.focus();
  }

  // The control that was clicked leaves the screen with the old view, so focus moves to its replacement:
  // the back button inside a panel, or the row of the panel just left in the launcher.
  function select(panelId, { user = true } = {}) {
    if (!open) return;
    if (user) showing.touch();
    const left = current;
    current = byId(panelId) ? panelId : null;
    if (user) storage.savePanel(current, getKey());
    render();
    if (!user) return;
    if (current) allPanels.focus();
    else {
      const rows = Array.from(launcher.querySelectorAll("button"));
      (rows.find((row) => row.getAttribute("data-panel") === left) ?? rows[0])?.focus();
    }
  }

  node.addEventListener("pointerdown", () => showing.touch());
  node.addEventListener("keydown", () => showing.touch());

  function onKeydown(event) {
    if (event.key !== "Escape" || event.defaultPrevented || !open || !isNarrow()) return;
    if (event.target?.closest?.("dialog")) return;
    event.preventDefault();
    close({ restoreFocus: true });
  }

  function onViewport() {
    if (open && !isNarrow()) applyWidth(width);
    syncViewport();
  }

  return {
    node, toggle, backdrop,
    isOpen: () => open,
    current: () => (open ? current : null),
    width: () => width,
    /** Binds the pane to its grid and the chat stage (its width limits), and restores a saved open state on a desktop. */
    bindLayout(layout, stage) {
      layoutEl = layout;
      stageEl = stage;
      document.addEventListener("keydown", onKeydown);
      viewport?.addEventListener?.("resize", onViewport);
      applyWidth(width);
      if (!isNarrow() && storage.loadOpen()) {
        open = true;
        current = byId(storage.loadPanel(getKey()))?.id ?? null;
      }
      render();
    },
    show, close, select,
    /** One panel's own opener (the header's Agents button): open it there, or close the pane if it is showing already. */
    togglePanel(panelId, from = null) {
      if (open && current === panelId) close({ restoreFocus: true });
      else show(panelId, { opener: from });
    },
    /** Opens on `panelId` because something needs attention. A pane that is already open is left as it is. */
    autoOpen(panelId) {
      if (open) return false;
      show(panelId, { user: false });
      showing.begin();
      return true;
    },
    /** Attention is over: a pane that opened by itself and was not touched closes again; one in use stays. */
    releaseAuto() {
      if (!showing.isAutomatic()) return;
      const release = showing.shouldRelease();
      showing.end();
      if (release) close({ user: false });
    },
    /** A different conversation (New chat): nothing of the old one stays on show. */
    resetForConversation() {
      if (!open) return;
      if (showing.isAutomatic()) {
        showing.end();
        close({ user: false });
        return;
      }
      if (current) select(null, { user: false });
      storage.savePanel(null, getKey());
    },
    /** Redraws the launcher counts and the title; call after any panel's summary may have changed. */
    refresh() {
      if (!open) return;
      renderLauncher();
    },
    /** A dim dot on the opener with its meaning in the accessible name; null clears it. */
    setCue(text) {
      const label = text ? `Side panel (${text})` : "Side panel";
      toggle.setAttribute("aria-label", label);
      toggle.setAttribute("title", label);
      if (text) toggle.setAttribute("data-attention", "");
      else toggle.removeAttribute("data-attention");
    },
    cleanup() {
      blocker.restore();
      viewport?.removeEventListener?.("resize", onViewport);
      document.removeEventListener("keydown", onKeydown);
    },
  };
}
