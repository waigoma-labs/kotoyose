// Connect other apps: constants and pure helpers for clients.

import { encodeSegment } from "../../core/api.js";
import { count } from "../../core/format.js";
import { t } from "../../core/i18n.js";

export const NEW_CLIENT = "__new__";
export const CLIENT_NAME_RE = /^[a-z0-9][a-z0-9-]{0,63}$/;

export const PLACE_LABELS = [
  ["local", t("This computer")],
  ["isolated", t("This computer, in a sandbox")],
];
export const SURFACE_OPTIONS = [
  ["read", t("Read files")],
  ["write", t("Read and edit files")],
  ["full", t("Everything, with no limits")],
];

export function clientHash(name) {
  return `#/settings/apps/clients/${encodeSegment(name)}`;
}

const CAN = { read: t("Read"), write: t("Read and edit"), full: t("Everything") };

/** What an app may use, in a line: "All models · Read · 1 folder". */
export function clientSummary(client) {
  const models = client.aliases || [];
  const folders = (client.workspace_roots || []).length;
  return [
    models.includes("*") ? t("All models") : models.length ? t`${count(models.length)} model${models.length === 1 ? "" : "s"}` : t("No models"),
    folders === 0 ? t("Chat only")
      : t`${CAN[client.max_surface] ?? CAN.full} · ${count(folders)} folder${folders === 1 ? "" : "s"}`,
  ].join(" · ");
}

/** A key name that is not taken yet: the app's own, then with a number. */
export function nextKeyName(client, keys) {
  const taken = new Set(keys.map(({ name }) => name));
  if (!taken.has(client) && client !== "admin") return client;
  let number = 2;
  while (taken.has(`${client}-${number}`)) number += 1;
  return `${client}-${number}`;
}

/** Child places a client may use that no enrolled child provides. `enrolled` is null when children could not be loaded. */
export function unenrolledPlaces(client, enrolled) {
  if (enrolled === null) return [];
  return (client.places || []).filter((place) => place.startsWith("child:") && !enrolled.has(place));
}
