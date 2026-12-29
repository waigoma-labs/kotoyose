// Alias property rows, shared fields and mode-specific controls.

import { el } from "../../core/dom.js";
import { placementChoices } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { effortStepsFor } from "../../core/model-catalog.js";
import { checkbox, segmentedControl, selectInput, textInput } from "../../components/form.js";
import { childMcpNote, mcpOptions } from "../../components/child-mcps.js";
import { descriptionField, itemList, pickerButton, propertyRows } from "../../components/settings-parts.js";
import { pathPicker } from "../../components/path-picker.js";
import { childHomeFolderLoader } from "../../components/place-folder-loader.js";
import { pathListEditor } from "../../components/path-list-editor.js";
import { SKILLS_MODES, SKILLS_MODE_SHORT_LABELS } from "../../core/skills-modes.js";
import { APPROVAL_NAMES } from "../chat/selection/selection-model.js";
import { presetChoices } from "../library-components/component-model.js";
import { effortLabel } from "../../components/model-label.js";
import { composeModelField, flatModelField } from "./model-field.js";
import { ALIAS_FORMS, aliasFormOf, composeAliasBody, flatAliasBody } from "./alias-model.js";
import { ALIAS_REFERENCES, aliasUses, referenceEntries } from "./uses.js";

const FLAT = ["flat"];
const COMPOSE = ["compose"];
const BOTH = ["flat", "compose"];
const choices = (values) => values.map((value) => ({ value, label: value }));
const change = (node) => node.dispatchEvent(new Event("change", { bubbles: true }));

function inputControl(label, value, { number = false, placeholder = null } = {}) {
  const input = textInput(value ?? "", {
    "aria-label": label,
    type: number ? "number" : "text", min: number ? 0 : null, placeholder,
  }, { mono: !number });
  return { node: input, input, read: () => {
    const raw = input.value.trim();
    return !raw ? null : number ? Number(raw) : raw;
  } };
}

function segments(label, initial, options) {
  const node = el("div", {});
  let value = initial;
  const update = (entries, selected = value) => {
    value = selected;
    const available = entries.some((entry) => entry.value === value);
    node.replaceChildren(segmentedControl({
      label, size: "sm", value,
      options: available ? entries : [...entries, { value, label: t`${value} (not offered)` }],
      onChange: (next) => { value = next; change(node); },
    }));
  };
  update(options);
  return { node, read: () => value, update };
}

function workingDirectoryPicker(input, place) {
  if (!place.startsWith("child:")) return pathPicker(input, { directories: true });
  const name = place.slice("child:".length);
  const where = `on ${name} (child)`;
  return pathPicker(input, {
    directories: true, loader: childHomeFolderLoader(name), where, browseWhere: `folders ${where}`, recover: null,
  });
}

