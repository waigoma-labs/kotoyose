// The drawer at the left of a narrow screen: the chat list, and the Console's menu. Its button, its close button and its
// backdrop, with Escape, the focus and the slide; the CSS decides at which width the panel is one (drawer.css).

import { icon } from "./icons.js";
import { el } from "../core/dom.js";
import { PHONE } from "../core/screen.js";
import { openingFocus } from "../core/touch.js";
import { createBackgroundBlocker } from "./background-blocker.js";
import { createDrawerMotion } from "./drawer-motion.js";

/** `id` is the panel's, `label` and `closeLabel` name the two buttons, and `media` is where the panel is a drawer. */
export function createLeftDrawer({ id, label, closeLabel, media = PHONE }) {
  let panel;
  let field;
  let open = false;
  let blocker = null;
  let motion = null;
  // The button that gets the focus back when it is not this drawer's own.
  let opener = null;
  const viewport = globalThis.window;

  function onViewportChange() {
    if (open && viewport.getComputedStyle(toggle).display === "none") setOpen(false, { restoreFocus: false });
    motion.sync();
  }

  const toggle = el("button", {
    class: "drawer-toggle", type: "button", title: label,
    "aria-controls": id, "aria-expanded": "false", "aria-label": label,
    onclick: () => open ? close() : show(),
  }, icon("panel-left"));
  const closeButton = el("button", {
    class: "drawer-toggle", type: "button", title: closeLabel, "aria-label": closeLabel, onclick: () => close(),
  }, icon("close"));
  const backdrop = el("div", { class: "drawer-backdrop", hidden: true, "aria-hidden": "true", onclick: () => close() });

  function setOpen(next, { restoreFocus = true, slide = true } = {}) {
    const change = () => apply(next, restoreFocus);
    if (slide) return motion.slide(next, change);
    motion.rest();
    change();
  }

  function apply(next, restoreFocus) {
    open = next;
    if (open) panel.setAttribute("data-drawer-open", "");
    else panel.removeAttribute("data-drawer-open");
    backdrop.hidden = !open;
    toggle.setAttribute("aria-expanded", String(open));
    if (open) {
      (field ? openingFocus(field, closeButton) : closeButton).focus();
      blocker.block();
    } else {
      blocker.restore();
      if (restoreFocus) (opener ?? toggle).focus();
      opener = null;
    }
  }

  function show({ slide = true, returnTo = null } = {}) {
    if (open) return;
    opener = returnTo;
    setOpen(true, { slide });
  }

  function close({ slide = true, restoreFocus = true } = {}) {
    if (open) setOpen(false, { slide, restoreFocus });
  }

  function escape(event) {
    if (event.key !== "Escape" || event.defaultPrevented || !open || event.target?.closest?.("dialog")) return;
    event.preventDefault();
    close();
  }

  /** `input`, when there is one, is focused as the drawer opens (not on touch). */
  function bind(node, input = null) {
    panel = node;
    field = input;
    blocker = createBackgroundBlocker(node, backdrop);
    motion = createDrawerMotion(node, backdrop, { side: -1, media });
    document.addEventListener("keydown", escape);
    viewport?.addEventListener?.("resize", onViewportChange);
  }

  function cleanup() {
    blocker?.restore();
    motion?.dispose();
    viewport?.removeEventListener?.("resize", onViewportChange);
    document.removeEventListener("keydown", escape);
  }

  return {
    toggle, closeButton, backdrop, open: show, isOpen: () => open, close, bind, cleanup,
    drag: () => motion.drag(open), resume: () => motion.resume(),
  };
}
