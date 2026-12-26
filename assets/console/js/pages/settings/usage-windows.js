// AI helpers, "Start your 5-hour limit early". A subscription's 5-hour window starts with the first message, so a short
// one can be sent early: whenever the last window ended, or at set times. One block per subscription.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { checkbox, checkRow, field, fieldGroup, selectInput, textInput } from "../../components/form.js";
import { factList, formRow, howItWorks, stateText } from "../../components/setting-row.js";
import { errorLine } from "../../components/states.js";
import { loadModelCatalog, modelChooser, modelOptions } from "./model-candidates.js";

const EXPLAIN = [
  "Nothing is sent while a 5-hour limit is already running or the weekly limit is used up.",
  "At a set time, a limit that is still running is left alone.",
  "Antigravity counts Gemini, Claude and GPT models separately. Only the limit of the model you pick is started.",
  "Check now looks at the limit and sends the message only if none is running.",
  "The message does not appear in Chat or Usage.",
];
const TERMS = "Plan limits are meant for ordinary, individual use. Check your provider's terms before you turn this on.";
const MODES = [
  { value: "off", label: "Off" },
  { value: "always", label: "Whenever it ends" },
  { value: "scheduled", label: "Set times" },
];
const DAYS = [["mon", "Mon"], ["tue", "Tue"], ["wed", "Wed"], ["thu", "Thu"], ["fri", "Fri"], ["sat", "Sat"], ["sun", "Sun"]];
const REASONS = {
  child: "it runs on another computer",
};
/** Why a tool has nothing to start. */
const NO_WINDOW = {
  grok: "Grok reports only a weekly limit",
  cursor: "Cursor does not report its limits",
};
const reasonText = ({ reason, provider }) => (reason === "provider"
  ? NO_WINDOW[provider] ?? "no 5-hour limit is known for it" : REASONS[reason] ?? reason);
const PROBLEMS = {
  login: "Not started: sign in to this connection again.",
  auth: "Not started: sign in to this connection again.",
  exhausted: "Waiting: the weekly limit is used up.",
  no_window: "Sent, but this plan shows no 5-hour limit. The next try is in a day.",
  rate_limited: "Not started: the limit is reached.",
  unavailable: "Not started: this model cannot be used. Choose another one.",
  isolation: "Not started: the sandbox is not available on this computer.",
  timeout: "Not started: no answer in time.",
};

/** What the Host knows about one window, in a line. */
export function statusText(status, mode) {
  const problem = status.problem ? PROBLEMS[status.problem] ?? "Not started: the message could not be sent." : "";
  const parts = [];
  if (status.resets_at) parts.push(`Ends ${timeLabel(status.resets_at)}`);
  if (status.sent_at) parts.push(`Sent ${timeLabel(status.sent_at)}`);
  if (mode !== "off" && status.next_at) parts.push(`Next check ${timeLabel(status.next_at)}`);
  return [problem, parts.join(" · ")].filter(Boolean).join(" ");
}

/** "7:00, 12:30" → ["07:00", "12:30"]; null when a part is not a time. */
export function parseTimes(raw) {
  const parts = raw.split(/[\s,、]+/).filter(Boolean);
  const times = parts.map((part) => /^(\d{1,2}):(\d{2})$/.exec(part))
    .map((match) => (match && Number(match[1]) < 24 && Number(match[2]) < 60 ? `${match[1].padStart(2, "0")}:${match[2]}` : null));
  return times.includes(null) ? null : [...new Set(times)].sort();
}

/** The model of one row: from the composer's list, or typed without a catalog. `read()` is the id that gets saved. */
function modelInput(catalog, name, current) {
  const label = `Model for ${name}`;
  const options = modelOptions(catalog, [{ name, eligible: true }]);
  if (!options.length) {
    const input = textInput(current, { "aria-label": label, autocomplete: "off" });
    return { node: field("Model", input), read: () => input.value.trim() };
  }
  // Any model starts the window: a small one is suggested.
  const suggested = options.find(({ model }) => /haiku|mini|nano|luna|spark/i.test(model)) ?? options[0];
  const saved = options.find(({ model }) => model === current);
  const picker = modelChooser({ options, label, value: current ? saved?.value ?? current : suggested.value });
  return {
    // Not a <label>: a press in the open list would press the field again.
    node: fieldGroup("Model", picker.node),
    read: () => options.find(({ value }) => value === picker.input.value)?.model ?? picker.input.value,
  };
}

