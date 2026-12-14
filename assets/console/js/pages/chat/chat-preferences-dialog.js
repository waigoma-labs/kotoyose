import { el } from "../../core/dom.js";
import { dialog } from "./project-dialog.js";
import { dialogActions, dialogBody, settingRow, settingSection } from "./settings-form.js";
import { CONSOLE_OWNER } from "./history-model.js";
import { SEND_KEY } from "./enter-policy.js";

const SEND_KEY_CHOICES = [
  [SEND_KEY.ENTER, "Enter (Shift+Enter for a new line)"],
  [SEND_KEY.MOD_ENTER, "Ctrl+Enter (Enter for a new line)"],
  [SEND_KEY.AUTO, "Enter, except on phones (Auto)"],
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

function checkGroup(label, entries, hint) {
  const boxes = entries.map(({ name, count, checked }) => {
    const input = el("input", { type: "checkbox", value: name, checked });
    input.checked = checked;
    return { input, row: el("label", { class: "chat-preferences-choice" }, input, el("span", {}, `${name} (${count})`)) };
  });
  const node = el("div", { class: "chat-preferences-group", role: "group", "aria-label": label },
    boxes.length ? boxes.map(({ row }) => row) : el("p", { class: "hint" }, hint));
  return { node, values: () => boxes.filter(({ input }) => input.checked).map(({ input }) => input.value) };
}

/**
 * The chat settings sheet: rows of label + help on the left and a control on the right, in three sections.
 * `section: "history"` scrolls the sheet to History (the filter menu's "Choose automated runs…" opens it there).
 */
export function openChatPreferencesDialog(root, {
  sessions = [], facets, catalog, rules, sendKey = SEND_KEY.AUTO, defaultAlias = null, onSave, trigger, section = null,
}) {
  // Facets cover the whole history; without them (request failed) the loaded rows are tallied instead.
  const fromFacets = (entries) => new Map((entries ?? []).map(({ name, count }) => [name, count]));
  const owners = facets ? fromFacets(facets.owners) : tally(sessions.flatMap((item) => Array.isArray(item.owners) ? item.owners : []));
  owners.delete(CONSOLE_OWNER);
  // The model rule only applies to conversations with no owner, so only those are counted.
  const models = facets ? fromFacets(facets.models) : tally(sessions.filter((item) => Array.isArray(item.owners) && item.owners.length === 0)
    .map((item) => item.model));
  const autoOwners = checkGroup("Sources", choices(owners, rules?.autoOwners ?? []),
    "No other sources yet.");
  const autoAliases = checkGroup("Models without a source", choices(models, rules?.autoAliases ?? []),
    "No models without a source yet.");
  const labelFields = el("input", {
    class: "input", "aria-label": "Name automated chats by", placeholder: "edition_label", value: (rules?.labelFields ?? []).join(", "),
  });
  labelFields.value = (rules?.labelFields ?? []).join(", ");

  // A saved name the catalog no longer has stays selectable, so saving never drops it without the owner choosing the default.
  const aliasNames = (catalog?.aliases ?? []).map(({ name }) => name);
  const aliasSelect = el("select", { class: "input", "aria-label": "Start new chats with" },
    el("option", { value: "" }, "Last used model"),
    aliasNames.map((name) => el("option", { value: name }, name)),
    defaultAlias && !aliasNames.includes(defaultAlias)
      ? el("option", { value: defaultAlias }, `${defaultAlias} (not available)`) : null);
  aliasSelect.value = defaultAlias ?? "";
  const newChats = settingSection("New chats", [settingRow({
    label: "Start new chats with", field: aliasSelect, control: aliasSelect,
    help: "Pick an alias to always start with the same model, folder and approval.",
  })]);

  const sendSelect = el("select", { class: "input", "aria-label": "Send message with" },
    SEND_KEY_CHOICES.map(([value, label]) => el("option", { value }, label)));
  sendSelect.value = SEND_KEY_CHOICES.some(([value]) => value === sendKey) ? sendKey : SEND_KEY.AUTO;
  const typing = settingSection("Typing", [settingRow({ label: "Send message with", field: sendSelect, control: sendSelect })]);

  const history = settingSection("History", [
    settingRow({ label: "Sources", control: autoOwners.node }),
    settingRow({ label: "Models without a source", control: autoAliases.node }),
    settingRow({
      label: "Name automated chats by", field: labelFields, control: labelFields,
      help: "For JSON titles, show this field instead, e.g. edition_label.",
    }),
  ], { help: "Chats started by the sources you check go to Automated, so Mine shows only yours." });

  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const cancel = el("button", { class: "btn btn-ghost", type: "button", onclick: () => panel.close() }, "Cancel");
  const form = el("form", {
    class: "chat-settings-form",
    onsubmit: (event) => {
      event.preventDefault();
      onSave({
        rules: {
          autoOwners: autoOwners.values(),
          autoAliases: autoAliases.values(),
          labelFields: labelFields.value.split(",").map((field) => field.trim()).filter(Boolean),
        },
        defaultAlias: aliasSelect.value || null,
        sendKey: sendSelect.value || SEND_KEY.AUTO,
      });
      panel.close();
    },
  }, dialogBody(newChats, typing, history), dialogActions({ save, cancel }));
  const panel = dialog("Chat settings", trigger, form, { className: "chat-settings-dialog" });
  panel.open(root);
  if (section === "history") {
    // showModal focused the first field; move to History's own so Tab continues from there.
    history.scrollIntoView?.({ block: "start" });
    history.querySelector("input")?.focus();
  }
  return panel.close;
}
