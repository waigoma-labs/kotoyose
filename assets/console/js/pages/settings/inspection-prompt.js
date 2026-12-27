// What the AI check of a source is told: the language it answers in, the instructions the user can change, and the fixed
// text around them, so that nothing sent to the model is hidden.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { selectInput, textArea } from "../../components/form.js";
import { fold } from "../../components/setting-row.js";

const LANGUAGES = [{ value: "en", label: "English" }, { value: "ja", label: "日本語 (Japanese)" }];

/** @param {(patch: object) => Promise<void>} save */
export function inspectionPrompt(save) {
  let prompt = null;
  const language = selectInput("en", LANGUAGES, { "aria-label": t("Answer in") });
  language.addEventListener("change", () => save({ language: language.value }));

  const [before, mine, after] = ["prompt-fixed", null, "prompt-fixed"].map((name) => el("span", { class: name }));
  const instructions = textArea("", { "aria-label": t("Your instructions"), rows: 8 }, { mono: false });
  const saveButton = el("button", { class: "btn btn-primary", type: "button", onclick: () => save({ instructions: instructions.value }) }, t("Save"));
  const undo = el("button", { class: "btn btn-quiet", type: "button", onclick: () => { instructions.value = prompt.instructions; syncButtons(); } }, t("Undo"));
  // Empty instructions mean the default ones.
  const reset = el("button", { class: "btn", type: "button", onclick: () => save({ instructions: "" }) }, t("Use default"));
  const syncButtons = () => {
    const changed = instructions.value.trim() !== prompt.instructions;
    saveButton.hidden = !changed;
    saveButton.disabled = !instructions.value.trim();
    undo.hidden = !changed;
    reset.hidden = prompt.instructions === prompt.default_instructions;
  };
  instructions.addEventListener("input", syncButtons);

  const node = fold(t("Instructions"), null,
    instructions,
    el("div", { class: "form-actions-end" }, reset, undo, saveButton),
    el("details", { class: "raw-details" }, el("summary", {}, t("Show full prompt")),
      el("p", { class: "hint" }, t("Dimmed text is fixed.")),
      el("pre", { class: "prompt-full", tabindex: "0", "aria-label": t("Full prompt") }, before, mine, after)));

  return {
    facts: [{ name: t("Answer in"), control: true, value: language }],
    node,
    sync(data) {
      language.value = data.language;
      // Another setting was saved meanwhile: what is being typed stays.
      const typing = prompt !== null && instructions.value.trim() !== prompt.instructions && data.prompt.instructions === prompt.instructions;
      prompt = data.prompt;
      before.textContent = `${prompt.before.trimEnd()}\n\n`;
      mine.textContent = prompt.instructions;
      after.textContent = `\n\n${prompt.after.trimStart()}`;
      node.setValue(prompt.instructions === prompt.default_instructions ? t("Default") : t("Edited"));
      if (!typing) instructions.value = prompt.instructions;
      syncButtons();
    },
  };
}
