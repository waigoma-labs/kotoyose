// The icon at the top left of the desktop app that switches the window between the Console and this computer's
// Kotoyose Child. It is an icon only, by the owner's design: its name is for screen readers and never shows as text.
// Used by the Console (nav.js, the Chat sidebar) and by the Child's settings page.

import { el, svgEl } from "../core/dom.js";

const SWAP = "M7 4L3.5 7.5L7 11M4 7.5H17M17 13L20.5 16.5L17 20M20 16.5H7";

/**
 * @param {{ mark: Node, label: string, onSwitch: () => void }} options `mark` is the brand mark the button carries
 * @returns {HTMLButtonElement & { setBusy(busy: boolean): void, setFailed(reason: string|null): void }}
 */
export function desktopSwitch({ mark, label, onSwitch }) {
  const button = el("button", { type: "button", class: "desktop-switch", "aria-label": label }, mark,
    svgEl("svg", { class: "desktop-switch-arrows", viewBox: "0 0 24 24", "aria-hidden": "true", focusable: "false" },
      svgEl("path", { d: SWAP, fill: "none", stroke: "currentColor", "stroke-width": 2, "stroke-linecap": "round", "stroke-linejoin": "round" })));
  button.setBusy = (busy) => {
    button.classList.toggle("is-busy", busy);
    button.setAttribute("aria-busy", String(busy));
  };
  /** Marks the icon after a failure; the reason is read out, and shows on hover. */
  button.setFailed = (reason) => {
    button.classList.toggle("is-failed", Boolean(reason));
    button.setAttribute("aria-label", reason ? `${label} (${reason})` : label);
    if (reason) button.setAttribute("title", reason);
    else button.removeAttribute("title");
  };
  button.addEventListener("click", () => {
    if (button.getAttribute("aria-busy") !== "true") onSwitch();
  });
  return button;
}
