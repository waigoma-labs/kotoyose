// The app name at the top left of the desktop app, as a menu that switches the window between the Console and this
// computer's Kotoyose Child: the mark, the name and a chevron. Nothing in it says "start": choosing the Child starts it when needed.
// Used by the Console (nav.js) and by the Child's settings page.

import { el, svgEl } from "../core/dom.js";

const drawing = (className, d) => svgEl("svg", { class: className, viewBox: "0 0 24 24", "aria-hidden": "true", focusable: "false" },
  svgEl("path", { d, fill: "none", stroke: "currentColor", "stroke-width": 2, "stroke-linecap": "round", "stroke-linejoin": "round" }));
const OPEN = "M6 9.5l6 6 6-6"; // the "chevron-down" of icons.js, which the Child does not ship
const CHECK = "M5 12.5l4.5 4.5L19 7.5";
const MENU_ID = "desktop-switch-menu";

/**
 * @param {{ mark: Node, name: string, label: string, apps: { name: string, current?: boolean, onSelect?: () => void }[] }} options
 *   `mark` and `name` are what the header shows, `label` names the menu, `apps` are its choices
 * @returns {HTMLElement & { setBusy(busy: boolean): void, setFailed(reason: string|null): void }}
 */
export function desktopSwitch({ mark, name, label, apps }) {
  const trigger = el("button", {
    type: "button", class: "desktop-switch-trigger", "aria-expanded": "false", "aria-controls": MENU_ID,
    onclick: () => {
      if (trigger.getAttribute("aria-busy") !== "true") setOpen(menu.hidden);
    },
  }, mark, el("span", { class: "desktop-switch-name" }, name), drawing("desktop-switch-open", OPEN));
  const failure = el("p", { class: "desktop-switch-failure", role: "alert", hidden: true });
  const menu = el("div", { class: "desktop-switch-menu", id: MENU_ID, role: "group", "aria-label": label, hidden: true },
    apps.map((app) => el("button", {
      type: "button", class: "nav-link desktop-switch-app", "aria-current": app.current ? "true" : null,
      onclick: () => {
        trigger.focus();
        setOpen(false);
        if (!app.current) app.onSelect();
      },
    }, el("span", {}, app.name), app.current ? drawing("desktop-switch-check", CHECK) : null)),
    failure);
  const node = el("div", {
    class: "desktop-switch",
    onfocusout: (event) => {
      if (event.relatedTarget && !node.contains(event.relatedTarget)) setOpen(false);
    },
  }, trigger, menu);

  function outside(event) {
    if (!node.contains(event.target)) setOpen(false);
  }
  function escape(event) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    trigger.focus();
    setOpen(false);
  }
  function setOpen(open) {
    if (menu.hidden === !open) return;
    menu.hidden = !open;
    trigger.setAttribute("aria-expanded", String(open));
    const listen = open ? "addEventListener" : "removeEventListener";
    document[listen]("click", outside, true);
    document[listen]("keydown", escape, true);
  }

  node.setBusy = (busy) => {
    node.classList.toggle("is-busy", busy);
    trigger.setAttribute("aria-busy", String(busy));
  };
  /** Opens the menu again with the reason the switch failed; null clears it. */
  node.setFailed = (reason) => {
    failure.textContent = reason || "";
    failure.hidden = !reason;
    if (reason) setOpen(true);
  };
  return node;
}
