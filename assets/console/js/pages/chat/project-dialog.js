import { selectInput } from "../../components/form.js";
import { modelChoices, modelEffortInput } from "../../components/model-label.js";
import { newProjectPosition } from "./projects-model.js";
import { allowedPresets } from "./selection/selection-model.js";
import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { isTouchInput } from "../../core/touch.js";
import { pathPicker } from "../../components/path-picker.js";
import { placeFolderLoader } from "../../components/place-folder-loader.js";
import { dialogActions, dialogBody, settingRow } from "./settings-form.js";

export function dialog(title, trigger, content, { className = "", onClose } = {}) {
  const node = el("dialog", { class: `chat-project-dialog ${className}`.trim(), "aria-label": title },
    el("h2", { class: "card-title" }, title), content);
  function close() {
    node.remove();
    if (trigger?.isConnected) trigger.focus();
    onClose?.();
  }
  node.addEventListener("cancel", (event) => { event.preventDefault(); close(); });
  return {
    close,
    open(root) {
      root.append(node);
      // showModal() would focus the first field; on touch the dialog itself takes the focus instead.
      const frame = isTouchInput();
      if (frame) {
        node.setAttribute("tabindex", "-1");
        node.setAttribute("autofocus", "");
      }
      if (node.showModal) node.showModal();
      else node.setAttribute("open", "");
      if (frame) node.focus();
    },
  };
}

function projectSelect(label, entries, value, emptyLabel = "Default") {
  const select = el("select", { class: "input", "aria-label": label },
    el("option", { value: "" }, emptyLabel),
    entries.map(({ name, label }) => el("option", { value: name }, label || name)));
  select.value = value ?? "";
  return select;
}

export function openProjectDialog(root, { catalog, project, projects = [], trigger, onSave }) {
  const name = el("input", { class: "input", "aria-label": "Name", required: true, readOnly: !!project, value: project?.name });
  const label = el("input", { class: "input", "aria-label": "Label", value: project?.label });
  const place = projectSelect("Place", catalog.places ?? [], project?.place ?? catalog.places?.[0]?.name, "Choose a place");
  place.required = true;
  const folder = el("input", { class: "input", "aria-label": "Folder", required: true, value: project?.folder });
  const model = selectInput(project?.model ?? "", [{ value: "", label: "Default" }, ...modelChoices(catalog)],
    { "aria-label": "Default model" });
  const effort = modelEffortInput(catalog, model, project?.effort);
  const toolset = projectSelect("Default toolset", catalog.toolsets ?? [], project?.toolset);
  const approval = projectSelect("Default approval", allowedPresets(catalog)
    .map(({ id, label }) => ({ name: id, label })), project?.approval);
  const status = el("p", { class: "hint", role: "status" });
  // The shared folder dialog browses whichever Place is chosen now, so the loader looks it up on every call.
  const browse = pathPicker(folder, {
    directories: true, loader: (path) => placeFolderLoader(place.value)(path), recover: null, title: "Choose a folder",
  });
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save project");
  const cancel = el("button", { class: "btn btn-ghost", type: "button", onclick: () => panel.close() }, "Close");

  let revision = 0;
  async function checkFolder() {
    const current = ++revision;
    status.textContent = "";
    if (!place.value || !folder.value.trim()) return;
    try {
      await api.placeFolders(place.value, folder.value.trim());
    } catch (err) {
      if (current === revision && !save.disabled) {
        status.textContent = err.status === 404 ? "Folder will be created" : err.message;
      }
    }
  }

  // Browse needs a Place to list; its label names the chosen one.
  const browseButton = browse.querySelector("button");
  function syncBrowse() {
    browseButton.disabled = !place.value;
    browseButton.setAttribute("aria-label", place.value ? `Browse folders in ${place.value}` : "Choose a place to browse its folders");
  }
  syncBrowse();
  place.addEventListener("change", () => {
    folder.value = "";
    syncBrowse();
    void checkFolder();
  });
  folder.addEventListener("change", checkFolder);

  async function submit(event) {
    event.preventDefault();
    if (save.disabled || !name.value.trim() || !place.value || !folder.value.trim()) return;
    ++revision;
    save.disabled = true;
    status.textContent = "";
    try {
      const result = await api.putProject(name.value.trim(), {
        label: label.value.trim() || name.value.trim(), place: place.value, folder: folder.value.trim(),
        model: model.value || null, effort: effort.value || null, toolset: toolset.value || null, approval: approval.value || null,
        pinned: project?.pinned ?? false, position: project ? project.position ?? 0 : newProjectPosition(projects),
      });
      onSave(result.project);
      status.textContent = result.created ? `Folder created: ${result.project.folder}` : "Project saved";
      for (const field of [name, label, place, folder, model, effort, toolset, approval, ...browse.querySelectorAll("button")]) field.disabled = true;
      cancel.focus();
    } catch (err) {
      status.textContent = err.message;
      save.disabled = false;
    }
  }

  // Stacked labels over full-width controls: the project form is mostly paths and names.
  const row = (title, control, field = control) => settingRow({ label: title, control, field });
  const names = el("div", { class: "chat-setting-grid" }, row("Name", name), row("Label", label));
  const defaults = el("div", { class: "chat-setting-grid" },
    row("Default model", model), row("Effort", effort), row("Default toolset", toolset), row("Default approval", approval));
  const form = el("form", { class: "chat-settings-form chat-project-form chat-settings-stacked", onsubmit: submit },
    dialogBody(names, row("Place", place), row("Folder", browse, folder), defaults, status), dialogActions({ save, cancel }));
  const panel = dialog(project ? "Edit project" : "New project", trigger, form, { className: "chat-settings-dialog" });
  panel.open(root);
  return panel.close;
}

export function openMoveProjectDialog(root, { projects, project, onMove }) {
  const select = projectSelect("Project", projects, project, "No project");
  const move = el("button", { class: "btn btn-primary", type: "button", onclick: async () => {
    move.disabled = true;
    status.textContent = "";
    try {
      if (await onMove(select.value || null)) panel.close();
    } catch (err) {
      status.textContent = err.message;
    } finally {
      move.disabled = false;
    }
  } }, "Move");
  const status = el("p", { class: "hint", role: "status" });
  const cancel = el("button", { class: "btn", type: "button", onclick: () => panel.close() }, "Cancel");
  const panel = dialog("Move to project", document.activeElement,
    el("div", { class: "stack chat-project-move" }, el("label", {}, "Project", select), status,
      el("div", { class: "inline-form" }, move, cancel)));
  panel.open(root);
  return panel.close;
}
