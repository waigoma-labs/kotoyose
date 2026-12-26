// Secrets: one row per saved secret, and the "Secrets to protect" list.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { confirmButton } from "../../components/confirm.js";
import { settingList, settingRow, stateText } from "../../components/setting-row.js";
import { emptyState } from "../../components/states.js";
import { tagChips } from "../../components/tags-field.js";
import { openSecretPeek } from "./form.js";
import { formatMasked, usedByText } from "./model.js";

/** The tags of one secret, each change saved at once. */
function rowTags(row, name, { tags, suggestions }) {
  let saving = Promise.resolve();
  return tagChips("secret", name, tags.byName?.[name] ?? [], {
    error: tags.error, suggestions,
    onCommit: (list) => {
      // One after the other: the last list sent is the one that stays.
      saving = saving.then(() => api.putTags("secret", name, list))
        .then(() => row.setError(""), (error) => row.setError(`Could not save the tags: ${error.message}`));
    },
  }).node;
}

function secretRow(entry, context) {
  const { keyId, refresh } = context;
  const usedBy = entry.used_by || [];
  const row = settingRow({
    title: entry.name,
    description: [usedByText(usedBy), entry.set && entry.updated_at ? `Saved ${timeLabel(entry.updated_at)}` : null, entry.purpose]
      .filter(Boolean).join(" · "),
  });
  const replace = el("button", { class: "btn", type: "button", "aria-label": `${entry.set ? "Replace" : "Enter the value for"} ${entry.name}`, onclick: () => openSecretPeek({
    title: entry.set ? "Replace a secret" : "Enter a secret", subtitle: entry.name, name: entry.name, purpose: entry.purpose || "", keyId, refresh,
  }) }, entry.set ? "Replace" : "Enter the value");
  // A secret that is in use stays: what uses it would stop working.
  const remove = usedBy.length || !entry.set ? null : confirmButton({
    label: "Delete", className: "btn btn-quiet-danger", onStatus: row.setError,
    onConfirm: async () => {
      await api.deleteSecret(entry.name);
      await refresh();
    },
  });
  row.setSide(entry.set ? el("span", { class: "mono small muted" }, formatMasked(entry)) : stateText("No value yet", "warning"), replace, remove);
  if (entry.set) row.setDetail(rowTags(row, entry.name, context));
  return row;
}

export function savedSecrets(secrets, context) {
  return settingList(secrets.length ? secrets.map((entry) => secretRow(entry, context))
    : emptyState("No secrets yet. A subscription login does not need one."));
}

/** Secrets still in the settings file or the environment; null when there are none. */
export function unprotectedSecrets(items, { disabled, ...context }) {
  if (!items.length) return null;
  return settingList(items.map((item) => {
    const row = settingRow({
      title: item.label, sub: true,
      description: `${item.current.startsWith("env:") ? `In the environment variable ${item.current.slice(4)}` : "In the settings file"} · Not encrypted`,
    });
    row.setSide(el("button", { class: "btn", type: "button", disabled, "aria-label": `Move to Secrets: ${item.label}`, onclick: () => openSecretPeek({
      title: "Move to Secrets", subtitle: item.label, name: item.suggested_name, purpose: `Moved from ${item.label}`, ...context,
    }) }, "Move to Secrets"));
    return row;
  }), {
    title: "Secrets to protect",
    description: "Other programs could read these. Save each one here, then choose the secret where it is used.",
  });
}
