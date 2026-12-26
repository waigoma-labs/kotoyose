// Connect other apps: the form controls of an app (models, places, workspace directories). Each returns `{ node, read }`.

import { el } from "../../core/dom.js";
import { checkGroup, checkRow, checkbox } from "../../components/form.js";
import { pathListEditor } from "../../components/path-list-editor.js";
import { PLACE_LABELS, unenrolledPlaces } from "./model.js";

function enrollmentWarning(places) {
  return places.length ? el("span", { class: "hint" }, `Not connected: ${places.join(", ")}.`) : null;
}

/** "All models" plus one checkbox per configured alias; the alias boxes are disabled while "All models" is on. */
export function modelsField(config, selected, onChange) {
  const chosen = selected || [];
  const configured = Object.keys(config.aliases || {});
  const extra = chosen.filter((name) => name !== "*" && !configured.includes(name));
  const choices = [...new Set([...configured, ...extra])].sort();

  const all = checkbox(chosen.includes("*"), { value: "*", "aria-label": "All models" });
  const models = checkGroup({ options: choices, value: chosen.filter((name) => name !== "*"), names: true });
  for (const [alias, box] of models.boxes) box.setAttribute("aria-label", `Model ${alias}`);
  const sync = () => models.boxes.forEach((box) => { box.disabled = all.checked; });
  all.addEventListener("change", () => {
    sync();
    onChange();
  });
  sync();

  const node = el("div", { class: "field wide", role: "group", "aria-label": "Models" },
    el("span", { class: "field-label" }, "Models"),
    checkRow(all, "All models", el("span", { class: "muted small" }, "also ones you add later")),
    choices.length === 0 ? el("span", { class: "hint" }, "No aliases yet.") : models.node);
  return { node, read: () => (all.checked ? ["*"] : models.read()) };
}

/** Host / Jail plus every enrolled child (and children the client already lists even if they are gone). */
export function placesField(client, enrolled) {
  const chosen = client.places || [];
  const children = new Set(enrolled || []);
  for (const place of chosen) if (place.startsWith("child:")) children.add(place);
  const options = [...PLACE_LABELS, ...[...children].sort().map((place) => [place, place])]
    .map(([value, label]) => ({ value, label }));
  const places = checkGroup({ options, value: chosen.filter((place) => options.some((option) => option.value === place)) });
  for (const { value, label } of options) places.boxes.get(value).setAttribute("aria-label", label);
  const node = el("div", { class: "field", role: "group", "aria-label": "Where it can run" },
    el("span", { class: "field-label" }, "Where it can run"),
    places.node,
    enrollmentWarning(unenrolledPlaces(client, enrolled)),
    enrolled === null ? el("span", { class: "hint" }, "Could not load your other computers.") : null);
  return { node, read: places.read };
}

/** A growable list of directory paths with a picker per row. */
export function workspaceDirsField(initialRoots) {
  const dirs = pathListEditor({
    value: initialRoots, itemLabel: "Folder", placeholder: "/var/lib/client/workspaces",
    addLabel: "Add a folder", emptyText: "No folders.",
  });
  const node = el("div", { class: "field wide", role: "group", "aria-label": "Folders it can use" },
    el("span", { class: "field-label" }, "Folders it can use"),
    dirs.node,
    el("span", { class: "hint" }, "Without a folder, the app can only chat."));
  return { node, read: dirs.read };
}
