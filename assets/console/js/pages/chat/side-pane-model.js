// Pure rules of the Chat side pane: width limits, keyboard steps, the open tabs, saved state and the "temporary showing"
// state. No DOM here; side-pane.js and side-pane-tabs.js apply the results.

export const SIDE_PANE_KEYS = Object.freeze({
  width: "kotoyose.chat.sidePane.width",
  open: "kotoyose.chat.sidePane.open",
  tabs: "kotoyose.chat.sidePane.tabs",
  // Round 4 remembered one panel per conversation here; it is removed when found.
  legacyPanel: "kotoyose.chat.sidePane.panel",
});

export const SIDE_PANE_LIMITS = Object.freeze({
  min: 280,
  maxFraction: 0.6,
  minChat: 360,
  step: 24,
  fallback: 340,
});

/**
 * `{ min, max }` pane width for `available` px (the chat column plus the pane). The chat keeps `minChat` px.
 * With no usable room (not laid out, or the pane is not beside the chat) there is no upper limit: `max` is Infinity.
 */
export function widthBounds(available) {
  const { min, maxFraction, minChat } = SIDE_PANE_LIMITS;
  if (!Number.isFinite(available) || available <= 0) return { min, max: Infinity };
  return { min, max: Math.max(min, Math.floor(Math.min(available * maxFraction, available - minChat))) };
}

export function clampWidth(width, available) {
  const { min, max } = widthBounds(available);
  const value = Number.isFinite(width) ? Math.round(width) : SIDE_PANE_LIMITS.fallback;
  return Math.min(max, Math.max(min, value));
}

/**
 * The pane sits on the right, so Left widens it and Right narrows it by one step; Home and End go to the limits.
 * Returns null for any other key.
 */
export function widthForKey(key, width, available) {
  const { step } = SIDE_PANE_LIMITS;
  const { min, max } = widthBounds(available);
  const next = { ArrowLeft: width + step, ArrowRight: width - step, Home: min, End: max }[key];
  // End has nowhere to go while the room is unknown.
  return next === undefined || !Number.isFinite(next) ? null : clampWidth(next, available);
}

// ── tabs ──
// A tab state is `{ tabs: [panelId...], active: panelId | null }`; every function returns a new state.

/** `id` is open and active; an open tab is never added twice. */
export function openTab(state, id) {
  return { tabs: state.tabs.includes(id) ? state.tabs : [...state.tabs, id], active: id };
}

/** Closes `id`. When it was the active tab the one that slides into its place (else the one before it) takes over. */
export function closeTab(state, id) {
  const index = state.tabs.indexOf(id);
  if (index < 0) return state;
  const tabs = state.tabs.filter((tab) => tab !== id);
  const active = state.active === id ? (tabs[index] ?? tabs[index - 1] ?? null) : state.active;
  return { tabs, active };
}

/** Makes `id` active when it is open; anything else is ignored. */
export function activateTab(state, id) {
  return state.tabs.includes(id) ? { ...state, active: id } : state;
}

/** The tab a key moves to from `id` (Left/Right wrap round, Home/End jump), or null for any other key. */
export function tabForKey(tabs, id, key) {
  if (tabs.length === 0) return null;
  const index = Math.max(0, tabs.indexOf(id));
  const next = { ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: tabs.length - 1 }[key];
  return next === undefined ? null : tabs[(next + tabs.length) % tabs.length];
}

/** A saved tab state made safe: unknown or repeated ids dropped, and an active tab that is not open becomes the first. */
export function normalizeTabs(saved, knownIds) {
  const tabs = Array.isArray(saved?.tabs) ? [...new Set(saved.tabs.filter((id) => knownIds.includes(id)))] : [];
  const active = tabs.includes(saved?.active) ? saved.active : (tabs[0] ?? null);
  return { tabs, active };
}

/** Accessible text for a row or menu item: "Agents: 1 running, needs approval". */
export function summaryLabel(label, parts) {
  return parts.length ? `${label}: ${parts.map((part) => part.text).join(", ")}` : label;
}

function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** Saved width, open state and open tabs (one list for the browser, not per conversation). */
export function createSidePaneStorage(getStorage = defaultStorage) {
  const read = (key) => {
    try {
      return getStorage()?.getItem(key) ?? null;
    } catch {
      return null;
    }
  };
  const write = (key, value) => {
    try {
      getStorage()?.setItem(key, value);
    } catch {
      // Private mode or quota: the pane still works for this page.
    }
  };
  const remove = (key) => {
    try {
      getStorage()?.removeItem?.(key);
    } catch {
      // Nothing to clean up if storage is unavailable.
    }
  };
  return {
    loadWidth() {
      const width = Number(read(SIDE_PANE_KEYS.width));
      return Number.isFinite(width) && width > 0 ? width : null;
    },
    saveWidth: (width) => write(SIDE_PANE_KEYS.width, String(Math.round(width))),
    loadOpen: () => read(SIDE_PANE_KEYS.open) === "1",
    saveOpen: (open) => write(SIDE_PANE_KEYS.open, open ? "1" : "0"),
    /** The saved tab state limited to `knownIds`; the key of the older one-panel-per-conversation format is removed. */
    loadTabs(knownIds) {
      remove(SIDE_PANE_KEYS.legacyPanel);
      try {
        return normalizeTabs(JSON.parse(read(SIDE_PANE_KEYS.tabs) ?? "null"), knownIds);
      } catch {
        return { tabs: [], active: null };
      }
    },
    saveTabs: (state) => write(SIDE_PANE_KEYS.tabs, JSON.stringify({ tabs: state.tabs, active: state.active })),
  };
}

/**
 * Whether the pane is showing only because something needed attention, and what that changed: `{ panel, addedPane,
 * addedTab, previous }` (the panel it wanted, whether it opened the pane, whether it added that tab, and the tab that
 * was active before). It undoes itself when the attention is over, unless the owner has touched the pane since.
 */
export function createTemporaryShowing() {
  let info = null;
  let touched = false;
  return {
    begin(next) { info = next; touched = false; },
    touch() { touched = true; },
    end() { info = null; touched = false; },
    isAutomatic: () => info !== null,
    info: () => info,
    shouldRelease: () => info !== null && !touched,
  };
}

/**
 * What undoing an automatic showing does to `state`: the tab it added goes, and the tab that was active before comes back
 * (unless the owner has moved on already). Returns `{ closePane, state }`; `closePane` is set when it opened the pane too.
 */
export function releaseAutomatic(info, state) {
  let next = info.addedTab ? closeTab(state, info.panel) : state;
  if (state.active === info.panel && info.previous && next.tabs.includes(info.previous)) next = activateTab(next, info.previous);
  return { closePane: info.addedPane, state: next };
}
