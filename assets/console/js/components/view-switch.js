// The two-icon switch between the Console and the Chat (as Claude's top-left switch).
import { icon } from "./icons.js";
import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";

/**
 * One radiogroup with a radio per view.
 * @param {{ views: { id: string, icon: string, label: string }[], current: () => string, choose: (id: string) => void }} deps
 *   `choose` is told the view the owner picked (only when it differs from the current one)
 */
export function createViewSwitch({ views, current, choose }) {
  const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 };
  const at = () => views.findIndex(({ id }) => id === current());
  const radios = views.map((view) => el("button", {
    type: "button", role: "radio", class: "view-radio", "data-view": view.id, "aria-label": view.label, title: view.label,
    onclick: () => { if (view.id !== current()) choose(view.id); },
    onkeydown: (event) => {
      if (!step[event.key]) return;
      event.preventDefault();
      choose(views[(at() + step[event.key] + views.length) % views.length].id);
    },
  }, icon(view.icon)));
  const node = el("div", { class: "view-switch", role: "radiogroup", "aria-label": t("View") }, radios);
  function sync() {
    views.forEach((view, i) => {
      const on = view.id === current();
      radios[i].setAttribute("aria-checked", String(on));
      radios[i].setAttribute("tabindex", on ? "0" : "-1");
    });
  }
  sync();
  return { node, sync, focusCurrent: () => radios[at()].focus() };
}
