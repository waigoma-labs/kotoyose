// Secrets: the add / replace / move form, shown in a side peek.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { errorLine } from "../../components/states.js";
import { field, fieldGroup, secretInput, textInput } from "../../components/form.js";
import { tagChips } from "../../components/tags-field.js";
import { closePeek, createDirtyTracker, openPeek } from "../../components/peek.js";
import { openingFocus } from "../../core/touch.js";

/**
 * @param {object} options
 * @param {string} options.title peek title
 * @param {string} [options.subtitle]
 * @param {string} [options.name] prefilled name
 * @param {string} [options.purpose] prefilled note
 * @param {string|null} [options.keyId] master key id, shown under the form
 * @param {{ error: string|null }} [options.tags] given: the form also asks for tags
 * @param {string[]} [options.suggestions] tags offered while typing
 * @param {() => Promise<void>} options.refresh re-renders the page after a save
 */
export function openSecretPeek({ title, subtitle = null, name = "", purpose = "", keyId = null, tags = null, suggestions = [], refresh }) {
  const tracker = createDirtyTracker();
  const nameInput = textInput(name, {
    placeholder: "provider-api-key", autocomplete: "off", required: true, "aria-label": "Name",
  }, { mono: false });
  const purposeInput = textInput(purpose, {
    placeholder: "Optional", "aria-label": "Note",
  }, { mono: false });
  const valueInput = secretInput({ placeholder: "Paste the value", required: true, "aria-label": "Value" });
  const tagList = tags ? tagChips("secret", null, [], { error: tags.error, suggestions, onCommit: () => tracker.markDirty() }) : null;
  const status = errorLine("");
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");

  const submit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    status.textContent = "";
    const secretName = nameInput.value.trim();
    const value = valueInput.value;
    if (!secretName) {
      status.textContent = "Enter a name.";
      return;
    }
    if (!value) {
      status.textContent = "Paste the value.";
      return;
    }
    save.disabled = true;
    try {
      await api.putSecret(secretName, value, purposeInput.value.trim());
      await tagList?.save(secretName);
      valueInput.value = "";
      tracker.markClean();
      closePeek({ force: true, skipOnClose: true });
      await refresh();
    } catch (failure) {
      status.textContent = failure.message;
      save.disabled = false;
    }
  };

  const form = el("form", { class: "form", onsubmit: submit },
    field("Name", nameInput),
    field("Note", purposeInput),
    tagList ? fieldGroup("Tags", tagList.node) : null,
    field("Value", valueInput, {
      hint: el("span", { class: "hint" }, "Encrypted before it is saved, and never shown again."),
    }),
    status,
    el("div", { class: "form-actions" },
      el("span", { class: "hint" }, keyId ? `Encrypted with key ${keyId}` : null),
      el("div", { class: "form-actions-end" }, save)));
  tracker.attach(form);

  openPeek({ title, subtitle, body: form, isDirty: tracker.isDirty });
  // On touch the panel keeps the focus openPeek() gave it.
  openingFocus(name ? valueInput : nameInput)?.focus();
}
