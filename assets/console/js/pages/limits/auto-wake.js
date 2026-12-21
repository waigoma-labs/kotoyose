// Limits: the "Auto-wake limit" card. How many times in a row a parent may be woken when its children finish.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { field, textInput } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { parseAutoWake } from "./auto-wake-model.js";

function autoWakeForm(limit) {
  const { bounds } = limit;
  const input = textInput(String(limit.value), {
    "aria-label": "Auto-wake limit", inputmode: "numeric", autocomplete: "off",
  });
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" });
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save limit");
  const reset = el("button", { class: "btn", type: "button" }, "Use default");

  const send = async (body, message) => {
    status.textContent = "";
    note.textContent = "";
    save.disabled = true;
    reset.disabled = true;
    try {
      const saved = await api.saveAutoWakeSettings(body);
      input.value = String(saved.value);
      note.textContent = message;
    } catch (error) {
      // The server's 400 or 422 message is shown as is.
      status.textContent = error.message;
    } finally {
      save.disabled = false;
      reset.disabled = false;
    }
  };

  reset.addEventListener("click", () => {
    if (!save.disabled) send({ value: null }, `Back to the default (${limit.default}). It applies from the next wake.`);
  });

  const submit = (event) => {
    event.preventDefault();
    if (save.disabled) return;
    const parsed = parseAutoWake(input.value, bounds);
    if (parsed.error) {
      status.textContent = parsed.error;
      note.textContent = "";
      return;
    }
    send({ value: parsed.value }, "Saved. The new limit applies from the next wake.");
  };

  return el("form", { class: "card-body form", onsubmit: submit },
    el("div", { class: "form-grid" },
      field("Auto-wake limit", input, {
        hint: el("span", { class: "hint" },
          `The most times in a row a parent is woken when its children finish. 0 turns automatic resumes off. A toolset's or alias's background.auto_wake overrides this. Default ${limit.default} · allowed ${bounds.min} to ${bounds.max}.`),
      })),
    status,
    el("div", { class: "form-actions" },
      note,
      el("div", { class: "form-actions-end" }, reset, save)));
}

/** Card element; it loads its own value so a failure here does not hide the other Limits cards. */
export function autoWakeCard({ refresh }) {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Auto-wake limit", ariaLabel: "Auto-wake limit setting", flush: true, body });
  api.autoWakeSettings().then((limit) => {
    if (!root.isConnected) return;
    body.replaceChildren(autoWakeForm(limit));
  }, (error) => {
    if (!root.isConnected) return;
    const retry = el("button", { class: "btn btn-sm", type: "button", onclick: () => refresh() }, "Retry");
    body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the auto-wake limit: ${error.message}`, retry)));
  });
  return root;
}
