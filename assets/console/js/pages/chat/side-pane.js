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
// Up to here the pane sits under the chat instead of beside it (chat.css), so it has no width to share.
const STACKED_QUERY = "(max-width: 900px)";

/**
 * `panels`: `[{ id, label, icon, node, summary, touchOnScroll }]`; `summary()` returns `{ parts: [{ text, tone }] }` or null;
 * `touchOnScroll` makes scrolling that panel count as the owner using the pane (a long list being read).
 * `getKey`: the open conversation's key (a chosen panel is remembered per conversation).
 * `onChange({ open, panel })` runs after every state change; `beforeDrawer()` runs before a phone drawer opens,
 * so the other drawer can make room.
 */
export function mountSidePane({
  panels, getKey = () => null, onChange = () => {}, beforeDrawer = () => {}, storage = createSidePaneStorage(),
}) {
  const viewport = globalThis.window;
  const showing = createTemporaryShowing();
  let layoutEl = null;
  let stageEl = null;
  let open = false;
  let current = null;
  let opener = null;
  // The width the owner chose; what is drawn is that, held inside the limits of the room there is right now.
  let width = storage.loadWidth() ?? SIDE_PANE_LIMITS.fallback;
  let resizing = null;
  let wasDrawer = false;

  // `window.matchMedia` and the global one are the same in a browser; tests may set either.
  const matches = (query) => Boolean(globalThis.matchMedia?.(query)?.matches || viewport?.matchMedia?.(query)?.matches);
  const isNarrow = () => matches(NARROW_QUERY);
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
  for (const panel of panels) {
    if (panel.touchOnScroll) wrappers.get(panel.id).addEventListener("scroll", () => showing.touch(), true);
  }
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
  /** Pane plus chat column in px, from their real boxes; 0 when the pane is not beside the chat (no limit applies). */
  function available() {
    if (isNarrow() || matches(STACKED_QUERY) || !layoutEl || !stageEl) return 0;
    const layoutBox = layoutEl.getBoundingClientRect?.();
    const stageBox = stageEl.getBoundingClientRect?.();
    if (!layoutBox || !stageBox) return 0;
    const gap = Number.parseFloat(globalThis.getComputedStyle?.(layoutEl)?.columnGap) || 0;
    const room = layoutBox.right - stageBox.left - gap;
    return Number.isFinite(room) && room > 0 ? room : 0;
  }

  /** Draws the pane at the owner's width inside today's limits. The chosen width itself is not changed. */
  function paintWidth() {
    const room = available();
    const drawn = clampWidth(width, room);
    const { min, max } = widthBounds(room);
    layoutEl?.style.setProperty(WIDTH_PROPERTY, `${drawn}px`);
    handle.setAttribute("aria-valuenow", String(drawn));
    handle.setAttribute("aria-valuemin", String(min));
    if (Number.isFinite(max)) handle.setAttribute("aria-valuemax", String(max));
    else handle.removeAttribute("aria-valuemax");
  }

  function setWidth(next, { persist = false } = {}) {
    width = clampWidth(next, available());
    paintWidth();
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
    if (resizing) setWidth(resizing.startWidth + (resizing.startX - event.clientX));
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
    setWidth(next, { persist: true });
  });

  // ── state ──
  // The rows are built once; a count that changes is rewritten in place, so a focused row is never replaced under the user.
  const rows = new Map(panels.map((panel) => {
    const count = el("span", { class: "chat-side-row-count mono" });
    const row = el("button", {
      type: "button", class: "chat-side-row", "data-panel": panel.id, onclick: () => select(panel.id),
    }, el("span", { class: "chat-side-row-icon" }, icon(panel.icon)), el("span", { class: "chat-side-row-name" }, panel.label), count);
    launcher.append(el("li", {}, row));
    return [panel.id, { row, count, signature: null }];
  }));

  function updateLauncher() {
    for (const panel of panels) {
      const { row, count, signature } = rows.get(panel.id);
      const parts = panel.summary?.()?.parts ?? [];
      const next = JSON.stringify(parts);
      if (next === signature) continue;
      rows.get(panel.id).signature = next;
      count.replaceChildren(...parts.map((part) => el("span", { class: part.tone ? `is-${part.tone}` : "" }, part.text)));
      // Read out with separators: "Agents: 1 running, needs approval", not "1 runningneeds approval".
      row.setAttribute("aria-label", parts.length ? `${panel.label}: ${parts.map((part) => part.text).join(", ")}` : panel.label);
    }
  }

  function syncViewport({ focus = false } = {}) {
    const drawer = open && isNarrow();
    backdrop.hidden = !drawer;
    if (drawer) {
      node.setAttribute("data-drawer-open", "");
      node.setAttribute("role", "dialog");
      node.setAttribute("aria-modal", "true");
      blocker.block();
      // Also when a window shrinks to a phone with the pane open: focus must not stay on a now-inert control.
      if (focus || !wasDrawer) closeButton.focus();
    } else {
      node.removeAttribute("data-drawer-open");
      node.removeAttribute("role");
      node.removeAttribute("aria-modal");
      blocker.restore();
    }
    wasDrawer = drawer;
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
      updateLauncher();
      paintWidth();
    }
    syncViewport({ focus });
    onChange({ open, panel: open ? current : null });
  }

  function show(panelId, { opener: from = null, user = true } = {}) {
    if (user) showing.touch();
    const wasOpen = open;
    if (!wasOpen && isNarrow()) beforeDrawer();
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
    // The opener may have left the screen (a resize hid it): fall back to the side button.
    const shown = (control) => control?.isConnected && control.offsetParent !== null;
    const target = shown(opener) ? opener : toggle;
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

  function onKeydown(event) {
    if (event.key !== "Escape" || event.defaultPrevented || !open || !isNarrow()) return;
    if (event.target?.closest?.("dialog")) return;
    event.preventDefault();
    close({ restoreFocus: true });
  }

  function onViewport() {
    // A narrower window pulls the drawn width in; a wider one gives the chosen width back.
    if (open) paintWidth();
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
      paintWidth();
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
    /**
     * Opens on `panelId` because something needs attention. A pane that is already open is left as it is, and on a phone
     * nothing opens by itself: a full-screen drawer would take the focus from whoever is typing (the cue says it instead).
     */
    autoOpen(panelId) {
      if (open || isNarrow()) return false;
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
    /**
     * A different conversation (New chat, a fork): nothing of the old one stays on show. A pane that opened by itself
     * and was left alone closes; any other open pane goes back to the launcher.
     */
    resetForConversation() {
      const release = showing.shouldRelease();
      showing.end();
      current = null;
      storage.savePanel(null, getKey());
      if (!open) return;
      if (release) close({ user: false });
      else render();
    },
    /** Redraws the launcher counts; call after any panel's summary may have changed. Nothing is redrawn if none did. */
    refresh() {
      if (open && !current) updateLauncher();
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
