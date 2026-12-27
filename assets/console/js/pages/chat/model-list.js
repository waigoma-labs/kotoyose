// The foldable list of models: each provider (and Combos) behind its name, a family's older models behind "Older",
// all of it filtered by the search box. The composer's model popup and the forms' model select draw it from here.
import { emptyLine } from "./selection-menu.js";
import { COMBOS_GROUP, providerLabel } from "./selection/selection-model.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

/**
 * The list under `search`, redrawn as its text changes.
 * @param {object} options
 * @param {HTMLInputElement} options.search
 * @param {() => Array<{provider: string, models: object[]}>} options.groups what `modelGroups` gives
 * @param {(model: object) => Node} options.row one model's row
 * @param {(model: object) => boolean} options.isCurrent whether the model is the current choice
 * @param {{ get(id: string): string|null, remember(id: string, state: string): void }} options.memory the groups
 *   left "open" or "closed" by hand
 * @param {(matches: (...values: string[]) => boolean) => Node[]} [options.leading] rows above the providers
 * @param {(matches: (...values: string[]) => boolean, group: Function) => Array<Node|null>} [options.trailing] groups
 *   below them; `group` folds one the way a provider's is folded
 * @returns {{ list: HTMLElement, reveal: () => void }} `reveal` brings the checked row into sight
 */
export function modelList({ search, groups, row, isCurrent, memory, leading = () => [], trailing = () => [] }) {
  const list = el("div", { class: "chat-menu-list chat-model-list", role: "radiogroup", "aria-label": t("Models") });
  const typed = () => search.value.trim().toLowerCase();
  const refocus = (name, value) => Array.from(list.querySelectorAll("button"))
    .find((node) => node.getAttribute(name) === value)?.focus();

  // Per provider, what the person chose by hand while this list is open (it is gone when the list closes).
  const olderChoice = new Map();
  const olderOpen = (provider, older, query) => query !== "" || (olderChoice.get(provider) ?? older.some(isCurrent));
  // The older models of a provider that match nothing in particular: only their selection matters for the default.
  const olderRows = (provider) => (groups().find((group) => group.provider === provider)?.models ?? [])
    .filter((item) => item.older);
  function olderToggle(provider, open) {
    return el("button", {
      type: "button", class: "chat-menu-older", "data-menu-item": "", "data-older": provider,
      "aria-expanded": String(open),
      onclick: () => {
        const query = typed();
        // 検索中は一致が見えるよう常に開いている。そのときの操作は選択として覚えない。
        if (query === "") olderChoice.set(provider, !olderOpen(provider, olderRows(provider), query));
        render();
        // The rows are rebuilt: keep the keyboard on the toggle that was used.
        refocus("data-older", provider);
      },
    }, el("span", { class: "chat-menu-older-label" }, t("Older")), icon("chevron-right", { size: 12 }));
  }

  /**
   * One foldable group: a toggle with the number of rows, and the rows one step in while it is open. A search opens
   * every group with a match; otherwise the person's last choice counts, then `openByDefault`. A closed group that
   * holds the current choice names it, so the choice is never out of sight.
   */
  function foldingGroup({ id, title, count, rows, openByDefault, current }, query) {
    if (!count) return null;
    const saved = memory.get(id);
    const open = query !== "" || (saved ? saved === "open" : openByDefault);
    const toggle = el("button", {
      type: "button", class: "chat-selection-group chat-menu-fold", "data-menu-item": "", "data-group": id,
      "aria-expanded": String(open),
      onclick: () => {
        // As with Older: a search keeps every group open, and a click during it is not remembered.
        if (typed() === "") memory.remember(id, open ? "closed" : "open");
        render();
        refocus("data-group", id);
      },
    }, icon("chevron-right", { size: 12 }), el("span", { class: "chat-menu-fold-label" }, title),
    !open && current ? el("span", { class: "chat-menu-fold-current" }, current) : null,
    el("span", { class: "chat-menu-fold-count" }, String(count)));
    return el("div", { class: "chat-menu-group" }, toggle,
      open ? el("div", { class: "chat-menu-items" }, rows().filter(Boolean)) : null);
  }

  function render() {
    const query = typed();
    const matches = (...values) => values.some((value) => value?.toLowerCase().includes(query));
    const providers = groups();
    const models = providers.map(({ provider, models: items }) => {
      const shown = items.filter(({ name, label }) => matches(name, label, provider));
      const latest = shown.filter((item) => !item.older);
      const older = shown.filter((item) => item.older);
      // Older models of a family sit behind a small toggle under the current ones (closed unless a search, or the
      // chosen model, needs them). A family with only older models shows them plainly.
      const rows = () => {
        if (!latest.length) return older.map(row);
        const open = olderOpen(provider, older, query);
        return [
          ...latest.map(row),
          older.length ? olderToggle(provider, open) : null,
          // Indented under the toggle so they read as part of this provider, not a group of their own.
          open && older.length ? el("div", { class: "chat-menu-older-rows" }, older.map(row)) : null,
        ];
      };
      const current = items.find(isCurrent)?.label;
      return foldingGroup({
        id: provider, title: providerLabel(provider), count: shown.length, rows, current,
        // Combos, like Saved, are the person's own short list: only the providers' catalogs start closed.
        openByDefault: Boolean(current) || providers.length === 1 || provider === COMBOS_GROUP,
      }, query);
    });
    const nodes = [...leading(matches), ...models, ...trailing(matches, (group) => foldingGroup(group, query))]
      .filter(Boolean);
    list.replaceChildren(...(nodes.length ? nodes : [emptyLine(t("No matches"))]));
  }
  search.addEventListener("input", render);
  render();

  /** Brings the chosen row to the middle of the list, so it is in sight without scrolling. */
  const reveal = () => {
    const chosen = Array.from(list.querySelectorAll("button")).find((node) => node.getAttribute("aria-checked") === "true");
    if (!chosen?.getBoundingClientRect || !list.getBoundingClientRect) return;
    const rowBox = chosen.getBoundingClientRect();
    const listBox = list.getBoundingClientRect();
    list.scrollTop += rowBox.top - listBox.top - (list.clientHeight - rowBox.height) / 2;
  };
  return { list, reveal };
}
