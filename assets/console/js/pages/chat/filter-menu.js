// The history filter: an icon button that opens a small menu of Mine / Automated / All, a Source group, and a link to the rules.
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

/**
 * @param {{ kinds: Array<[string, string]>, getKind: () => string, setKind: (kind: string) => void,
 *   sources: Array<[string, string]>, getSource: () => string, setSource: (source: string) => void,
 *   chooseRules: (opener: HTMLElement) => void, className?: string }} deps
 *   `kinds` and `sources` are [value, label] pairs (the first of each is the unfiltered default);
 *   `chooseRules` opens Preferences at the history section
 */
export function createFilterMenu({
  kinds, getKind, setKind, sources, getSource, setSource, chooseRules, className = "",
}) {
  const trigger = el("button", {
    type: "button", class: "chat-quiet-icon chat-filter-trigger", "aria-label": t("Filter"), title: t("Filter"),
    "aria-haspopup": "menu", "aria-expanded": "false",
  }, icon("filter"));
  const menu = el("div", { class: "chat-filter-menu-items", role: "menu", "aria-label": t("Filter"), hidden: true });
  const node = el("div", { class: `chat-filter-menu ${className}`.trim() }, trigger, menu);

  function close(restoreFocus = false) {
    menu.hidden = true;
    trigger.setAttribute("aria-expanded", "false");
    document.removeEventListener("pointerdown", outside, true);
    if (restoreFocus) trigger.focus();
  }
  function outside(event) {
    if (!node.contains(event.target)) close();
  }
  const itemButtons = () => Array.from(menu.querySelectorAll("button"));

  function open(index) {
    const choices = (pairs, current, choose) => pairs.map(([value, label]) => el("button", {
      type: "button", role: "menuitemradio", tabindex: "-1", class: "chat-selection-option",
      "aria-checked": String(value === current),
      onclick: () => {
        close(true);
        choose(value);
      },
    }, label));
    menu.replaceChildren(
      ...choices(kinds, getKind(), setKind),
      el("div", { class: "chat-menu-separator", role: "separator" }),
      el("div", { class: "chat-menu-heading", id: "chat-filter-source", role: "presentation" }, t("Source")),
      el("div", { role: "group", "aria-labelledby": "chat-filter-source" },
        ...choices(sources, getSource(), setSource)),
      el("div", { class: "chat-menu-separator", role: "separator" }),
      el("button", {
        type: "button", role: "menuitem", tabindex: "-1", class: "chat-selection-option",
        onclick: () => {
          close();
          chooseRules(trigger);
        },
      }, t("Choose automated runs…")));
    menu.hidden = false;
    trigger.setAttribute("aria-expanded", "true");
    document.addEventListener("pointerdown", outside, true);
    const buttons = itemButtons();
    (index < 0 ? buttons.at(-1) : buttons.find((b) => b.getAttribute("aria-checked") === "true") ?? buttons[0]).focus();
  }

  trigger.addEventListener("click", () => menu.hidden ? open(0) : close(true));
  trigger.addEventListener("keydown", (event) => {
    if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
    event.preventDefault();
    open(event.key === "ArrowDown" ? 0 : -1);
  });
  menu.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
      return;
    }
    if (event.key === "Tab") {
      close(true);
      return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const items = itemButtons();
    const index = items.indexOf(document.activeElement);
    const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
      : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
    items[next].focus();
  });
  node.addEventListener("focusout", (event) => {
    if (event.relatedTarget && !node.contains(event.relatedTarget)) close();
  });

  /** A small mint dot on the icon while the list is not the owner's own chats from every source. */
  function sync() {
    const kindFiltered = getKind() !== kinds[0][0];
    const sourceFiltered = getSource() !== sources[0][0];
    if (kindFiltered || sourceFiltered) trigger.setAttribute("data-filtered", "");
    else trigger.removeAttribute("data-filtered");
    const labels = [
      kindFiltered && kinds.find(([kind]) => kind === getKind())?.[1],
      sourceFiltered && sources.find(([source]) => source === getSource())?.[1],
    ].filter(Boolean);
    trigger.setAttribute("title", labels.length ? t`Filter: ${labels.join(" · ")}` : t("Filter"));
  }
  sync();
  return { node, sync, close };
}
