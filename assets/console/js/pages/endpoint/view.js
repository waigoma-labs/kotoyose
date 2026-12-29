// Connect other apps: the address row, and one row per app with its keys.

import { api } from "../../core/api.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { confirmButton } from "../../components/confirm.js";
import { settingList, settingRow, stateText } from "../../components/setting-row.js";
import { emptyState } from "../../components/states.js";
import { showCreatedKeyDialog } from "./key-dialog.js";
import { NEW_CLIENT, clientHash, clientSummary, nextKeyName, unenrolledPlaces } from "./model.js";

export function addressRow() {
  const baseUrl = `${location.origin}/v1`;
  const row = settingRow({ title: t("Address for other apps"), description: [t("Base URL "), el("span", { class: "mono" }, baseUrl)] });
  const copy = el("button", { class: "btn", type: "button", onclick: async () => {
    if (!await writeClipboard(baseUrl)) return row.setError(t("Could not copy. Select the address and copy it by hand."));
    copy.textContent = t("Copied");
    setTimeout(() => { copy.textContent = t("Copy"); }, 1500);
  } }, t("Copy"));
  row.setSide(copy);
  return row;
}

/** One key: its masked value, and Stop while it works or Delete once it is stopped. */
function keyLine(key, row, refresh) {
  const stopped = Boolean(key.revoked_at);
  return el("div", { class: "app-key" },
    el("span", { class: "app-key-name" }, key.name),
    el("span", { class: "mono small muted app-key-value" }, `${key.prefix}…${key.last4}`),
    el("span", { class: "small muted" }, stopped ? t`Stopped ${timeLabel(key.revoked_at)}`
      : key.last_used_at ? t`Last used ${timeLabel(key.last_used_at)}` : t("Not used yet")),
    confirmButton({
      label: stopped ? t("Delete") : t("Stop"),
      confirmLabel: stopped ? t("Confirm delete") : t("Confirm stop"),
      className: stopped ? "btn btn-sm btn-quiet-danger" : "btn btn-sm",
      onStatus: row.setError,
      onConfirm: async () => {
        await (stopped ? api.deleteApiKey(key.name) : api.revokeApiKey(key.name));
        await refresh();
      },
    }));
}

function appRow(client, { keys, enrolled, refresh }) {
  const own = keys.filter((key) => key.client === client.name);
  const working = own.some((key) => !key.revoked_at);
  const row = settingRow({ title: client.name, description: clientSummary(client), sub: true });
  const missing = unenrolledPlaces(client, enrolled);
  if (missing.length) row.setDetail(stateText(t`Not connected: ${missing.join(", ")}`, "warning"));
  const create = el("button", {
    class: working ? "btn" : "btn btn-primary", type: "button", "aria-label": `${working ? t("New key") : t("Create a key")}: ${client.name}`,
    onclick: async () => {
      create.disabled = true;
      row.setError("");
      try {
        showCreatedKeyDialog(await api.createApiKey(nextKeyName(client.name, keys), client.name), refresh);
      } catch (error) {
        row.setError(error.message);
      } finally {
        create.disabled = false;
      }
    },
  }, working ? t("New key") : t("Create a key"));
  row.setSide(working ? null : stateText(t("No key yet"), "warning"),
    el("a", { class: "btn", href: clientHash(client.name), "aria-label": t`Edit ${client.name}` }, t("Edit")), create);
  row.setPanel(own.map((key) => keyLine(key, row, refresh)));
  row.showPanel(own.length > 0);
  return row;
}

export function appsList(clients, context) {
  return settingList(clients.length ? clients.map((client) => appRow(client, context)) : emptyState(t("No apps yet.")), {
    title: t("Your apps"),
    action: el("a", { class: "btn btn-primary", href: clientHash(NEW_CLIENT) }, t("Add an app")),
  });
}

/** Keys whose app is gone (or that never had one): they only wait to be stopped and deleted. Null when there are none. */
export function strayKeys(keys, clients, refresh) {
  const names = new Set(clients.map(({ name }) => name));
  const stray = keys.filter((key) => !names.has(key.client));
  if (!stray.length) return null;
  const row = settingRow({ title: t("Keys without an app"), description: t("These no longer work."), sub: true });
  row.setPanel(stray.map((key) => keyLine(key, row, refresh)));
  row.showPanel(true);
  return settingList([row]);
}
