// Where chats and settings are stored: the row on General (where, and a backup) and the row on Advanced that moves
// them to another database. A move is planned here and made at the next start.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { bytesLabel } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { checkbox, checkRow, field, secretInput } from "../../components/form.js";
import { formRow, loadRow, settingRow, stateText } from "../../components/setting-row.js";
import { errorLine, notice } from "../../components/states.js";

const NAMES = { sqlite: t("File (SQLite)"), postgres: "PostgreSQL", memory: t("Memory") };
const KEPT_IN = {
  sqlite: t("File on this computer"),
  postgres: t("PostgreSQL database"),
};
const MEMORY = t("Nothing is kept: everything is lost when Kotoyose stops. Start it without KOTOYOSE_STORAGE=memory to keep your data.");

/** General: where the data is, and "Back up now" while it is a file. */
export function storageRow() {
  const row = settingRow({ title: t("Where your data is saved") });
  loadRow(row, () => api.storageSettings(), (view) => {
    const { current, pending } = view;
    row.setDescription(view.managed
      ? [KEPT_IN[current.kind], view.size_bytes != null ? bytesLabel(view.size_bytes) : null].filter(Boolean).join(" · ") : MEMORY);
    const where = current.kind === "sqlite" ? current.path : current.address;
    row.setInfo(where && el("div", { class: "mono" }, where),
      // Only while it is a file: the way to PostgreSQL is on another page.
      view.managed && current.kind === "sqlite" && el("div", {}, el("a", { href: "#/settings/advanced" }, t("Use PostgreSQL instead"))));
    if (!view.managed) return row.setSide(stateText(t("Not saved"), "warning"));
    const backup = el("button", { class: "btn", type: "button", onclick: async () => {
      backup.disabled = true;
      row.setError("");
      row.setNote(t("Backing up…"));
      try {
        row.setNote(t`Saved to ${(await api.backUpStorage()).path}`);
      } catch (error) {
        row.setNote("");
        row.setError(error.message);
      } finally {
        backup.disabled = false;
      }
    } }, t("Back up now"));
    row.setSide(pending && stateText(t("Moves at the next start"), "warning"), current.kind === "sqlite" && backup);
    return undefined;
  });
  return row;
}

function plannedMove(view, change) {
  const { to, copy } = view.pending;
  return notice(
    [t`${NAMES[to.kind]} is used from the next start, ${copy ? t("with a copy of the current data") : t("without the current data")}. `,
      view.supervised ? el("a", { href: "#/settings/updates" }, t("Restart on the Updates page")) : t("Restart Kotoyose to apply it"), t(".")],
    { action: el("button", { class: "btn btn-sm", type: "button", onclick: () => change({ kind: null }, t("Cancelled. Nothing changes.")) }, t("Cancel")) });
}

function moveForm(view, saved) {
  if (!view.managed) return null;
  const status = errorLine("");
  const controls = [];
  const change = async (body, note) => {
    status.textContent = "";
    for (const control of controls) control.disabled = true;
    try {
      saved(await api.planStorage(body), note);
    } catch (error) {
      status.textContent = error.message;
      for (const control of controls) control.disabled = false;
    }
  };
  if (view.pending) return el("div", { class: "form" }, plannedMove(view, change), status);

  const kind = view.current.kind === "sqlite" ? "postgres" : "sqlite";
  const url = secretInput({ placeholder: view.env_postgres ? t`Empty: ${view.env_postgres}` : "postgres://user:password@host:5432/database" });
  const copy = checkbox(true);
  const save = el("button", { class: "btn btn-primary", type: "submit" }, t("Use from the next start"));
  controls.push(url, copy, save);
  return el("form", { class: "form", onsubmit: (event) => {
    event.preventDefault();
    if (!save.disabled) return change({ kind, url: url.value, copy: copy.checked }, t("Planned. It moves at the next start."));
    return undefined;
  } },
  kind === "postgres" ? field(t("PostgreSQL address"), url, {
    hint: view.env_postgres ? el("span", { class: "hint" }, t("Leave it empty to use the address in the environment variables.")) : null,
  }) : el("p", { class: "setting-row-description" }, t("Go back to a file on this computer.")),
  checkRow(copy, t("Copy the current data")),
  el("p", { class: "hint" }, t`${kind === "postgres"
    ? t("The PostgreSQL database must be empty.")
    : t("An SQLite file from before is backed up, then replaced.")} The current data is left as it is.`),
  status,
  el("div", { class: "form-actions" }, el("div", { class: "form-actions-end" }, save)));
}

/** Advanced: move from a file to PostgreSQL, or back. */
export const databaseRow = () => formRow({
  title: t("Use a different database"),
  sub: true,
  load: () => api.storageSettings(),
  value: (view) => (view.pending
    ? stateText(t`${NAMES[view.pending.to.kind]} at the next start`, "warning") : stateText(NAMES[view.current.kind])),
  form: moveForm,
  onShow: (row, view) => {
    if (!view.managed) row.setDescription(MEMORY);
    row.setError(view.error ? t`The last move did not work, so nothing changed: ${view.error}` : "");
  },
});
