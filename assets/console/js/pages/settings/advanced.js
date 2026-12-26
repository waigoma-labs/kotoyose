// Settings > Advanced: what most people never change. Limits, the database, and what this computer offers.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { field, textInput } from "../../components/form.js";
import { pageHeader } from "../../components/page.js";
import { formRow, settingList, stateText } from "../../components/setting-row.js";
import { errorLine } from "../../components/states.js";
import { parseAutoWake } from "../limits/auto-wake-model.js";
import { mibLabel, mibText, parseLimits } from "../limits/model.js";
import { parseTurnLimit, secondsToMinutes } from "../limits/turn-limit-model.js";
import { computerSection } from "./computer.js";
import { databaseRow } from "./storage.js";

/**
 * The form of one limit: its numbers, "Use default", and Save.
 * @param {object} options
 * @param {Array<{ label: string, text: string, hint: string }>} options.inputs
 * @param {(...texts: string[]) => { error?: string }} options.read the body to save, or `{ error }`
 * @param {(body: object) => Promise<object>} options.save
 * @param {object} options.defaults the body that goes back to the default
 */
function limitForm({ inputs, read, save, defaults, saved }) {
  const controls = inputs.map(({ label, text }) => textInput(text, { "aria-label": label, inputmode: "decimal", autocomplete: "off" }));
  const status = errorLine("");
  const submit = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const reset = el("button", { class: "btn", type: "button" }, "Use default");
  const send = async (body) => {
    if (submit.disabled) return;
    status.textContent = "";
    if (body.error) {
      status.textContent = body.error;
      return;
    }
    submit.disabled = reset.disabled = true;
    try {
      saved(await save(body));
    } catch (error) {
      // The server's message is shown as is.
      status.textContent = error.message;
      submit.disabled = reset.disabled = false;
    }
  };
  reset.addEventListener("click", () => send(defaults));
  return el("form", { class: "form", onsubmit: (event) => {
    event.preventDefault();
    return send(read(...controls.map((control) => control.value)));
  } },
  el("div", { class: "form-grid" }, inputs.map(({ label, hint }, index) => field(label, controls[index], {
    hint: el("span", { class: "hint" }, hint),
  }))),
  status,
  el("div", { class: "form-actions" }, el("div", { class: "form-actions-end" }, reset, submit)));
}

const plural = (value, one) => `${value} ${one}${value === 1 ? "" : "s"}`;

const replyTimeRow = () => formRow({
  title: "Longest time for one reply",
  description: "A reply that takes longer is stopped.",
  sub: true,
  load: () => api.turnTimeout(),
  value: ({ seconds }) => stateText(plural(secondsToMinutes(seconds), "minute")),
  form: ({ seconds, bounds, default: standard }, saved) => limitForm({
    inputs: [{
      label: "Minutes", text: String(secondsToMinutes(seconds) ?? ""),
      hint: `${secondsToMinutes(bounds.min)} to ${Math.floor(bounds.max / 60)}. The default is ${secondsToMinutes(standard)}. Waiting for your permission does not count. An alias's timeout_seconds is used instead where it is set.`,
    }],
    read: (text) => parseTurnLimit(text, bounds),
    save: (body) => api.saveTurnTimeout(body),
    defaults: { seconds: null },
    saved,
  }),
});

const continueRow = () => formRow({
  title: "How often an agent can continue on its own",
  description: "After this many times in a row, it waits for you.",
  sub: true,
  load: () => api.autoWakeSettings(),
  value: ({ value }) => stateText(value === 0 ? "Never" : plural(value, "time")),
  form: ({ value, bounds, default: standard }, saved) => limitForm({
    inputs: [{
      label: "Times in a row", text: String(value),
      hint: `${bounds.min} to ${bounds.max}. The default is ${standard}, and 0 turns it off. An agent goes on when a helper agent it started finishes, or when a usage limit resets. A toolset's or alias's background.auto_wake is used instead where it is set.`,
    }],
    read: (text) => parseAutoWake(text, bounds),
    save: (body) => api.saveAutoWakeSettings(body),
    defaults: { value: null },
    saved,
  }),
});

const skillSizeRow = () => formRow({
  title: "Largest skill you can import",
  description: "Bigger skills are refused.",
  sub: true,
  load: () => api.skillLimits(),
  value: ({ file_bytes: file, skill_bytes: skill }) => stateText(`${mibLabel(file)} a file, ${mibLabel(skill)} in total`),
  form: ({ file_bytes: file, skill_bytes: skill, bounds, defaults }, saved) => limitForm({
    inputs: [{
      label: "One file (MiB)", text: mibText(file),
      hint: `${mibLabel(bounds.file_bytes.min)} to ${mibLabel(bounds.file_bytes.max)}. The default is ${mibLabel(defaults.file_bytes)}.`,
    }, {
      label: "All files together (MiB)", text: mibText(skill),
      hint: `Up to ${mibLabel(bounds.skill_bytes.max)}. The default is ${mibLabel(defaults.skill_bytes)}.`,
    }],
    read: (fileText, skillText) => parseLimits(fileText, skillText, bounds),
    save: (body) => api.saveSkillLimits(body),
    defaults,
    saved,
  }),
});

export function renderAdvanced(main, { title = "Advanced" } = {}) {
  main.append(
    pageHeader({ title, subtitle: "Most people never need to change these." }),
    settingList([replyTimeRow(), continueRow(), skillSizeRow()], { title: "Limits" }),
    settingList([databaseRow()], { title: "Database" }),
    computerSection(),
  );
}
