// The password of the Console, set here where the supervisor of the Host reads it from a file (Windows). It is used
// from the next start, so saving it restarts the Host, which then asks to sign in.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { readHealth, waitForRestart } from "../../core/restart.js";
import { field, secretInput, textInput } from "../../components/form.js";
import { formRow, stateText } from "../../components/setting-row.js";
import { errorLine } from "../../components/states.js";

/** Load the page again once the Host is back: it then asks to sign in. Leaving the page ends the wait. */
async function reloadAfterRestart(form, before) {
  const stop = new AbortController();
  const watch = setInterval(() => { if (!form.isConnected) stop.abort(); }, 500);
  const restarted = await waitForRestart(before, stop.signal);
  clearInterval(watch);
  if (restarted) location.reload();
}

function passwordForm(view, saved) {
  if (!view.available) return null;
  const current = secretInput({ autocomplete: "current-password", required: true });
  const next = secretInput({ required: true, minlength: view.min_length });
  const again = secretInput({ required: true });
  const status = errorLine("");
  const save = el("button", { class: "btn btn-primary", type: "submit" }, t("Save and restart"));
  const submit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    if (next.value !== again.value) {
      status.textContent = t("The two passwords are not the same.");
      return;
    }
    status.textContent = "";
    save.disabled = true;
    const before = await readHealth();
    let changed;
    try {
      changed = await api.savePassword({ password: next.value, ...(view.set ? { current: current.value } : {}) });
    } catch (error) {
      status.textContent = error.message;
      save.disabled = false;
      return;
    }
    try {
      await api.hostRestart(false);
    } catch {
      saved(changed, t("Saved."));
      return;
    }
    form.replaceChildren(el("p", { class: "setting-row-description", role: "status" },
      t("Saved. Kotoyose restarts when running chats finish, then asks you to sign in.")));
    await reloadAfterRestart(form, before);
  };
  const form = el("form", { class: "form", onsubmit: submit },
    // Password managers keep the name with the password.
    field(t("Username"), textInput(view.user, { readonly: true, autocomplete: "username" })),
    view.set ? field(t("Current password"), current) : null,
    field(t("New password"), next, { hint: el("span", { class: "hint" }, t`At least ${view.min_length} characters.`) }),
    field(t("New password again"), again),
    el("p", { class: "hint" }, t("Kotoyose restarts when running chats finish. Then sign in with it.")),
    status,
    el("div", { class: "form-actions" }, el("div", { class: "form-actions-end" }, save)));
  return form;
}

/** Hidden where the password is not kept in a file this Host may change. */
export const passwordRow = ({ title = t("Password"), description = t("Asked when Kotoyose is opened."), open = false } = {}) => formRow({
  title,
  description,
  open,
  info: t("Forgot it? Choose Edit host.env from the Kotoyose icon in the taskbar and change KOTOYOSE_TOKEN."),
  load: () => api.password(),
  value: (view) => {
    if (view.waiting) return stateText(t("Used after a restart"), "warning");
    return stateText(view.set ? t("Set") : t("Not set"));
  },
  form: (view, saved) => passwordForm(view, saved),
  onShow: (row, view) => {
    row.hidden = !view.available;
    if (view.waiting) row.setDescription(el("a", { href: "#/settings/updates" }, t("Restart on the Updates page")), t(" to use it."));
  },
});
