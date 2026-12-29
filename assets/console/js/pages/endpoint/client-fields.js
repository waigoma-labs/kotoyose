// Connect other apps: the form controls of an app (models, places, workspace directories). Each returns `{ node, read }`.

import { placementChoices } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { checkGroup, checkRow, checkbox } from "../../components/form.js";
import { pathListEditor } from "../../components/path-list-editor.js";
import { PLACE_LABELS, unenrolledPlaces } from "./model.js";

function enrollmentWarning(places) {
  return places.length ? el("span", { class: "hint" }, t`Not connected: ${places.join(", ")}.`) : null;
}

/** "All models" plus one checkbox per configured alias; the alias boxes are disabled while "All models" is on. */
export function modelsField(config, selected, onChange) {
  const chosen = selected || [];
  const configured = Object.keys(config.aliases || {});
  const extra = chosen.filter((name) => name !== "*" && !configured.includes(name));
  const choices = [...new Set([...configured, ...extra])].sort();

  const all = checkbox(chosen.includes("*"), { value: "*", "aria-label": t("All models") });
  const models = checkGroup({ options: choices, value: chosen.filter((name) => name !== "*"), names: true });
  for (const [alias, box] of models.boxes) box.setAttribute("aria-label", t`Model ${alias}`);
  const none = el("span", { class: "hint" }, t("No aliases yet."));
  const sync = () => {
    models.boxes.forEach((box) => { box.disabled = all.checked; });
    none.hidden = all.checked;
  };
  all.addEventListener("change", () => {
    sync();
    onChange();
  });
  sync();

  const node = el("div", { class: "field wide", role: "group", "aria-label": t("Models") },
    el("span", { class: "field-label" }, t("Models")),
    checkRow(all, t("All models"), el("span", { class: "muted small" }, t("including new ones"))),
    choices.length === 0 ? none : models.node);
  return { node, read: () => (all.checked ? ["*"] : models.read()) };
}

/** Host / Jail plus every enrolled child (and children the client already lists even if they are gone). */
export function placesField(client, enrolled) {
  const chosen = client.places || [];
  const children = new Set(enrolled || []);
  for (const place of chosen) if (place.startsWith("child:")) children.add(place);
  // A place the client already lists stays, so saving does not drop it silently.
  const machine = chosen.includes("isolated") ? PLACE_LABELS : placementChoices(PLACE_LABELS, ([value]) => value);
  const options = [...machine, ...[...children].sort().map((place) => [place, place])]
    .map(([value, label]) => ({ value, label }));
  const places = checkGroup({ options, value: chosen.filter((place) => options.some((option) => option.value === place)) });
  for (const { value, label } of options) places.boxes.get(value).setAttribute("aria-label", label);
  const node = el("div", { class: "field", role: "group", "aria-label": t("Where it can run") },
    el("span", { class: "field-label" }, t("Where it can run")),
    places.node,
    enrollmentWarning(unenrolledPlaces(client, enrolled)),
    enrolled === null ? el("span", { class: "hint" }, t("Could not load your other computers.")) : null);
  return { node, read: places.read };
}

/** A growable list of directory paths with a picker per row. */
export function workspaceDirsField(initialRoots) {
  const dirs = pathListEditor({
    value: initialRoots, itemLabel: t("Folder"), placeholder: "/var/lib/client/workspaces",
    addLabel: t("Add a folder"), emptyText: t("No folders: chat only."),
  });
  const node = el("div", { class: "field wide", role: "group", "aria-label": t("Folders it can use") },
    el("span", { class: "field-label" }, t("Folders it can use")),
    dirs.node);
  return { node, read: dirs.read };
}
