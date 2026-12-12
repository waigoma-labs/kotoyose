import { el } from "../../core/dom.js";
import { dialog } from "./project-dialog.js";
import { CONSOLE_OWNER } from "./history-model.js";

function tally(values) {
  const counts = new Map();
  for (const value of values) if (value) counts.set(value, (counts.get(value) ?? 0) + 1);
  return counts;
}

// Entries from the saved rules stay listed (count 0) so saving never drops a rule that is not loaded now.
function choices(counts, saved) {
  const names = [...new Set([...counts.keys(), ...saved])].sort();
  return names.map((name) => ({ name, count: counts.get(name) ?? 0, checked: saved.includes(name) }));
}

function checkGroup(legend, entries, hint) {
  const boxes = entries.map(({ name, count, checked }) => {
    const input = el("input", { type: "checkbox", value: name, checked });
    input.checked = checked;
    return { input, row: el("label", { class: "chat-preferences-choice" }, input, el("span", {}, `${name} (${count})`)) };
  });
  const node = el("fieldset", { class: "chat-preferences-group" },
    el("legend", {}, legend),
    boxes.length ? boxes.map(({ row }) => row) : el("p", { class: "hint" }, hint));
  return { node, values: () => boxes.filter(({ input }) => input.checked).map(({ input }) => input.value) };
}

// One <section> per topic so later settings (send key, default alias) can be appended.
export function openChatPreferencesDialog(root, { sessions = [], rules, onSave, trigger }) {
  const owners = tally(sessions.flatMap((item) => Array.isArray(item.owners) ? item.owners : [])
    .filter((owner) => owner !== CONSOLE_OWNER));
  const models = tally(sessions.map((item) => item.model));
  const autoOwners = checkGroup("Automated owners", choices(owners, rules?.autoOwners ?? []),
    "No other owners in the loaded conversations.");
  const autoAliases = checkGroup("Automated models", choices(models, rules?.autoAliases ?? []),
    "No models in the loaded conversations.");
  const labelFields = el("input", {
    class: "input", "aria-label": "Label fields", value: (rules?.labelFields ?? []).join(", "),
  });
  labelFields.value = (rules?.labelFields ?? []).join(", ");

  const history = el("section", { class: "stack chat-preferences-section", "aria-label": "History" },
    el("h3", {}, "History"),
    el("p", { class: "hint" },
      "Conversations started only by the owners or models you check are listed under Automated."),
    autoOwners.node, autoAliases.node,
    el("label", {}, "Label fields (comma separated)", labelFields),
    el("p", { class: "hint" }, "The first field found in a title is shown as its name, for example edition_label."));

  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const cancel = el("button", { class: "btn", type: "button", onclick: () => panel.close() }, "Cancel");
  const form = el("form", {
    class: "stack chat-preferences-form",
    onsubmit: (event) => {
      event.preventDefault();
      onSave({
        rules: {
          autoOwners: autoOwners.values(),
          autoAliases: autoAliases.values(),
          labelFields: labelFields.value.split(",").map((field) => field.trim()).filter(Boolean),
        },
      });
      panel.close();
    },
  }, history, el("div", { class: "inline-form" }, save, cancel));
  const panel = dialog("Preferences", trigger, form);
  panel.open(root);
  return panel.close;
}
