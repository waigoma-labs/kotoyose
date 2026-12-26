// Connect other apps: the address row, and one row per app with its keys.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { confirmButton } from "../../components/confirm.js";
import { settingList, settingRow, stateText } from "../../components/setting-row.js";
import { emptyState } from "../../components/states.js";
import { showCreatedKeyDialog } from "./key-dialog.js";
import { NEW_CLIENT, clientHash, clientSummary, nextKeyName, unenrolledPlaces } from "./model.js";

export function addressRow() {
  const baseUrl = `${location.origin}/v1`;
  const row = settingRow({ title: "Address for other apps", description: "Paste this where the app asks for a base URL." });
  const copy = el("button", { class: "btn", type: "button", onclick: async () => {
    try {
      await navigator.clipboard.writeText(baseUrl);
      copy.textContent = "Copied";
      setTimeout(() => { copy.textContent = "Copy"; }, 1500);
    } catch {
      row.setError("Could not copy. Select the address and copy it by hand.");
    }
  } }, "Copy");
  row.setDetail(el("span", { class: "mono" }, baseUrl));
  row.setSide(copy);
  return row;
}

/** One key: its masked value, and Stop while it works or Delete once it is stopped. */
function keyLine(key, row, refresh) {
  const stopped = Boolean(key.revoked_at);
  return el("div", { class: "app-key" },
    el("span", { class: "app-key-name" }, key.name),
    el("span", { class: "mono small muted app-key-value" }, `${key.prefix}…${key.last4}`),
    el("span", { class: "small muted" }, stopped ? `Stopped ${timeLabel(key.revoked_at)}`
      : key.last_used_at ? `Last used ${timeLabel(key.last_used_at)}` : "Not used yet"),
    confirmButton({
      label: stopped ? "Delete" : "Stop this key",
      confirmLabel: stopped ? "Confirm delete" : "Confirm stop",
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
  if (missing.length) row.setDetail(stateText(`Not connected: ${missing.join(", ")}`, "warning"));
  const create = el("button", {
    class: working ? "btn" : "btn btn-primary", type: "button", "aria-label": `${working ? "New key" : "Create a key"}: ${client.name}`,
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
  }, working ? "New key" : "Create a key");
  row.setSide(working ? null : stateText("No key yet", "warning"),
    el("a", { class: "btn", href: clientHash(client.name), "aria-label": `Edit ${client.name}` }, "Edit"), create);
  row.setPanel(own.map((key) => keyLine(key, row, refresh)));
  row.showPanel(own.length > 0);
  return row;
}

export function appsList(clients, context) {
  return settingList(clients.length ? clients.map((client) => appRow(client, context)) : emptyState("No apps yet."), {
    title: "Your apps",
    description: "Each app has its own key, and can use only what you allow.",
    action: el("a", { class: "btn btn-primary", href: clientHash(NEW_CLIENT) }, "Add an app"),
  });
}

/** Keys whose app is gone (or that never had one): they only wait to be stopped and deleted. Null when there are none. */
export function strayKeys(keys, clients, refresh) {
  const names = new Set(clients.map(({ name }) => name));
  const stray = keys.filter((key) => !names.has(key.client));
  if (!stray.length) return null;
  const row = settingRow({ title: "Keys without an app", description: "They do not work any more. Create a new key on the app that needs one.", sub: true });
  row.setPanel(stray.map((key) => keyLine(key, row, refresh)));
  row.showPanel(true);
  return settingList([row]);
}
