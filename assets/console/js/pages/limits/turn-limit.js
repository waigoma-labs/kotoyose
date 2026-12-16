// Limits: the "Turn run time" card. The longest a single turn may run, edited in minutes.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { field, textInput } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { parseTurnLimit, secondsToMinutes } from "./turn-limit-model.js";

function turnLimitForm(limit) {
  const { bounds } = limit;
  const defaultMinutes = secondsToMinutes(limit.default);
  const input = textInput(String(secondsToMinutes(limit.seconds) ?? ""), {
    "aria-label": "Turn run time (minutes)", inputmode: "numeric", autocomplete: "off",
  });
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" });
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save limit");
  const reset = el("button", { class: "btn", type: "button" }, "Use default");

  const show = (saved) => { input.value = String(secondsToMinutes(saved.seconds) ?? ""); };
  const send = async (body, message) => {
    status.textContent = "";
    note.textContent = "";
    save.disabled = true;
    reset.disabled = true;
    try {
      show(await api.saveTurnTimeout(body));
      note.textContent = message;
    } catch (error) {
      // The server's 422 message is shown as is.
      status.textContent = error.message;
    } finally {
      save.disabled = false;
      reset.disabled = false;
    }
  };

  reset.addEventListener("click", () => {
    if (!save.disabled) send({ seconds: null }, `Back to the default (${defaultMinutes} min). It applies from the next turn.`);
  });

  const submit = (event) => {
    event.preventDefault();
    if (save.disabled) return;
    const parsed = parseTurnLimit(input.value, bounds);
    if (parsed.error) {
      status.textContent = parsed.error;
      note.textContent = "";
      return;
    }
    send({ seconds: parsed.seconds }, "Saved. The new limit applies from the next turn.");
  };

  return el("form", { class: "card-body form", onsubmit: submit },
    el("div", { class: "form-grid" },
      field("Turn run time (minutes)", input, {
        hint: el("span", { class: "hint" },
          `The longest a single turn may run before it is stopped. Time spent waiting for approval does not count, and an alias's timeout_seconds overrides this. Applies from the next turn. Default ${defaultMinutes} min · allowed ${secondsToMinutes(bounds.min)} to ${Math.floor(bounds.max / 60)} min.`),
      })),
    status,
    el("div", { class: "form-actions" },
      note,
      el("div", { class: "form-actions-end" }, reset, save)));
}

/** Card element; it loads its own value so a failure here does not hide the skill size card. */
export function turnLimitCard({ refresh }) {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Turn run time", ariaLabel: "Turn run time limit", flush: true, body });
  api.turnTimeout().then((limit) => {
    if (!root.isConnected) return;
    body.replaceChildren(turnLimitForm(limit));
  }, (error) => {
    if (!root.isConnected) return;
    const retry = el("button", { class: "btn btn-sm", type: "button", onclick: () => refresh() }, "Retry");
    body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the run-time limit: ${error.message}`, retry)));
  });
  return root;
}
