// The "Usage windows" card on Settings > Automation. A subscription's 5-hour window starts with the first message,
// so a short one can be sent early: whenever the last window ended, or at set times. One row per subscription.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow, field, fieldGroup, selectInput, textInput } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { explainDetails, loadModelCatalog, modelChooser, modelOptions } from "./title-generation.js";

const INTRO = "A 5-hour window starts with your first message. Kotoyose can send a short one (\"Reply only: OK\") for you, so the window is already counting down when you start to work.";
const EXPLAIN = [
  "Nothing is sent while a window is running or the weekly limit is used up.",
  "Each message uses a little of your weekly limit. Pick a small model.",
  "At a set time, a window that is still running is left alone.",
  "Antigravity counts each model family (Gemini, Claude and GPT) on its own. Only the window of the model you pick is started.",
  "Check now looks at the window and sends the message only if none is running.",
  "The message does not appear in Chat or Usage.",
  "Plan limits are meant for ordinary, individual use. Check your provider's terms before you turn this on.",
];
const MODES = [
  { value: "off", label: "Off" },
  { value: "always", label: "Start again whenever it ends" },
  { value: "scheduled", label: "Start at set times" },
];
const DAYS = [["mon", "Mon"], ["tue", "Tue"], ["wed", "Wed"], ["thu", "Thu"], ["fri", "Fri"], ["sat", "Sat"], ["sun", "Sun"]];
const REASONS = {
  child: "it runs on a child, not on this host",
};
/** Why a tool has nothing to start. */
const NO_WINDOW = {
  grok: "Grok reports only a weekly limit",
  cursor: "Cursor does not report its limits",
};
const reasonText = ({ reason, provider }) => (reason === "provider"
  ? NO_WINDOW[provider] ?? "no 5-hour window is known for it" : REASONS[reason] ?? reason);
const PROBLEMS = {
  login: "Not started: sign in to this connection again.",
  auth: "Not started: sign in to this connection again.",
  exhausted: "Waiting: the weekly limit is used up.",
  no_window: "Sent, but this plan shows no 5-hour window. The next try is in a day.",
  rate_limited: "Not started: the limit is reached.",
  unavailable: "Not started: this model cannot be used. Choose another one.",
  isolation: "Not started: isolation is unavailable on this host.",
  timeout: "Not started: no answer in time.",
};

/** What the Host knows about one window, in a line. */
export function statusText(status, mode) {
  const parts = [];
  if (status.problem) parts.push(PROBLEMS[status.problem] ?? "Not started: the message could not be sent.");
  if (status.resets_at) parts.push(`Window ends ${timeLabel(status.resets_at)}.`);
  if (status.sent_at) parts.push(`Last sent ${timeLabel(status.sent_at)}.`);
  if (mode !== "off" && status.next_at) parts.push(`Next check ${timeLabel(status.next_at)}.`);
  return parts.join(" ");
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
  const start = el("button", { class: "btn btn-sm", type: "button", hidden: setting.mode === "off", "aria-label": `Check ${item.name} now` }, "Check now");
  const modelField = model.node;
  const schedule = el("div", { class: "usage-window-schedule" },
    field("Times", times, { hint: el("span", { class: "hint" }, `Host clock, now ${hostTime}.`) }),
    fieldGroup("Days", el("div", { class: "usage-window-days" }, DAYS.map(([value, label]) => checkRow(days.get(value), label)))));
  const sync = () => {
    modelField.hidden = mode.value === "off";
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
    node: el("div", { class: "usage-window", role: "group", "aria-label": item.name },
      el("div", { class: "usage-window-head" }, el("span", { class: "item-name" }, item.name), start),
      el("div", { class: "usage-window-fields" }, field("Start the window", mode), modelField),
      schedule, status),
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

function windowsForm(data, catalog, onSaved, message) {
  const usable = data.connections.filter((item) => !item.reason);
  const others = data.connections.filter((item) => item.reason);
  const rows = usable.map((item) => windowRow(item, catalog, data.host_time));
  const error = errorLine("");
  const note = el("p", { class: "small muted", role: "status" }, message || null);
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const submit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    error.textContent = "";
    note.textContent = "";
    const settings = rows.map((row) => [row.name, row.read()]);
    const wrong = settings.find(([, setting]) => setting.error);
    if (wrong) {
      error.textContent = wrong[1].error;
      return;
    }
    save.disabled = true;
    try {
      // A row that was never set up is not written.
      onSaved(await api.saveUsageWindows(Object.fromEntries(settings.filter(([name, setting]) => (
        setting.mode !== "off" || usable.find((item) => item.name === name).setting.model)))));
    } catch (failure) {
      // The server's 422 message is shown as is.
      error.textContent = failure.message;
      save.disabled = false;
    }
  };
  return el("form", { class: "card-body form", onsubmit: submit },
    el("p", { class: "hint" }, INTRO),
    rows.length ? rows.map((row) => row.node) : el("p", { class: "hint" }, "No Claude, Codex or Antigravity subscription is connected on this host."),
    others.length ? el("p", { class: "small muted" },
      `Not available: ${others.map((item) => `${item.name} (${reasonText(item)})`).join(", ")}.`) : null,
    explainDetails(EXPLAIN),
    error,
    rows.length ? el("div", { class: "form-actions" }, note, el("div", { class: "form-actions-end" }, save)) : null);
}

/** Card element; it loads its own value so a failure here does not hide the rest of the page. */
export function usageWindowsCard() {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Usage windows", ariaLabel: "Usage windows setting", flush: true, body });
  const load = () => {
    body.replaceChildren(loadingState());
    Promise.all([api.usageWindows(), loadModelCatalog()]).then(([data, catalog]) => {
      const mount = (next, message) => {
        if (root.isConnected) body.replaceChildren(windowsForm(next, catalog, (saved) => mount(saved, "Saved."), message));
      };
      mount(data);
    }, (failure) => {
      if (!root.isConnected) return;
      const retry = el("button", { class: "btn btn-sm", type: "button", onclick: load }, "Retry");
      body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the setting: ${failure.message}`, retry)));
    });
  };
  load();
  return root;
}
