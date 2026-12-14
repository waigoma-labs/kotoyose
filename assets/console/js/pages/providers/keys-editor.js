// 複数キーの編集欄: 行の追加・削除・並べ替え。各行は名前と Secret (または環境変数名)。
import { el } from "../../core/dom.js";
import { selectInput, textInput } from "../../components/form.js";
import { secretOptions, staleReferenceLabel } from "./keys-model.js";

const ENV_CHOICE = { value: "", label: "Environment variable…" };

export function keysEditor({ rows = [], secrets = [] }) {
  const state = [];
  const list = el("div", { class: "stack key-rows" });
  const changed = () => list.dispatchEvent(new Event("input", { bubbles: true }));
  const choices = (reference) => [...secretOptions(secrets, [reference]), ENV_CHOICE];

  function make(row) {
    const name = textInput(row.name, { "aria-label": "Key name", placeholder: "Key name" });
    const secret = selectInput(row.secret || "", choices(row.secret), { "aria-label": "Key secret" }, { staleLabel: staleReferenceLabel });
    const env = textInput(row.env, { "aria-label": "Key environment variable", placeholder: "API_KEY_ENV_NAME" });
    const syncEnv = () => { env.hidden = Boolean(secret.value); };
    secret.addEventListener("change", syncEnv);
    syncEnv();
    return { name, secret, env };
  }
  function draw() {
    list.replaceChildren(...state.map((row, index) => {
      const move = (offset) => {
        const next = index + offset;
        [state[index], state[next]] = [state[next], state[index]];
        draw();
        changed();
      };
      for (const [control, name] of [[row.name, "name"], [row.secret, "secret"], [row.env, "environment variable"]]) {
        control.setAttribute("aria-label", `Key ${index + 1} ${name}`);
      }
      const button = (label, props) => el("button", { type: "button", class: "btn btn-sm", ...props }, label);
      return el("div", { class: "key-row" },
        row.name, row.secret, row.env,
        el("div", { class: "ordered-moves" },
          button("↑", { disabled: index === 0, "aria-label": `Move key ${index + 1} up`, onclick: () => move(-1) }),
          button("↓", { disabled: index === state.length - 1, "aria-label": `Move key ${index + 1} down`, onclick: () => move(1) }),
          button("Remove", { "aria-label": `Remove key ${index + 1}`, onclick: () => { state.splice(index, 1); draw(); changed(); } })));
    }));
  }
  const setRows = (next) => {
    state.splice(0, state.length, ...next.map(make));
    draw();
  };
  setRows(rows);
  const add = el("button", { type: "button", class: "btn btn-sm", onclick: () => {
    state.push(make({ name: "", secret: secrets.find(({ set }) => set !== false)?.name ?? "", env: "" }));
    draw();
    changed();
    state.at(-1).name.focus();
  } }, "Add key");
  return {
    node: el("div", { class: "stack", role: "group", "aria-label": "Keys" }, list, add,
      el("p", { class: "hint" }, "Tried top to bottom. A key that is rate limited or rejected is skipped for a while.")),
    read: () => state.map((row) => ({ name: row.name.value, secret: row.secret.value, env: row.env.value })),
    setRows,
  };
}
