// The two-icon switch between the Console view and the Focus view (as Claude's top-left switch).
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const VIEWS = [
  { focus: false, icon: "console", label: t("Console view") },
  { focus: true, icon: "chat", label: t("Focus view") },
];

/**
 * One radiogroup with a radio per view. The page keeps two (sidebar top row in the focus view, header in the
 * console); each CSS-hidden one is kept in step by `sync`.
 * @param {{ isFocus: () => boolean, choose: (focus: boolean) => void, className?: string }} deps
 *   `choose` is told the view the owner picked (only when it differs from the current one)
 */
export function createViewSwitch({ isFocus, choose, className = "" }) {
  const radios = VIEWS.map((view) => el("button", {
    type: "button", role: "radio", class: "chat-view-radio", "data-view": view.focus ? "focus" : "console",
    "aria-label": view.label, title: view.label,
    onclick: () => { if (view.focus !== isFocus()) choose(view.focus); },
    onkeydown: (event) => {
      if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) return;
      event.preventDefault();
      choose(!isFocus());
    },
  }, icon(view.icon)));
  const node = el("div", { class: `chat-view-switch ${className}`.trim(), role: "radiogroup", "aria-label": t("View") }, radios);
  function sync() {
    VIEWS.forEach((view, i) => {
      const on = view.focus === isFocus();
      radios[i].setAttribute("aria-checked", String(on));
      radios[i].setAttribute("tabindex", on ? "0" : "-1");
    });
  }
  sync();
  return { node, sync, focusCurrent: () => radios[isFocus() ? 1 : 0].focus() };
}
