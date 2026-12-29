// モデルの選択画面の中身: 検索・一覧・行の横パネル (Effort / Connection)・"Manage models"。
// 何を選べて、選んだときに何をするかは呼び出し側が渡す。composer とサイドチャットが共有する。
import { menuFooter, menuGroup, menuRow, searchField } from "./selection-menu.js";
import { modelList } from "./model-list.js";
import { effortLabel } from "../../components/model-label.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const AUTH_LABELS = { subscription: t("Subscription"), api_key: t("API key") };

/** The groups of a row's side panel. A setting with nothing to choose is left out. */
function settingGroups({ efforts, effort, onEffort, connections, connection, onConnection }) {
  const efforting = efforts.map((value) => ({ value, label: value ? effortLabel(value) : t("Default") }));
  // Only a real choice is offered: two or more connections.
  const connecting = connections.length > 1 ? connections.map(({ name, auth, disabled }) => ({
    value: name, label: AUTH_LABELS[auth] ? `${AUTH_LABELS[auth]} · ${name}` : name, reason: disabled,
  })) : [];
  return [[t("Effort"), efforting, effort, onEffort], [t("Connection"), connecting, connection, onConnection]]
    .filter(([, choices]) => choices.length);
}

/**
 * @param {{ attachSide: Function, close: () => void }} ui what selection-popup.js gives a popup
 * @param {object} options `groups`, `memory`, `isCurrent` and `trailing` are `modelList`'s
 * @param {(model: object) => { detail?: string|null, title: string }} options.describe one row's muted text and title
 * @param {(ref: string) => object} options.settings `{ efforts, effort, onEffort, connections, connection,
 *   onConnection }`; an effort of null is "Default", a connection's `disabled` says why it cannot be chosen
 * @param {(ref: string) => void} options.onSelect
 * @param {Node|false|null} [options.above] a note above the list
 * @param {Node|false|null} [options.below] a note below it
 * @returns what a popup's `build` returns
 */
export function modelMenu(ui, { groups, memory, isCurrent, describe, settings, onSelect, trailing, above, below }) {
  const search = searchField(t("Search models"));

  const settingsPanel = (name, label) => () => ({
    label: t`${label} settings`,
    content: el("div", { class: "chat-menu-list" }, settingGroups(settings(name)).map(([title, choices, current, choose]) =>
      menuGroup(title, choices.map(({ value, label: choice, reason }) => menuRow({
        label: choice, detail: reason, title: reason ?? choice, disabled: Boolean(reason), checked: value === current,
        onSelect: () => choose(value),
      }).node), { radio: true }))),
  });

  function row(model) {
    const { name, label, disabled } = model;
    const menu = menuRow({
      label, ...describe(model), disabled, checked: isCurrent(model), onSelect: () => onSelect(name),
    });
    if (!disabled && settingGroups(settings(name)).length) ui.attachSide(menu, settingsPanel(name, label), t`${label} settings`);
    return menu.node;
  }

  const { list, reveal } = modelList({ search: search.input, groups, row, isCurrent, memory, trailing });
  return { initialFocus: search.input, reveal, content: [
    search.node, above, list, below,
    menuFooter({ label: t("+ Add an AI tool"), href: "#/start", onSelect: () => ui.close() }),
    menuFooter({ label: t("Manage models"), href: "#/models", onSelect: () => ui.close() }),
  ] };
}
