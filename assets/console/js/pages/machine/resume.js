// General: whether chats a Host restart interrupted are continued afterwards (saved at once).

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow } from "../../components/form.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";

const LABEL = "Resume interrupted chats after a restart";
const HINT = "Chats that were running when the Host restarted continue by themselves, within an hour and at most twice in a row. Turns you stopped are not resumed. Default on.";

function resumeForm(initial) {
  let saved = initial.value === true;
  const input = checkbox(saved);
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" });

  const change = async () => {
    status.textContent = "";
    note.textContent = "";
    input.disabled = true;
    try {
      const result = await api.saveResumeSettings({ value: input.checked });
      saved = result.value === true;
      note.textContent = saved ? "On. It applies from the next restart." : "Off. Interrupted turns stay failed.";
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

/** Card element; it loads its own value so a failure here does not hide the rest of the page. */
export function resumeCard() {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Restarts", ariaLabel: "Resume after restart setting", flush: true, body });
  const load = () => {
    body.replaceChildren(loadingState());
    api.resumeSettings().then((settings) => {
      if (!root.isConnected) return;
      body.replaceChildren(resumeForm(settings));
    }, (error) => {
      if (!root.isConnected) return;
      const retry = el("button", { class: "btn btn-sm", type: "button", onclick: load }, "Retry");
      body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the setting: ${error.message}`, retry)));
    });
  };
  load();
  return root;
}
