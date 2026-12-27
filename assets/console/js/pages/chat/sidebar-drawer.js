import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { createBackgroundBlocker } from "./background-blocker.js";
import { createDrawerMotion } from "./drawer-motion.js";

export function createSidebarDrawer() {
  let sidebar;
  let search;
  let open = false;
  let blocker = null;
  let motion = null;
  const viewport = globalThis.window;

  function onViewportChange() {
    if (open && viewport.getComputedStyle(toggle).display === "none") setOpen(false, false);
    motion.sync();
  }

  const toggle = el("button", {
    class: "chat-drawer-toggle", type: "button", title: t("Chats"),
    "aria-controls": "chat-sidebar", "aria-expanded": "false", "aria-label": t("Chats"),
    onclick: () => open ? close() : setOpen(true),
  }, icon("panel-left"));
  const closeButton = el("button", {
    class: "chat-drawer-toggle chat-drawer-close", type: "button", title: t("Close chats"),
    "aria-label": t("Close chats"), onclick: close,
  }, icon("close"));
  const backdrop = el("div", {
    class: "chat-drawer-backdrop", hidden: true, "aria-hidden": "true", onclick: close,
  });

  function setOpen(next, restoreFocus = true) {
    motion.slide(next, () => apply(next, restoreFocus));
  }

  function apply(next, restoreFocus) {
    open = next;
    if (open) sidebar.setAttribute("data-drawer-open", "");
    else sidebar.removeAttribute("data-drawer-open");
    backdrop.hidden = !open;
    toggle.setAttribute("aria-expanded", String(open));
    if (open) {
      openingFocus(search, closeButton).focus();
      blocker.block();
    } else {
      blocker.restore();
      if (restoreFocus) toggle.focus();
    }
  }

  function close() {
    if (open) setOpen(false);
  }

  function escape(event) {
    if (event.key !== "Escape" || event.defaultPrevented || !open || event.target?.closest?.("dialog")) return;
    event.preventDefault();
    close();
  }

  function bind(node, input) {
    sidebar = node;
    search = input;
    blocker = createBackgroundBlocker(node, backdrop);
    motion = createDrawerMotion(node, backdrop, -1);
    document.addEventListener("keydown", escape);
    viewport?.addEventListener?.("resize", onViewportChange);
  }

  function cleanup() {
    blocker?.restore();
    motion?.dispose();
    viewport?.removeEventListener?.("resize", onViewportChange);
    document.removeEventListener("keydown", escape);
  }

  const openDrawer = () => {
    if (!open) setOpen(true);
  };

  return {
    toggle, closeButton, backdrop, open: openDrawer, isOpen: () => open, close, bind, cleanup,
    drag: () => motion.drag(open), resume: () => motion.resume(),
  };
}
