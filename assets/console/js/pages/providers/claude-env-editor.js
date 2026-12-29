// Claude Code に渡す追加の環境変数の編集欄。キーは許可リストから選ぶ。
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { selectInput, setSelectChoices, textInput } from "../../components/form.js";

export function claudeEnvEditor({ rows = [], allowlist: initial = [] }) {
  let allowlist = initial;
  const state = [];
  const list = el("div", { class: "stack key-rows" });
  const changed = () => list.dispatchEvent(new Event("input", { bubbles: true }));
  const make = ({ key, value }) => ({
    key: selectInput(key || allowlist[0] || "", allowlist, { "aria-label": t("Environment variable name") }),
    value: textInput(value, { "aria-label": t("Environment variable value"), placeholder: t("Value") }),
  });
  function draw() {
    list.replaceChildren(...state.map((row, index) => {
      row.key.setAttribute("aria-label", t`Variable ${index + 1} name`);
      row.value.setAttribute("aria-label", t`Variable ${index + 1} value`);
      return el("div", { class: "env-row" },
      row.key, row.value,
      el("button", { type: "button", class: "btn btn-sm", "aria-label": t`Remove variable ${index + 1}`,
        onclick: () => { state.splice(index, 1); draw(); changed(); } }, t("Remove")));
    }));
  }
  const setRows = (next) => {
    state.splice(0, state.length, ...next.map(make));
    draw();
  };
  setRows(rows);
  const add = el("button", { type: "button", class: "btn btn-sm", disabled: allowlist.length === 0, onclick: () => {
    const used = new Set(state.map((row) => row.key.value));
    state.push(make({ key: allowlist.find((name) => !used.has(name)) || allowlist[0], value: "" }));
    draw();
    changed();
    state.at(-1).value.focus();
  } }, t("Add variable"));
  return {
    node: el("div", { class: "stack", role: "group", "aria-label": t("Claude Code environment") }, list, add,
      el("p", { class: "hint" }, t("Extra variables for the Claude Code process, such as model names and timeouts. Values are stored in the config as text."))),
    read: () => state.map((row) => ({ key: row.key.value, value: row.value.value })),
    setRows,
    // 許可リストは非同期に届く。届いたら選択肢を差し替え、今の値は残す。
    setAllowlist(next) {
      allowlist = next;
      add.disabled = next.length === 0;
      for (const row of state) setSelectChoices(row.key, next);
    },
  };
}
