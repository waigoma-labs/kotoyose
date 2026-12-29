// Children: the view model of "Auto setup" (the connections and place the host created for a child). No DOM here.

import { t } from "../../core/i18n.js";

// Kinds that only say the usual thing happened; they are left out of the notes list.
const ROUTINE_NOTE_KINDS = new Set(["created", "place_created"]);

// Kinds that repeat the "Removed by hand" list; they are left out while that list is shown.
const DISMISSED_NOTE_KINDS = new Set(["dismissed", "place_dismissed"]);

// Short labels for the kinds shown in the notes list. Unknown kinds fall back to the kind itself.
const NOTE_LABELS = {
  exists: t("Already exists"),
  place_exists: t("Place already exists"),
  dismissed: t("Not recreated"),
  place_dismissed: t("Place not recreated"),
  removal_pending: t("Removal pending"),
  removed: t("Removed"),
  place_removed: t("Place removed"),
  kept_edited: t("Kept (edited)"),
  place_kept_edited: t("Place kept (edited)"),
  kept_referenced: t("Kept (in use)"),
  place_kept_referenced: t("Place kept (in use)"),
  kept_compose_alias: t("Kept (compose alias)"),
  place_folders: t("Place folders updated"),
  rejected: t("Not changed"),
  unknown_adapter: t("Unknown adapter"),
  invalid_child_name: t("Invalid name"),
  place_no_roots: t("No workspace roots"),
  place_invalid_roots: t("Invalid workspace roots"),
};

/** The connections the host created, as `{ name, provider }` sorted by name. */
export function autoConnections(auto) {
  return Object.entries(auto?.connections || {})
    .map(([name, entry]) => ({ name, provider: entry?.provider || "" }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** The name of the place the host created, or "" when there is none. */
export function autoPlaceName(auto) {
  return auto?.place?.name || "";
}

/** What was removed by hand, so "Recreate" would bring it back: the providers (sorted) and whether the place. */
export function dismissedItems(auto) {
  return {
    providers: [...(auto?.dismissed_providers || [])].sort(),
    place: auto?.place_dismissed === true,
  };
}

export function hasDismissed(auto) {
  const { providers, place } = dismissedItems(auto);
  return providers.length > 0 || place;
}

/** The "Removed by hand" list with its Recreate button: only while automatic setup is on and the child is not revoked. */
export function showsRemovedList(auto, { revoked = false } = {}) {
  return auto?.enabled === true && !revoked && hasDismissed(auto);
}

/**
 * The notes worth a line for the user: everything except the routine "created" kinds. The dismissed kinds are left
 * out too while the "Removed by hand" list (which says the same) is shown.
 */
export function visibleNotes(auto, { hideDismissed = false } = {}) {
  return (auto?.notes || []).filter((note) => note && note.message
    && !ROUTINE_NOTE_KINDS.has(note.kind)
    && !(hideDismissed && DISMISSED_NOTE_KINDS.has(note.kind)));
}

/** The short label of a note kind (the kind itself when it is not known). */
export function noteLabel(kind) {
  return NOTE_LABELS[kind] || String(kind || t("Note"));
}
