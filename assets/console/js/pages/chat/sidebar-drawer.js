import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";

export function createSidebarDrawer() {
  let sidebar;
  let search;
  let open = false;
  const background = [];
  const viewport = globalThis.window;

  function blockBackground() {
    for (let node = sidebar; node !== document.body && node.parentElement; node = node.parentElement) {
      for (const sibling of node.parentElement.children) {
        if (sibling === node || sibling === backdrop || sibling.inert) continue;
        sibling.inert = true;
        background.push(sibling);
      }
    }
  }

  function restoreBackground() {
    for (const node of background.splice(0)) node.inert = false;
  }

  function onViewportChange() {
    if (open && viewport.getComputedStyle(toggle).display === "none") setOpen(false, false);
  }

  const toggle = el("button", {
    class: "btn btn-sm chat-drawer-toggle", type: "button", title: "Chats",
    "aria-controls": "chat-sidebar", "aria-expanded": "false", "aria-label": "Chats",
    onclick: () => open ? close() : setOpen(true),
  }, el("span", { class: "fx-icon" }, icon("panel-left")), el("span", { class: "fx-hide" }, "Chats"));
  const closeButton = el("button", {
    class: "btn btn-sm chat-drawer-toggle chat-drawer-close", type: "button", title: "Close chats",
    "aria-label": "Close chats", onclick: close,
  }, el("span", { class: "fx-icon" }, icon("close")), el("span", { class: "fx-hide" }, "Close chats"));
  const backdrop = el("div", {
    class: "chat-drawer-backdrop", hidden: true, "aria-hidden": "true", onclick: close,
  });

  function setOpen(next, restoreFocus = true) {
    open = next;
    if (open) sidebar.setAttribute("data-drawer-open", "");
    else sidebar.removeAttribute("data-drawer-open");
    backdrop.hidden = !open;
    toggle.setAttribute("aria-expanded", String(open));
    if (open) {
      search.focus();
      blockBackground();
    } else {
      restoreBackground();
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
    document.addEventListener("keydown", escape);
    viewport?.addEventListener?.("resize", onViewportChange);
  }

  function cleanup() {
    restoreBackground();
    viewport?.removeEventListener?.("resize", onViewportChange);
    document.removeEventListener("keydown", escape);
  }

  return { toggle, closeButton, backdrop, close, bind, cleanup };
}
