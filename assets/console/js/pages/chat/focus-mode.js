// The focus view: one attribute on <html> that chat-focus.css keys on. On a phone the Chat always has it (its menu is a
// drawer, as the Console's); elsewhere it is the owner's choice, kept in localStorage.

import { PHONE, matches } from "../../core/screen.js";

export const FOCUS_MODE_KEY = "kotoyose.chat.focus";
const ATTRIBUTE = "data-chat-focus";

function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

function defaultRoot() {
  return globalThis.document?.documentElement ?? null;
}

export function readFocusMode(storage = defaultStorage()) {
  try {
    return storage?.getItem(FOCUS_MODE_KEY) === "1";
  } catch {
    return false;
  }
}

function paint(on, root) {
  if (on) root?.setAttribute(ATTRIBUTE, "");
  else root?.removeAttribute(ATTRIBUTE);
}

export function setFocusMode(on, { root = defaultRoot(), storage = defaultStorage() } = {}) {
  paint(on, root);
  try {
    storage?.setItem(FOCUS_MODE_KEY, on ? "1" : "0");
  } catch {
    // Private mode or quota: the view still switches for this page.
  }
}

/** Leave the page without forgetting the choice. */
export function clearFocusAttribute(root = defaultRoot()) {
  root?.removeAttribute(ATTRIBUTE);
}

/** Router hook: a navigation to any other page ends the view at once, even while Chat is still loading. */
export function clearFocusUnlessChat(page, root = defaultRoot()) {
  if (page !== "chat") clearFocusAttribute(root);
}

/** Draws the view this screen has, and says whether it is the focus view. */
export function applyFocusMode({ root = defaultRoot(), storage = defaultStorage() } = {}) {
  const on = matches(PHONE) || readFocusMode(storage);
  paint(on, root);
  return on;
}

/** `changed` runs when the window becomes as narrow as a phone's or stops being so. Returns the function that ends it. */
export function watchPhone(changed) {
  const list = globalThis.matchMedia?.(PHONE);
  list?.addEventListener?.("change", changed);
  return () => list?.removeEventListener?.("change", changed);
}

/**
 * Keep the header and the desk aligned with the message column: the message list reserves a scrollbar gutter,
 * and its width differs per platform, so the CSS reads it from --focus-sbw on the stage.
 * Returns { measure, stop }; call measure() after a layout change (focus toggled, page mounted).
 */
export function trackScrollbarWidth(scroller, stage) {
  const measure = () => {
    if (!scroller.offsetWidth) return; // hidden panel: keep the last value
    const width = Math.max(0, scroller.offsetWidth - scroller.clientWidth);
    stage.style.setProperty("--focus-sbw", `${width}px`);
  };
  const viewport = globalThis.window;
  viewport?.addEventListener?.("resize", measure);
  return { measure, stop: () => viewport?.removeEventListener?.("resize", measure) };
}
