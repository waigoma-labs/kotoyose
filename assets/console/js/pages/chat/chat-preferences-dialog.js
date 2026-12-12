import { el } from "../../core/dom.js";
import { dialog } from "./project-dialog.js";
import { CONSOLE_OWNER } from "./history-model.js";
import { SEND_KEY } from "./enter-policy.js";

const SEND_KEY_CHOICES = [
  [SEND_KEY.AUTO, "Auto", "Enter sends unless the on-screen keyboard is open"],
  [SEND_KEY.ENTER, "Enter", "Enter sends, Shift+Enter adds a line"],
  [SEND_KEY.MOD_ENTER, "Ctrl+Enter", "Enter adds a line, Ctrl+Enter (Cmd+Enter) sends"],
];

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

function checkGroup(legend, entries, hint, note = null) {
  const boxes = entries.map(({ name, count, checked }) => {
    const input = el("input", { type: "checkbox", value: name, checked });
    input.checked = checked;
    return { input, row: el("label", { class: "chat-preferences-choice" }, input, el("span", {}, `${name} (${count})`)) };
  });
  const node = el("fieldset", { class: "chat-preferences-group" },
    el("legend", {}, legend),
    note && el("p", { class: "hint" }, note),
    boxes.length ? boxes.map(({ row }) => row) : el("p", { class: "hint" }, hint));
  return { node, values: () => boxes.filter(({ input }) => input.checked).map(({ input }) => input.value) };
}

// One <section> per topic so later settings (send key, default alias) can be appended.
export function openChatPreferencesDialog(root, {
  sessions = [], catalog, rules, sendKey = SEND_KEY.AUTO, defaultAlias = null, onSave, trigger,
}) {
  const owners = tally(sessions.flatMap((item) => Array.isArray(item.owners) ? item.owners : [])
    .filter((owner) => owner !== CONSOLE_OWNER));
  // The model rule only applies to conversations with no owner, so only those are counted.
  const models = tally(sessions.filter((item) => Array.isArray(item.owners) && item.owners.length === 0)
    .map((item) => item.model));
  const autoOwners = checkGroup("Automated owners", choices(owners, rules?.autoOwners ?? []),
    "No other owners in the loaded conversations.");
  const autoAliases = checkGroup("Automated models", choices(models, rules?.autoAliases ?? []),
    "No models in the loaded conversations.", "Applies to conversations with no owner.");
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

  // A saved name the catalog no longer has stays selectable, so saving never drops it without the owner choosing None.
  const aliasNames = (catalog?.aliases ?? []).map(({ name }) => name);
  const aliasSelect = el("select", { class: "input", "aria-label": "Default alias" },
    el("option", { value: "" }, "None"),
    aliasNames.map((name) => el("option", { value: name }, name)),
    defaultAlias && !aliasNames.includes(defaultAlias)
      ? el("option", { value: defaultAlias }, `${defaultAlias} (not available)`) : null);
  aliasSelect.value = defaultAlias ?? "";
  const newChats = el("section", { class: "stack chat-preferences-section", "aria-label": "New chats" },
    el("h3", {}, "New chats"),
    el("label", {}, "Default alias", aliasSelect),
    el("p", { class: "hint" }, "New chats start with this alias. With None, they start from your last choice."));

  const sendInputs = SEND_KEY_CHOICES.map(([value, label, hint]) => {
    const input = el("input", { type: "radio", name: "chat-send-key", value, checked: value === sendKey });
    input.checked = value === sendKey;
    return { input, row: el("label", { class: "chat-preferences-choice chat-send-key-choice" },
      input, el("span", {}, el("span", {}, label), el("span", { class: "hint" }, hint))) };
  });
  const sending = el("section", { class: "stack chat-preferences-section", "aria-label": "Send with" },
    el("h3", {}, "Send with"),
    el("div", { class: "chat-preferences-group", role: "radiogroup", "aria-label": "Send with" },
      sendInputs.map(({ row }) => row)));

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
        defaultAlias: aliasSelect.value || null,
        sendKey: sendInputs.find(({ input }) => input.checked)?.input.value ?? SEND_KEY.AUTO,
      });
      panel.close();
    },
  }, history, newChats, sending, el("div", { class: "inline-form" }, save, cancel));
  const panel = dialog("Preferences", trigger, form);
  panel.open(root);
  return panel.close;
}
