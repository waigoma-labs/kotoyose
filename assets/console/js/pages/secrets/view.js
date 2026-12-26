// Keys: one row per saved key, and the "Keys to protect" list.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { confirmButton } from "../../components/confirm.js";
import { settingList, settingRow, stateText } from "../../components/setting-row.js";
import { emptyState } from "../../components/states.js";
import { openSecretPeek } from "./form.js";
import { formatMasked, usedByText } from "./model.js";

function keyRow(entry, { keyId, refresh }) {
  const usedBy = entry.used_by || [];
  const row = settingRow({
    title: entry.name,
    description: [usedByText(usedBy), entry.set && entry.updated_at ? `Saved ${timeLabel(entry.updated_at)}` : null, entry.purpose]
      .filter(Boolean).join(" · "),
  });
  const replace = el("button", { class: "btn", type: "button", "aria-label": `${entry.set ? "Replace" : "Enter the key for"} ${entry.name}`, onclick: () => openSecretPeek({
    title: entry.set ? "Replace a key" : "Enter a key", subtitle: entry.name, name: entry.name, purpose: entry.purpose || "", keyId, refresh,
  }) }, entry.set ? "Replace" : "Enter the key");
  // A key that is in use stays: what uses it would stop working.
  const remove = usedBy.length || !entry.set ? null : confirmButton({
    label: "Delete", className: "btn btn-quiet-danger", onStatus: row.setError,
    onConfirm: async () => {
      await api.deleteSecret(entry.name);
      await refresh();
    },
  });
  row.setSide(entry.set ? el("span", { class: "mono small muted" }, formatMasked(entry)) : stateText("No key yet", "warning"), replace, remove);
  return row;
}

export function savedKeys(secrets, context) {
  return settingList(secrets.length ? secrets.map((entry) => keyRow(entry, context))
    : emptyState("No keys yet. A subscription login does not need one."));
}

/** Keys still in the settings file or the environment; null when there are none. */
export function unprotectedKeys(items, { disabled, keyId, refresh }) {
  if (!items.length) return null;
  return settingList(items.map((item) => {
    const row = settingRow({
      title: item.label, sub: true,
      description: `${item.current.startsWith("env:") ? `In the environment variable ${item.current.slice(4)}` : "In the settings file"} · Not encrypted`,
    });
    row.setSide(el("button", { class: "btn", type: "button", disabled, "aria-label": `Move to saved keys: ${item.label}`, onclick: () => openSecretPeek({
      title: "Move to saved keys", subtitle: item.label, name: item.suggested_name, purpose: `Moved from ${item.label}`, keyId, refresh,
    }) }, "Move to saved keys"));
    return row;
  }), {
    title: "Keys to protect",
    description: "Other programs could read these keys. Save each one here, then choose the saved key where it is used.",
  });
}
