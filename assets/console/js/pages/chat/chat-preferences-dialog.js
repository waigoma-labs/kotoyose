import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { dialog } from "./project-dialog.js";
import { pushSettingsSection } from "./push-settings.js";
import { dialogActions, dialogBody, settingRow, settingSection } from "./settings-form.js";
import { CONSOLE_OWNER } from "./history-model.js";
import { SEND_KEY } from "./enter-policy.js";

const SEND_KEY_CHOICES = [
  [SEND_KEY.ENTER, t("Enter (Shift+Enter for a new line)")],
  [SEND_KEY.MOD_ENTER, t("Ctrl+Enter (Enter for a new line)")],
  [SEND_KEY.AUTO, t("Enter, except on phones (Auto)")],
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

// Late facets update the group in place: counts change without touching the boxes, and the boxes are only
// rebuilt when a name is new, keeping what the owner already ticked and the focused box.
function checkGroup(label, entries, hint) {
  let boxes = [];
  const node = el("div", { class: "chat-preferences-group", role: "group", "aria-label": label });
  const build = (list) => {
    const state = new Map(boxes.map(({ input }) => [input.value, input.checked]));
    const focused = boxes.find(({ input }) => input === document.activeElement)?.input.value;
    boxes = list.map(({ name, count, checked }) => {
      const on = state.has(name) ? state.get(name) : checked;
      const input = el("input", { type: "checkbox", value: name, checked: on });
      input.checked = on;
      const text = el("span", {}, `${name} (${count})`);
      return { input, text, row: el("label", { class: "chat-preferences-choice" }, input, text) };
    });
    node.replaceChildren(...(boxes.length ? boxes.map(({ row }) => row) : [el("p", { class: "hint" }, hint)]));
    if (focused) boxes.find(({ input }) => input.value === focused)?.input.focus();
  };
  build(entries);
  return {
    node,
    values: () => boxes.filter(({ input }) => input.checked).map(({ input }) => input.value),
    update(list) {
      const same = list.length === boxes.length && list.every(({ name }, i) => boxes[i].input.value === name);
      if (!same) return build(list);
      list.forEach(({ name, count }, i) => { boxes[i].text.textContent = `${name} (${count})`; });
    },
  };
}

/**
 * The chat settings sheet: rows of label + help on the left and a control on the right, in three sections.
 * `section: "history"` scrolls the sheet to History (the filter menu's "Choose automated runs…" opens it there).
 */
export function openChatPreferencesDialog(root, {
  sessions = [], facets, catalog, rules, sendKey = SEND_KEY.AUTO, defaultAlias = null, onSave, onClose, trigger, section = null,
}) {
  // Facets cover the whole history; without them (not arrived or failed) the loaded rows are tallied instead.
  const fromFacets = (entries) => new Map((entries ?? []).map(({ name, count }) => [name, count]));
  const countsFor = (source) => {
    const owners = source ? fromFacets(source.owners)
      : tally(sessions.flatMap((item) => Array.isArray(item.owners) ? item.owners : []));
    owners.delete(CONSOLE_OWNER);
    // The model rule only applies to conversations with no owner, so only those are counted.
    const models = source ? fromFacets(source.models)
      : tally(sessions.filter((item) => Array.isArray(item.owners) && item.owners.length === 0).map((item) => item.model));
    return { owners, models };
  };
  const initial = countsFor(facets);
  const autoOwners = checkGroup(t("Chat sources"), choices(initial.owners, rules?.autoOwners ?? []), t("No other sources yet."));
  const autoAliases = checkGroup(t("Models without a source"), choices(initial.models, rules?.autoAliases ?? []),
    t("No models without a source yet."));
  const labelFields = el("input", {
    class: "input", "aria-label": t("Name automated chats by"), placeholder: "edition_label", value: (rules?.labelFields ?? []).join(", "),
  });
  labelFields.value = (rules?.labelFields ?? []).join(", ");

  // A saved name the catalog no longer has stays selectable, so saving never drops it without the owner choosing the default.
  const aliasNames = (catalog?.aliases ?? []).map(({ name }) => name);
  const aliasSelect = el("select", { class: "input", "aria-label": t("Start new chats with") },
    el("option", { value: "" }, t("Last used model")),
    aliasNames.map((name) => el("option", { value: name }, name)),
    defaultAlias && !aliasNames.includes(defaultAlias)
      ? el("option", { value: defaultAlias }, t`${defaultAlias} (not available)`) : null);
  aliasSelect.value = defaultAlias ?? "";
  const newChats = settingSection(t("New chats"), [settingRow({
    label: t("Start new chats with"), field: aliasSelect, control: aliasSelect,
    help: t("Pick an alias to always start with the same model, folder and approval."),
  })]);

  const sendSelect = el("select", { class: "input", "aria-label": t("Send message with") },
    SEND_KEY_CHOICES.map(([value, label]) => el("option", { value }, label)));
  sendSelect.value = SEND_KEY_CHOICES.some(([value]) => value === sendKey) ? sendKey : SEND_KEY.AUTO;
  const typing = settingSection(t("Typing"), [settingRow({ label: t("Send message with"), field: sendSelect, control: sendSelect })]);

  const history = settingSection(t("History"), [
    settingRow({ label: t("Chat sources"), control: autoOwners.node }),
    settingRow({ label: t("Models without a source"), control: autoAliases.node }),
    settingRow({
      label: t("Name automated chats by"), field: labelFields, control: labelFields,
      help: t("For JSON titles, show this field instead, e.g. edition_label."),
    }),
  ], { help: t("Chats started by the sources you check go to Automated, so Mine shows only yours.") });

  const save = el("button", { class: "btn btn-primary", type: "submit" }, t("Save"));
  const cancel = el("button", { class: "btn btn-ghost", type: "button", onclick: () => panel.close() }, t("Cancel"));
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
  // Its buttons act at once; Save and Cancel do not cover them. The desktop app gets none.
  }, dialogBody(newChats, typing, pushSettingsSection(), history), dialogActions({ save, cancel }));
  const panel = dialog(t("Chat settings"), trigger, form, { className: "chat-settings-dialog", onClose });
  panel.open(root);
  if (section === "history") {
    // showModal focused the first field; move to History's own so Tab continues from there.
    history.scrollIntoView?.({ block: "start" });
    openingFocus(history.querySelector("input"))?.focus();
  }
  const close = () => panel.close();
  close.setFacets = (late) => {
    const counts = countsFor(late);
    // Saved rules and anything ticked meanwhile stay listed even when the history has none of them.
    const keep = (saved, group) => [...new Set([...(saved ?? []), ...group.values()])];
    autoOwners.update(choices(counts.owners, keep(rules?.autoOwners, autoOwners)));
    autoAliases.update(choices(counts.models, keep(rules?.autoAliases, autoAliases)));
  };
  return close;
}