/** Build the alias editor and read its PUT body in the active mode. */
export function aliasForm(value, { config = {}, children = [], catalog = null, mcpStatus = null, tags = null, isNew = false } = {}) {
  const compose = value.compose || {};
  const controls = [];
  let current = aliasFormOf(value);
  const register = (modes, key, field) => {
    const control = { ...field, key, modes };
    controls.push(control);
    return control;
  };
  const text = (modes, key, label, initial, options) => register(modes, key, inputControl(label, initial, options));
  const select = (key, label, initial, options) => {
    const node = selectInput(initial, options, { "aria-label": label });
    return register(FLAT, key, { node, read: () => node.value });
  };
  const toggle = (key, label) => {
    const node = checkbox(value[key], { "aria-label": label });
    return register(FLAT, key, { node, read: () => node.checked });
  };
  const picker = (modes, key, label, initial, options, onChange = () => {}) => {
    const node = pickerButton({ label, value: initial, options, onChange });
    return register(modes, key, { node, read: () => node.value });
  };
  const description = descriptionField(value.description);
  register(BOTH, "description", { node: description, read: () => description.value.trim() || null });
  const toolsets = [...new Set([...(catalog?.toolsets || []).map(({ name }) => name), ...Object.keys(config.toolsets || {})])];
  const selectedToolset = () => {
    const name = toolset.read();
    const entry = config.toolsets?.[name] ?? catalog?.toolsets?.find((item) => item.name === name);
    return name ? { ...entry, name } : null;
  };
  const places = choices((catalog?.places || []).map(({ name }) => name));
  const model = register(COMPOSE, "model", composeModelField(compose.model, catalog,
    () => { effort.update(effortOptions(composeSteps()), ""); showForm(current); }));
  const flatModel = register(FLAT, "model", flatModelField(value, config, catalog, isNew, updateFlatThinking));
  const namedPlace = picker(COMPOSE, "named_place", t("Named place"), compose.place ?? places[0]?.value ?? "", places);
  const place = picker(FLAT, "place", t("Place"), value.place || "local", choices([...placementChoices(["local", "isolated"]), ...(children ?? []).map(({ name }) => `child:${name}`)]),
    (next) => {
      const updated = workingDirectoryPicker(cwd.input, next);
      folder.replaceWith(updated);
      folder = updated;
    });
  const cwd = text(FLAT, "cwd", t("Working directory"), value.cwd, { placeholder: t("Working directory") });
  let folder = workingDirectoryPicker(cwd.input, place.read());
  const toolset = picker(COMPOSE, "toolset", t("Toolset"), compose.toolset ?? "", [{ value: "", label: t("None") }, ...choices(toolsets)],
    () => { composeApproval.update(approvals(selectedToolset()?.approval)); updateUses(); });

  const effortOptions = (steps) => [{ value: "", label: t("Default") }, ...steps.map((value) => ({ value, label: effortLabel(value) }))];
  const composeSteps = () => effortStepsFor(catalog, model.read());
  function updateFlatThinking() {
    reasoning.update(effortOptions(flatModel.steps()));
    showForm(current);
  }
  const effort = segments(t("Thinking"), compose.effort ?? "", effortOptions(composeSteps()));
  const reasoning = segments(t("Thinking"), value.reasoning_effort || "", effortOptions(flatModel.steps()));
  const composeEffort = register(COMPOSE, "effort", effort);
  const flatEffort = register(FLAT, "reasoning_effort", { ...reasoning, read: () => reasoning.read() || null });

  const presets = presetChoices(catalog).slice(1).map((option) => ({ ...option, label: APPROVAL_NAMES[option.value] ?? option.label }));
  const approvals = (inherited) => {
    const id = inherited || catalog?.default_preset;
    const label = APPROVAL_NAMES[id] ?? presets.find(({ value }) => value === id)?.label ?? id ?? t("server default");
    return [{ value: "", label: t`Default · ${label}` }, ...presets];
  };
  const composeApproval = segments(t("Approval"), compose.approval ?? "", approvals(selectedToolset()?.approval));
  let preserveNullApproval = compose.approval === null;
  composeApproval.node.addEventListener("change", () => { preserveNullApproval = false; });
  const composePreset = register(COMPOSE, "compose_approval", { ...composeApproval, read: () => composeApproval.read() || null });
  const flatApproval = segments(t("Approval"), value.approval_preset ?? "", approvals());
  const flatPreset = register(FLAT, "approval_preset", { ...flatApproval, read: () => flatApproval.read() || undefined });

  const references = ALIAS_REFERENCES.map(({ key, kind, ...list }) => {
    const entries = referenceEntries(config, key);
    const options = Object.entries(entries).map(([value, entry]) => ({
      value, label: value, description: entry?.description, tag: tags?.[kind]?.[value]?.[0],
    }));
    const extra = key === "mcps"
      ? { options: mcpOptions(options, children), describe: (reference) => childMcpNote(reference, children) } : { options };
    return register(FLAT, key, itemList({ ...list, ...extra, items: [...new Set(value[key] ?? [])] }));
  });
  const skillsMode = register(FLAT, "skills_mode", segments(t("Skills mode"), value.skills_mode || "index",
    SKILLS_MODES.map((value) => ({ value, label: SKILLS_MODE_SHORT_LABELS[value] }))));
  const preview = el("div", {});
  const updateUses = () => preview.replaceChildren(aliasUses({ toolset: selectedToolset(), config, mcpStatus, children }));
  updateUses();
  const ownLists = el("section", { class: "sub-section" }, el("h3", { class: "sub-title" }, t("What it can use")),
    references.map(({ node }) => node));

  const timeout = text(BOTH, "timeout_seconds", t("Time limit (seconds)"), value.timeout_seconds, { number: true });
  const fixed = text(BOTH, "fixed_conversation_key", t("Fixed conversation"), value.fixed_conversation_key);
  const surface = select("surface", t("Surface"), value.surface || "read", catalog?.surfaces || []);
  const approvalMode = select("approval", t("Approval mode"), value.approval || "auto", catalog?.approval_modes || []);
  const override = toggle("allow_cwd_override", t("Allow callers to choose the folder"));
  const roots = register(FLAT, "cwd_allowed_roots", pathListEditor({
    value: value.cwd_allowed_roots, itemLabel: t("Allowed root"), placeholder: "/path/to/workspace",
    addLabel: t("Add root"), emptyText: t("No roots."),
  }));
  const bare = toggle("bare", t("Bare mode"));
  const formSwitch = segmentedControl({ label: t("Tools from"), options: ALIAS_FORMS, value: current, size: "sm",
    onChange: (mode) => { current = mode; showForm(mode); change(formSwitch); } });

  const rows = [];
  const row = (label, control, content = control.node, visible = () => true) => {
    const node = propertyRows([{ label, control: content }]);
    rows.push({ node, modes: control.modes, visible });
    return node;
  };
  const thinkingRows = [
    row(t("Thinking"), composeEffort, effort.node, () => composeSteps().length > 0 || !!effort.read()),
    row(t("Thinking"), flatEffort, reasoning.node, () => flatModel.steps().length > 0 || !!reasoning.read()),
  ];
  const sections = [
    propertyRows([{ label: t("Tools from"), control: formSwitch }]),
    row(t("Model"), model), row(t("Model"), flatModel),
    ...thinkingRows,
    row(t("Runs on"), namedPlace),
    row(t("Runs on"), place, el("div", { class: "inline-row" }, place.node, folder)),
    row(t("Approval"), composePreset), row(t("Approval"), flatPreset),
    row(t("Toolset"), toolset),
    preview, ownLists,
    el("details", { class: "sub-section" }, el("summary", { class: "sub-title" }, t("Advanced")),
      el("div", { class: "details-body" },
        row(t("Time limit (seconds)"), timeout), row(t("Fixed conversation"), fixed), row(t("Surface"), surface),
        row(t("Approval mode"), approvalMode), row(t("Allow callers to choose the folder"), override),
        row(t("Allowed roots"), roots), row(t("Bare mode"), bare), row(t("Skills mode"), skillsMode))),
  ];

  function showForm(mode) {
    for (const control of controls) control.node.hidden = !control.modes.includes(mode);
    flatModel.show(mode === "flat");
    for (const { node, modes, visible } of rows) node.hidden = !modes.includes(mode) || !visible();
    preview.hidden = mode !== "compose";
    ownLists.hidden = mode !== "flat";
  }
  for (const control of [effort, reasoning]) control.node.addEventListener("change", () => showForm(current));
  showForm(current);

  const body = () => {
    const entries = controls.filter(({ modes }) => modes.includes(current)).map(({ key, read }) => [key, read()]);
    if (current === "flat") return flatAliasBody([...entries, ["connection", flatModel.connection()]]);
    const { named_place, compose_approval, ...fields } = Object.fromEntries(entries);
    const result = composeAliasBody({ ...fields, place: named_place, approval: compose_approval });
    // The shared builder omits Default. Keep an explicit null from the saved reference.
    if (preserveNullApproval) result.compose.approval = null;
    return result;
  };
  return { sections, body, description };
}
