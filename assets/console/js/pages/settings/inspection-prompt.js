// What the AI check of a source is told: the language it answers in, the instructions the user can change, and the fixed
// text around them, so that nothing sent to the model is hidden.

import { el } from "../../core/dom.js";
import { field, fieldGroup, selectInput, textArea } from "../../components/form.js";

const LANGUAGES = [{ value: "en", label: "English" }, { value: "ja", label: "日本語 (Japanese)" }];

const fixedText = (label) => {
  const text = el("pre", { class: "prompt-fixed", tabindex: "0", "aria-label": label });
  return { text, node: fieldGroup(label, text) };
};

/** @param {(patch: object) => Promise<void>} save */
export function inspectionPrompt(save) {
  let prompt = null;
  const language = selectInput("en", LANGUAGES, { "aria-label": "Answer in" });
  language.addEventListener("change", () => save({ language: language.value }));

  const before = fixedText("Always sent first");
  const after = fixedText("Always sent last");
  const instructions = textArea("", { "aria-label": "Your instructions", rows: 14 }, { mono: false });
  const saveButton = el("button", { class: "btn btn-primary", type: "button", onclick: () => save({ instructions: instructions.value }) }, "Save instructions");
  const undo = el("button", { class: "btn btn-quiet", type: "button", onclick: () => { instructions.value = prompt.instructions; syncButtons(); } }, "Undo changes");
  // Empty instructions mean the default ones.
  const reset = el("button", { class: "btn", type: "button", onclick: () => save({ instructions: "" }) }, "Use default");
  const syncButtons = () => {
    const changed = instructions.value.trim() !== prompt.instructions;
    saveButton.disabled = !changed || !instructions.value.trim();
    undo.hidden = !changed;
    reset.hidden = prompt.instructions === prompt.default_instructions;
  };
  instructions.addEventListener("input", syncButtons);

  const details = el("details", { class: "setting-more" }, el("summary", {}, "What the AI is told"),
    el("div", { class: "setting-more-body" },
      before.node,
      field("Your instructions", instructions, {
        hint: el("span", { class: "hint" }, "What to look for, and what counts as low, caution or danger. You can write them in any language."),
      }),
      el("div", { class: "form-actions" }, el("div", { class: "form-actions-end" }, reset, undo, saveButton)),
      after.node,
      el("p", { class: "hint" }, "The first and last parts are fixed: they keep the files from giving orders to the model, and set the form of the answer.")));

  return {
    node: el("div", { class: "form" }, field("Answer in", language), details),
    sync(data) {
      language.value = data.language;
      // Another setting was saved meanwhile: what is being typed stays.
      const typing = prompt !== null && instructions.value.trim() !== prompt.instructions && data.prompt.instructions === prompt.instructions;
      prompt = data.prompt;
      before.text.textContent = prompt.before;
      after.text.textContent = prompt.after;
      if (!typing) instructions.value = prompt.instructions;
      syncButtons();
    },
  };
}