function windowRow(item, catalog, hostTime) {
  const { setting } = item;
  const model = modelInput(catalog, item.name, setting.model);
  const mode = selectInput(setting.mode, MODES, { "aria-label": `When to start ${item.name}` });
  const times = textInput((setting.times ?? []).join(", "), {
    "aria-label": `Times for ${item.name}`, placeholder: "07:00, 12:00", autocomplete: "off",
  });
  const days = new Map(DAYS.map(([value]) => [value, checkbox(!setting.days?.length || setting.days.includes(value))]));
  const status = el("p", { class: "small muted", role: "status" }, statusText(item.status, setting.mode));
  const start = el("button", { class: "btn btn-sm", type: "button", "aria-label": `Check ${item.name} now` }, "Check now");
  const modelField = model.node;
  const schedule = el("div", { class: "usage-window-schedule" },
    field("Times", times, { hint: el("span", { class: "hint" }, `Now ${hostTime} on this computer`) }),
    fieldGroup("Days", el("div", { class: "usage-window-days" }, DAYS.map(([value, label]) => checkRow(days.get(value), label)))));
  const now = el("div", { class: "usage-window-now" }, status, start);
  const sync = () => {
    modelField.hidden = mode.value === "off";
    now.hidden = setting.mode === "off";
    schedule.hidden = mode.value !== "scheduled";
  };
  mode.addEventListener("change", sync);
  sync();
  start.addEventListener("click", async () => {
    start.disabled = true;
    status.textContent = "Checking…";
    try {
      status.textContent = statusText(await api.startUsageWindow(item.name), setting.mode);
    } catch (error) {
      status.textContent = error.message;
    } finally {
      start.disabled = false;
    }
  });
  return {
    name: item.name,
    isOn: () => mode.value !== "off",
    node: el("div", { class: "usage-window", role: "group", "aria-label": item.name },
      el("div", { class: "usage-window-head" }, el("span", { class: "item-name" }, item.name), mode),
      modelField, schedule, now),
    /** The setting to save, or `{ error }`. */
    read() {
      const ticked = DAYS.map(([value]) => value).filter((value) => days.get(value).checked);
      const parsed = parseTimes(times.value);
      if (mode.value === "scheduled") {
        if (!parsed?.length) return { error: `${item.name}: enter times like 07:00, 12:00.` };
        if (!ticked.length) return { error: `${item.name}: choose at least one day.` };
      }
      if (mode.value !== "off" && !model.read()) return { error: `${item.name}: choose a model.` };
      return { mode: mode.value, model: model.read(), times: parsed ?? [], days: ticked.length === DAYS.length ? [] : ticked };
    },
  };
}

function windowsForm(data, catalog, saved) {
  const usable = data.connections.filter((item) => !item.reason);
  const others = data.connections.filter((item) => item.reason);
  const rows = usable.map((item) => windowRow(item, catalog, data.host_time));
  const error = errorLine("");
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const submit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    error.textContent = "";
    const settings = rows.map((row) => [row.name, row.read()]);
    const wrong = settings.find(([, setting]) => setting.error);
    if (wrong) {
      error.textContent = wrong[1].error;
      return;
    }
    save.disabled = true;
    try {
      // A connection that was never set up is not written.
      saved(await api.saveUsageWindows(Object.fromEntries(settings.filter(([name, setting]) => (
        setting.mode !== "off" || usable.find((item) => item.name === name).setting.model)))));
    } catch (failure) {
      // The server's 422 message is shown as is.
      error.textContent = failure.message;
      save.disabled = false;
    }
  };
  const terms = el("p", { class: "setting-caution" }, TERMS);
  const syncTerms = () => { terms.hidden = !rows.some((row) => row.isOn()); };
  syncTerms();
  return el("form", { class: "form", onsubmit: submit, onchange: syncTerms },
    rows.length ? rows.map((row) => row.node)
      : el("p", { class: "setting-row-description" }, "No Claude, Codex or Antigravity subscription is connected on this computer."),
    factList([{ name: "Sends", value: "“Reply only: OK”" }, { name: "Cost", value: "A little of your weekly limit each time" }]),
    howItWorks([...EXPLAIN,
      ...(others.length ? [`Not available: ${others.map((item) => `${item.name} (${reasonText(item)})`).join(", ")}.`] : [])]),
    terms, error,
    rows.length ? el("div", { class: "form-actions" }, el("div", { class: "form-actions-end" }, save)) : null);
}

const isOn = (data) => data.connections.some(({ reason, setting }) => !reason && setting.mode !== "off");

/** It sends messages at a time of its own, so unlike the other helpers it is set up as a whole and then saved. */
export const usageWindowsRow = () => {
  let catalog = null;
  return formRow({
    title: "Start your 5-hour limit early",
    description: "Sends one short message so the 5 hours start before you do.",
    load: async () => {
      const [data, models] = await Promise.all([api.usageWindows(), loadModelCatalog()]);
      catalog = models;
      return data;
    },
    value: (data) => (isOn(data) ? stateText("On", "on") : stateText("Off")),
    form: (data, saved) => windowsForm(data, catalog, saved),
  });
};
