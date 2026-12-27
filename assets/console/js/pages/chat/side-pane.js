// The Chat side pane: one container on the right of the chat in both views. Its panels (Changes, Background tasks, ...) are tabs in the
// head, opened from a "+" menu; with no tab open it lists the panels instead. On a desktop it is a column with a drag
// handle; on a phone it is a modal drawer. Panels are plain `{ id, label, icon, node, summary }` objects, so another
// panel is one more entry, not new pane code.

import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { createBackgroundBlocker } from "./background-blocker.js";
import { createDrawerMotion } from "./drawer-motion.js";
import {
  SIDE_PANE_LIMITS, activateTab, clampWidth, closeTab, createSidePaneStorage, createTemporaryShowing, openTab, releaseAutomatic,
  summaryLabel, widthBounds, widthForKey,
} from "./side-pane-model.js";
import { mountSidePaneTabs, paintParts, tabId, tabpanelId } from "./side-pane-tabs.js";

const PANE_ID = "chat-side-pane";
const WIDTH_PROPERTY = "--side-pane-w";
const NARROW_QUERY = "(max-width: 640px)";
// Up to here the pane sits under the chat instead of beside it (chat.css), so it has no width to share.
const STACKED_QUERY = "(max-width: 900px)";

/**
 * `panels`: `[{ id, label, icon, node, summary, touchOnScroll }]`; `summary()` returns `{ parts: [{ text, tone }] }` or null;
 * `touchOnScroll` makes scrolling that panel count as the owner using the pane (a long list being read).
 * `getKey`: the open conversation's key (a new chat has none).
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
  // The open tabs and the active one are the owner's, kept across conversations and reloads.
  let tabState = storage.loadTabs(panels.map((panel) => panel.id));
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
    type: "button", class: "chat-icon-btn chat-side-toggle", title: t("Side panel"), "aria-label": t("Side panel"),
    "aria-expanded": "false", "aria-controls": PANE_ID,
    onclick: () => (open ? close({ restoreFocus: true }) : show(null, { opener: toggle })),
  }, icon("panel-right"));

  const tabsStrip = mountSidePaneTabs({
    panels,
    onSelect: (id) => select(id),
    onClose: (id) => closeOne(id),
    onOpen: (id) => openPanel(id),
    onTouch: () => adopt(),
  });
  const closeButton = el("button", {
    type: "button", class: "chat-quiet-icon chat-side-close", title: t("Close side panel"), "aria-label": t("Close side panel"),
    onclick: () => close({ restoreFocus: true }),
  }, icon("close"));
  // With no tab open the body lists the panels, as the "+" menu does.
  const launcher = el("ul", { class: "chat-side-launcher", "aria-label": t("Panels") });
  const wrappers = new Map(panels.map((panel) => [panel.id,
    el("div", {
      class: "chat-side-panel", role: "tabpanel", id: tabpanelId(panel.id), "aria-labelledby": tabId(panel.id), "data-panel": panel.id, hidden: true,
    }, panel.node)]));
  for (const panel of panels) {
    if (panel.touchOnScroll) wrappers.get(panel.id).addEventListener("scroll", () => adopt(), true);
  }
  const body = el("div", { class: "chat-side-body" }, launcher, ...wrappers.values());

  const handle = el("div", {
    class: "chat-side-handle", role: "separator", "aria-orientation": "vertical", "aria-label": t("Resize side panel"), tabindex: "0",
  });
  const node = el("aside", { id: PANE_ID, class: "card chat-side-pane", "aria-label": t("Side panel"), hidden: true },
    handle,
    el("div", { class: "chat-side-inner" },
      el("header", { class: "chat-side-head" }, tabsStrip.node, closeButton),
      body));
  const backdrop = el("div", {
    class: "chat-drawer-backdrop chat-side-backdrop", hidden: true, "aria-hidden": "true",
    onclick: () => close({ restoreFocus: true }),
  });
  const blocker = createBackgroundBlocker(node, backdrop);
  const motion = createDrawerMotion(node, backdrop, 1);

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
    adopt();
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
    adopt();
    setWidth(next, { persist: true });
  });

  // ── state ──
  // The rows are built once; a count that changes is rewritten in place, so a focused row is never replaced under the user.
  const rows = new Map(panels.map((panel) => {
    const count = el("span", { class: "chat-side-row-count mono" });
    const row = el("button", {
      type: "button", class: "chat-side-row", "data-panel": panel.id, onclick: () => openPanel(panel.id),
    }, el("span", { class: "chat-side-row-icon" }, icon(panel.icon)), el("span", { class: "chat-side-row-name" }, panel.label), count);
    launcher.append(el("li", {}, row));
    return [panel.id, { row, count, signature: null }];
  }));

  function updateLauncher() {
    for (const panel of panels) {
      const entry = rows.get(panel.id);
      const parts = panel.summary?.()?.parts ?? [];
      const next = JSON.stringify(parts);
      if (next === entry.signature) continue;
      entry.signature = next;
      paintParts(entry.count, parts);
      // Read out with separators: "Background tasks: 1 agent running, needs approval", not "1 agent runningneeds approval".
      entry.row.setAttribute("aria-label", summaryLabel(panel.label, parts));
    }
  }

  function updateCounts() {
    updateLauncher();
    tabsStrip.updateCounts();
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

  const active = () => (tabState.active && byId(tabState.active) ? tabState.active : null);

  function render({ focus = false } = {}) {
    const drawer = open && isNarrow();
    if (drawer === wasDrawer) paint(focus);
    else motion.slide(drawer, () => paint(focus));
  }

  function paint(focus) {
    node.hidden = !open;
    if (open) layoutEl?.setAttribute("data-side-open", "");
    else layoutEl?.removeAttribute("data-side-open");
    toggle.setAttribute("aria-expanded", String(open));
    const current = active();
    launcher.hidden = tabState.tabs.length > 0;
    for (const [id, wrapper] of wrappers) wrapper.hidden = id !== current;
    tabsStrip.render(tabState);
    if (open) {
      updateLauncher();
      paintWidth();
    }
    syncViewport({ focus });
    tabsStrip.syncOverflow();
    onChange({ open, panel: open ? current : null });
  }

  const persist = () => storage.saveTabs(tabState);

  /**
   * The owner used something in the pane that is not a tab action (resize, scrolling Changes, the "+"): it is theirs now,
   * so what showed itself is saved as it stands (open, tabs), and will not be undone.
   */
  function adopt() {
    const first = showing.shouldRelease();
    showing.touch();
    if (!first || !open) return;
    storage.saveOpen(true);
    persist();
  }

  /** Opens the pane. `panelId` adds that tab (once) and makes it active; without it the tabs stay as they were. */
  function show(panelId = null, { opener: from = null, user = true } = {}) {
    if (user) showing.touch();
    const wasOpen = open;
    if (!wasOpen && isNarrow()) beforeDrawer();
    open = true;
    if (byId(panelId)) tabState = openTab(tabState, panelId);
    if (from) opener = from;
    else if (!wasOpen) opener = null;
    if (user) {
      storage.saveOpen(true);
      persist();
    }
    render({ focus: isNarrow() });
  }

  function close({ restoreFocus = false, user = true } = {}) {
    if (!open) return;
    if (user) showing.touch();
    open = false;
    tabsStrip.closeMenu();
    if (user) storage.saveOpen(false);
    render();
    // The opener may have left the screen (a resize hid it): fall back to the side button.
    const shown = (control) => control?.isConnected && control.offsetParent !== null;
    const target = shown(opener) ? opener : toggle;
    opener = null;
    if (restoreFocus) target.focus();
  }

  /** A tab chosen (click or arrow keys): it becomes active; focus stays on the tab strip. */
  function select(panelId, { user = true } = {}) {
    if (!open || !tabState.tabs.includes(panelId)) return;
    if (user) showing.touch();
    tabState = activateTab(tabState, panelId);
    if (user) persist();
    render();
  }

  /** A panel chosen in the "+" menu or the empty list: open it as a tab, or focus the one that is open. */
  function openPanel(panelId) {
    if (!byId(panelId)) return;
    showing.touch();
    tabState = openTab(tabState, panelId);
    persist();
    render();
    tabsStrip.focusTab(panelId);
  }

  /**
   * One tab closed; the pane stays open (empty it lists the panels). Focus moves only when it would be lost: closing the
   * active tab (or the tab that had the focus) hands it to the tab that took over, else the "+"; closing a background
   * tab leaves it where it was.
   */
  function closeOne(panelId) {
    if (!tabState.tabs.includes(panelId)) return;
    const moveFocus = panelId === tabState.active || tabsStrip.isFocused(panelId);
    showing.touch();
    tabState = closeTab(tabState, panelId);
    persist();
    render();
    if (!moveFocus) return;
    if (tabState.active) tabsStrip.focusTab(tabState.active);
    else tabsStrip.focusAdd();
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
    motion.sync();
    tabsStrip.syncOverflow();
  }

  /** Undoes what an automatic showing did (see `releaseAutomatic`), unless the owner touched the pane since. */
  function undoAutomatic() {
    const info = showing.info();
    if (!info) return;
    const release = showing.shouldRelease();
    showing.end();
    if (!release) return;
    const undone = releaseAutomatic(info, tabState);
    tabState = undone.state;
    if (undone.closePane) close({ user: false });
    else if (open) render();
  }

  return {
    node, toggle, backdrop,
    isOpen: () => open,
    /** Hands the phone drawer to a swiping finger (see drawer-motion.js). */
    drag() {
      // A shut pane is not kept up to date, and it shows while the finger pulls it in.
      if (!open) updateLauncher();
      return motion.drag(open);
    },
    current: () => (open ? active() : null),
    tabs: () => [...tabState.tabs],
    width: () => width,
    /** Binds the pane to its grid and the chat stage (its width limits), and restores a saved open state on a desktop. */
    bindLayout(layout, stage) {
      layoutEl = layout;
      stageEl = stage;
      document.addEventListener("keydown", onKeydown);
      viewport?.addEventListener?.("resize", onViewport);
      paintWidth();
      if (!isNarrow() && storage.loadOpen()) open = true;
      render();
    },
    show, close, select,
    /** One panel's own opener (the header's Tasks button): open it there, or close the pane if it is showing already. */
    togglePanel(panelId, from = null) {
      if (open && active() === panelId) close({ restoreFocus: true });
      else show(panelId, { opener: from });
    },
    /**
     * Opens on `panelId` because something needs attention: the pane opens if it was shut, the tab is added if it was
     * missing, and it becomes the active one. On a phone nothing opens by itself: a full-screen drawer would take the focus
     * from whoever is typing (the cue says it instead).
     */
    autoOpen(panelId) {
      if (isNarrow() || !byId(panelId) || (open && active() === panelId)) return false;
      if (showing.isAutomatic()) return false;
      showing.begin({ panel: panelId, addedPane: !open, addedTab: !tabState.tabs.includes(panelId), previous: active() });
      show(panelId, { user: false });
      return true;
    },
    /** Attention is over: what opened by itself and was not touched goes again; anything in use stays. */
    releaseAuto: undoAutomatic,
    /**
     * A different conversation (New chat, a fork): the tabs stay, but the panels in them were reset by the page, and
     * anything that showed itself for the old conversation and was left alone goes.
     */
    resetForConversation() {
      undoAutomatic();
      if (open) render();
    },
    /** Redraws the counts; call after any panel's summary may have changed. Nothing is redrawn if none did. */
    refresh() {
      if (open) updateCounts();
    },
    /** A dim dot on the opener with its meaning in the accessible name; null clears it. */
    setCue(text) {
      const label = text ? t`Side panel (${text})` : t("Side panel");
      toggle.setAttribute("aria-label", label);
      toggle.setAttribute("title", label);
      if (text) toggle.setAttribute("data-attention", "");
      else toggle.removeAttribute("data-attention");
    },
    cleanup() {
      blocker.restore();
      motion.rest();
      tabsStrip.closeMenu();
      viewport?.removeEventListener?.("resize", onViewport);
      document.removeEventListener("keydown", onKeydown);
    },
  };
}
