// Secrets: one row per saved secret, and the "Secrets to protect" list.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { UNTAGGED, groupByTag, tagColor } from "../../core/tag-view.js";
import { confirmButton } from "../../components/confirm.js";
import { factList, openButton, settingList, settingRow, stateText } from "../../components/setting-row.js";
import { emptyState } from "../../components/states.js";
import { tagChips } from "../../components/tags-field.js";
import { openSecretPeek } from "./form.js";
import { formatMasked, usedByText } from "./model.js";

/** What opens under a row: its tags, each change saved at once, and what can be done with the secret. */
function secretPanel(row, entry, { tags, suggestions, refresh, onTags }) {
  const { name } = entry;
  const usedBy = entry.used_by || [];
  let saving = Promise.resolve();
  const chips = tagChips("secret", name, tags.byName?.[name] ?? [], {
    error: tags.error, suggestions,
    onCommit: (list) => {
      // One after the other: the last list sent is the one that stays.
      saving = saving.then(() => api.putTags("secret", name, list))
        .then((stored) => onTags(name, stored?.tags ?? list), (error) => onTags(name, null, t`Could not save the tags: ${error.message}`));
    },
  });
  const replace = el("button", { class: "btn", type: "button", "aria-label": t`Replace ${name}`, onclick: () => openSecretPeek({
    title: t("Replace a secret"), subtitle: name, name, purpose: entry.purpose || "", refresh,
  }) }, t("Replace"));
  // A secret that is in use stays: what uses it would stop working.
  const remove = usedBy.length ? null : confirmButton({
    label: t("Delete"), className: "btn btn-quiet-danger", onStatus: row.setError,
    onConfirm: async () => {
      await api.deleteSecret(name);
      await refresh();
    },
  });
  row.setPanel(
    factList([
      { name: t("Tags"), value: chips.node },
      entry.purpose && { name: t("Note"), value: entry.purpose },
      usedBy.length > 0 && { name: t("Used by"), value: usedByText(usedBy).replace(/^Used by /, "") },
      entry.updated_at && { name: t("Saved"), value: timeLabel(entry.updated_at) },
    ]),
    el("div", { class: "setting-row-side" }, replace, remove));
  row.showPanel(true);
}

/** One line per secret, under the heading of each of its tags; those without a tag come last. */
export function savedSecrets(secrets, context) {
  if (!secrets.length) return settingList(emptyState(t("No secrets yet. A subscription login does not need one.")));
  const { refresh } = context;
  const entries = new Map(secrets.map((entry) => [entry.name, entry]));
  const errors = new Map();
  const list = settingList([]);
  let open = null;
  let edits = [];

  function secretRow(entry, tag) {
    const { name } = entry;
    const row = settingRow({ title: name, description: usedByText(entry.used_by || []), sub: true });
    row.classList.add("is-compact");
    row.setError(errors.get(name) ?? "");
    if (!entry.set) {
      row.setSide(stateText(t("No value yet"), "warning"), el("button", { class: "btn btn-sm", type: "button", "aria-label": t`Enter the value for ${name}`, onclick: () => openSecretPeek({
        title: t("Enter a secret"), subtitle: name, name, purpose: entry.purpose || "", refresh,
      }) }, t("Enter the value")));
      return row;
    }
    const isOpen = open?.name === name && open.tag === tag;
    const edit = openButton(name, (next) => {
      open = next ? { name, tag } : null;
      draw();
      // Its group may be gone with the tag that was removed.
      const own = edits.filter((item) => item.name === name);
      (own.find((item) => item.tag === tag) ?? own[0])?.edit.focus();
    });
    edit.setOpen(isOpen);
    row.setToggle(edit);
    edits.push({ name, tag, edit });
    const others = (context.tags.byName?.[name] ?? []).filter((item) => item !== tag);
    row.setSide(others.length ? el("span", { class: "small muted setting-row-tags" }, others.map((item) => `# ${item}`).join("  ")) : null,
      el("span", { class: "mono small muted" }, formatMasked(entry)), edit);
    if (isOpen) secretPanel(row, entry, { ...context, onTags: (target, tags, error = "") => {
      errors.set(target, error);
      if (tags) context.tags.byName = { ...context.tags.byName, [target]: tags };
      // The rows move to their new groups once the panel is closed, not under the pointer.
      if (row.isConnected) row.setError(error);
      else draw();
    } });
    return row;
  }

  function draw() {
    edits = [];
    const groups = groupByTag([...entries.keys()], context.tags.byName);
    const rows = (group) => group.names.map((name) => secretRow(entries.get(name), group.tag));
    if (groups.length === 1 && groups[0].tag === UNTAGGED) {
      list.replaceChildren(...rows(groups[0]));
      return;
    }
    list.replaceChildren(...groups.map((group) => {
      const label = group.tag === UNTAGGED ? t("untagged") : group.tag;
      const heading = el("h2", { class: "setting-list-heading" }, `# ${label}`);
      heading.style.color = tagColor(group.tag).fg;
      return el("section", { class: "setting-list-group", "aria-label": t`Tag ${label}` }, heading, rows(group));
    }));
  }
  draw();
  return list;
}

/** Secrets still in the settings file or the environment; null when there are none. */
export function unprotectedSecrets(items, { disabled, ...context }) {
  if (!items.length) return null;
  return settingList(items.map((item) => {
    const row = settingRow({
      title: item.label, sub: true,
      description: `${item.current.startsWith("env:") ? t`In the environment variable ${item.current.slice(4)}` : t("In the settings file")}`,
    });
    row.setSide(el("button", { class: "btn", type: "button", disabled, "aria-label": t`Move to Secrets: ${item.label}`, onclick: () => openSecretPeek({
      title: t("Move to Secrets"), subtitle: item.label, name: item.suggested_name, purpose: t`Moved from ${item.label}`, ...context,
    }) }, t("Move to Secrets")));
    return row;
  }), {
    title: t("Secrets to protect"),
    description: t("Not encrypted: other programs can read these. Move each one, then select it where it is used."),
  });
}
