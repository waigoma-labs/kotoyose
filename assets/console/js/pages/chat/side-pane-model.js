// Pure rules of the Chat side pane: width limits, keyboard steps, saved state and the "temporary showing" state.
// No DOM here; side-pane.js applies the results.

export const SIDE_PANE_KEYS = Object.freeze({
  width: "kotoyose.chat.sidePane.width",
  open: "kotoyose.chat.sidePane.open",
  panel: "kotoyose.chat.sidePane.panel",
});

export const SIDE_PANE_LIMITS = Object.freeze({
  min: 280,
  maxFraction: 0.6,
  minChat: 360,
  step: 24,
  fallback: 340,
});

/** `{ min, max }` pane width for `available` px (the chat column plus the pane). The chat keeps `minChat` px. */
export function widthBounds(available) {
  const { min, maxFraction, minChat } = SIDE_PANE_LIMITS;
  const room = Number.isFinite(available) && available > 0 ? available : Infinity;
  const max = Math.floor(Math.min(room * maxFraction, room - minChat));
  return { min, max: Number.isFinite(max) ? Math.max(min, max) : Number.MAX_SAFE_INTEGER };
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
  return next === undefined ? null : clampWidth(next, available);
}

function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** Saved width, open state and selected panel. The panel is stored with its conversation: it never follows to another. */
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
  return {
    loadWidth() {
      const width = Number(read(SIDE_PANE_KEYS.width));
      return Number.isFinite(width) && width > 0 ? width : null;
    },
    saveWidth: (width) => write(SIDE_PANE_KEYS.width, String(Math.round(width))),
    loadOpen: () => read(SIDE_PANE_KEYS.open) === "1",
    saveOpen: (open) => write(SIDE_PANE_KEYS.open, open ? "1" : "0"),
    /** The saved panel id, only when it was chosen in `conversationKey`. */
    loadPanel(conversationKey) {
      try {
        const saved = JSON.parse(read(SIDE_PANE_KEYS.panel) ?? "null");
        return saved && typeof saved.panel === "string" && (saved.key ?? null) === (conversationKey ?? null) ? saved.panel : null;
      } catch {
        return null;
      }
    },
    savePanel: (panel, conversationKey) => write(SIDE_PANE_KEYS.panel, JSON.stringify({ panel, key: conversationKey ?? null })),
  };
}

/**
 * Whether the pane is showing only because something needed attention. It closes again by itself when that is over,
 * unless the owner has touched it since: then it is theirs.
 */
export function createTemporaryShowing() {
  let automatic = false;
  let touched = false;
  return {
    begin() { automatic = true; touched = false; },
    touch() { touched = true; },
    end() { automatic = false; touched = false; },
    isAutomatic: () => automatic,
    shouldRelease: () => automatic && !touched,
  };
}
