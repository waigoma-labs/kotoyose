// Machine: the switch for creating connections, a place and models that match each child's CLI (saved at once).

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";

const LABEL = "Create connections for children automatically";
const HINT = "Creates connections, a place and models to match each child's CLI. Turning it on applies at once to connected children. Default on.";

function childAutoForm(initial) {
  let saved = initial.enabled === true;
  const input = checkbox(saved);
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" });

  const change = async () => {
    status.textContent = "";
    note.textContent = "";
    input.disabled = true;
    try {
      const result = await api.saveChildAutoSettings({ enabled: input.checked });
      saved = result.enabled === true;
      note.textContent = saved ? "On. Connected children are updated now." : "Off. Nothing is created when a child connects.";
    } catch (error) {
      // The server's 422 message is shown as is.
      status.textContent = error.message;
    } finally {
      // Whatever happened, the switch shows the value the server has.
      input.checked = saved;
      input.disabled = false;
    }
  };
  input.addEventListener("change", change);

  return el("div", { class: "card-body form" },
    checkRow(input, LABEL),
    el("p", { class: "hint" }, HINT),
    status,
    el("div", { class: "form-actions" }, note));
}

/** Card element; it loads its own value so a failure here does not hide the rest of the Machine page. */
export function childAutoCard() {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Child connections", ariaLabel: "Child connections setting", flush: true, body });
  const load = () => {
    body.replaceChildren(loadingState());
    api.childAutoSettings().then((settings) => {
      if (!root.isConnected) return;
      body.replaceChildren(childAutoForm(settings));
    }, (error) => {
      if (!root.isConnected) return;
      const retry = el("button", { class: "btn btn-sm", type: "button", onclick: load }, "Retry");
      body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the setting: ${error.message}`, retry)));
    });
  };
  load();
  return root;
}
