import { t } from "../../../core/i18n.js";
import { groupByTag } from "../../../core/tag-view.js";
import { effortStepsFor, findModel, notOfferedNote } from "../../../core/model-catalog.js";
import { effortLabel, modelLabel } from "../../../components/model-label.js";
import { HOST, folderChipLabel, machineOf, worktreeOf } from "./folder-model.js";
import { workspaceUse } from "./workspace-model.js";

export { effortStepsFor };

export const SELECTION_MODE = Object.freeze({ COMPOSE: "compose", ALIAS: "alias" });
const byName = (list, name) => list?.find((item) => item.name === name);
const combo = (catalog, name) => byName(catalog?.combos, name);
const known = (catalog, name) => findModel(catalog, name) || combo(catalog, name);
const usable = (model, place) => Boolean(model?.places?.[place]?.connection);
const firstPlace = (catalog) => catalog?.places?.[0]?.name ?? null;
export { providerLabel } from "../../../components/model-label.js";

export function lastCompletedTurnModel(turns) {
  return turns?.findLast((turn) => ["completed", "done_unread"].includes(turn.status?.trim().toLowerCase()) && turn.model)?.model ?? null;
}

/**
 * The connections that can run `ref` at `place`, in the server's order of preference (the first is its default).
 * None without a place.
 */
export function connectionsAt(catalog, ref, place) {
  if (!place) return [];
  return (findModel(catalog, ref)?.connections ?? []).filter(({ places }) => places?.includes(place));
}

/**
 * The connection a conversation's settings store (null: it ran without choosing one), or undefined when the
 * settings say nothing about it (a new chat's defaults).
 */
export function storedConnection(settings) {
  return settings && Object.hasOwn(settings, "connection") ? settings.connection ?? null : undefined;
}

/** `connection` when it can run `model` at `place`, else null (the server's default then runs it). */
const offeredConnection = (catalog, model, place, connection) =>
  connectionsAt(catalog, model, place).some(({ name }) => name === connection) ? connection : null;

/** The connection that will run a model selection: the chosen one, else the server's default. Null for an alias. */
export function effectiveConnection(sel, catalog) {
  if (sel?.mode === SELECTION_MODE.ALIAS) return null;
  const offered = connectionsAt(catalog, sel?.model, sel?.place);
  return offered.find(({ name }) => name === sel.connection) ?? offered[0] ?? null;
}

function compose(catalog, fields) {
  const toolset = fields.toolset ?? null;
  const place = fields.place ?? firstPlace(catalog);
  return {
    mode: SELECTION_MODE.COMPOSE, alias: null, model: fields.model ?? null,
    effort: effortStepsFor(catalog, fields.model).includes(fields.effort) ? fields.effort : null,
    connection: offeredConnection(catalog, fields.model, place, fields.connection),
    toolset, place, folder: fields.cwd ?? fields.folder ?? null,
    approval: fields.approval ?? byName(catalog?.toolsets, toolset)?.approval ?? catalog?.default_preset ?? null,
    project: fields.project ?? null,
    noFolder: fields.noFolder === true, trainingWorkspace: fields.trainingWorkspace === true,
    trainingFiles: fields.trainingFiles === true,
  };
}

export function chooseAlias(sel, catalog, name) {
  const alias = byName(catalog.aliases, name);
  if (!alias) return sel;
  const parts = alias.compose ?? {};
  const place = parts.place ?? alias.place ?? byName(catalog.places, alias.placement)?.name ?? null;
  return {
    ...compose(catalog, {
      ...parts, model: parts.model ?? alias.model_ref ?? alias.combo,
      place,
      approval: parts.approval ?? alias.approval_preset,
      project: sel.project,
      folder: !place || place === sel.place ? sel.folder : null,
      noFolder: sel.noFolder, trainingWorkspace: sel.trainingWorkspace, trainingFiles: sel.trainingFiles,
    }),
    place,
    alias: name, mode: SELECTION_MODE.ALIAS,
  };
}

/**
 * The selection a chat opens with. A conversation reopens on the connection it stored for its model (none included:
 * the connection sent is part of the CLI session's resume key); a new chat starts from `rememberedConnection(ref)`,
 * the connection last chosen for the model in this browser. In a `fresh` chat an approval nobody chose is Auto where
 * the model's tool has it; a conversation that exists keeps the server's default.
 */
export function initialSelection({
  catalog, sessionSettings: settings, project, lastCompletedModel, turns, preferred, rememberedConnection = () => null, fresh = false,
} = {}) {
  const projectName = settings?.project ?? project?.name ?? null;
  const preferredModel = findModel(catalog, preferred);
  const preferredPlace = catalog?.places?.find(({ name }) => usable(preferredModel, name))?.name;
  const place = settings?.place ?? project?.place
    ?? (!settings?.model && !project?.model ? preferredPlace : null) ?? firstPlace(catalog);
  const fallback = catalog?.models?.find((model) => usable(model, place))?.model_ref
    ?? catalog?.combos?.[0]?.name;
  const saved = settings?.alias ?? (!settings?.model && !project?.model
    ? [lastCompletedModel ?? lastCompletedTurnModel(turns), preferred].find((name) => byName(catalog?.aliases, name))
    : null);
  const fields = { ...project, ...settings, place, project: projectName };
  if (byName(catalog?.aliases, saved)) {
    const selection = chooseAlias(compose(catalog, fields), catalog, saved);
    return { ...selection, folder: fields.cwd ?? fields.folder ?? selection.folder, approval: fields.approval ?? selection.approval };
  }
  const model = [settings?.model, project?.model, preferred].find((name) => known(catalog, name)) ?? fallback;
  if (!model && catalog?.aliases?.length) return chooseAlias(compose(catalog, fields), catalog, catalog.aliases[0].name);
  const selection = compose(catalog, {
    ...fields, model,
    effort: settings?.model === model ? settings?.reasoning_effort ?? settings?.effort : project?.effort,
    connection: storedConnection(settings) !== undefined && settings.model === model
      ? storedConnection(settings) : rememberedConnection(model),
  });
  const chosen = fields.approval ?? byName(catalog?.toolsets, selection.toolset)?.approval;
  return fresh && !chosen ? withDefaultApproval(selection, catalog) : selection;
}

/** The approval of a new chat: Auto where the model's tool has it, else the server's default. `approvalDefault` marks
 * it as not chosen by anyone, so it follows the model until the first message. */
function withDefaultApproval(sel, catalog) {
  const offered = allowedPresets(catalog ?? {}).some(({ id }) => id === AUTO_PRESET);
  const approval = offered && autoSupported(sel, catalog) ? AUTO_PRESET : catalog?.default_preset ?? null;
  return sel.approvalDefault && sel.approval === approval ? sel : { ...sel, approval, approvalDefault: true };
}

function edit(sel, fields) {
  if (Object.entries(fields).every(([key, value]) => sel[key] === value)) return sel;
  return { ...sel, ...fields, mode: SELECTION_MODE.COMPOSE };
}

const supportedEffort = (catalog, model, effort) => effortStepsFor(catalog, model).includes(effort) ? effort : null;

/** The fields of a selection of `model`: the current model keeps its own, a different one starts from `remembered`. */
function modelFields(sel, catalog, model, remembered = {}) {
  const place = sel.place ?? firstPlace(catalog);
  const same = model === sel.model;
  return {
    model, place,
    effort: same ? sel.effort : supportedEffort(catalog, model, remembered.effort),
    connection: offeredConnection(catalog, model, place, same ? sel.connection : remembered.connection),
  };
}

/**
 * Select a model; a different model starts from `remembered` (its last effort) and `rememberedConnection`, each
 * falling back to the default when no longer offered.
 */
export function chooseModel(sel, catalog, model, remembered = null, rememberedConnection = null) {
  if (!known(catalog, model)) return sel;
  return edit(sel, modelFields(sel, catalog, model, { effort: remembered, connection: rememberedConnection }));
}

/** Select a model together with one of its efforts (null is Default). */
export function chooseModelEffort(sel, catalog, model, effort, rememberedConnection = null) {
  if (!known(catalog, model)) return sel;
  return edit(sel, { ...modelFields(sel, catalog, model, { connection: rememberedConnection }), effort: supportedEffort(catalog, model, effort) });
}

/** Select a model together with the connection that runs it at the selected place. */
export function chooseModelConnection(sel, catalog, model, connection, rememberedEffort = null) {
  if (!known(catalog, model)) return sel;
  const fields = modelFields(sel, catalog, model, { effort: rememberedEffort });
  return edit(sel, { ...fields, connection: offeredConnection(catalog, model, fields.place, connection) });
}

export const chooseEffort = (sel, catalog, effort) => edit(sel, { effort: supportedEffort(catalog, sel.model, effort) });
export const chooseFolder = (sel, _catalog, folder) => ({ ...sel, folder: folder?.trim() || null, noFolder: false });
/** Run without a folder: no cwd is sent for this conversation. */
export const chooseNoFolder = (sel) => ({ ...sel, folder: null, noFolder: true });
/** The consent to give the folder to a model that may train on the data (per conversation, off by default). */
export const chooseTrainingWorkspace = (sel, _catalog, allowed) => ({ ...sel, trainingWorkspace: allowed === true });
export const chooseApproval = (sel, _catalog, approval) => {
  const next = edit(sel, { approval });
  return next.approvalDefault ? { ...next, approvalDefault: false } : next;
};
export const chooseToolset = (sel, _catalog, toolset) => edit(sel, { toolset });
export const clearAlias = (sel) => ({ ...sel, alias: null, mode: SELECTION_MODE.COMPOSE });

export function choosePlace(sel, catalog, place) {
  if (sel.place === place) return sel;
  const model = combo(catalog, sel.model) || usable(findModel(catalog, sel.model), place)
    ? sel.model : catalog.models?.find((item) => usable(item, place))?.model_ref ?? null;
  const same = model === sel.model;
  return edit(sel, {
    place, folder: null, noFolder: false, model, effort: same ? sel.effort : null,
    connection: same ? offeredConnection(catalog, model, place, sel.connection) : null,
  });
}

/** The group of the combos in `modelGroups`; every other group is a provider. */
export const COMBOS_GROUP = t("Combos");

export function modelGroups(catalog, place) {
  const groups = new Map();
  for (const model of catalog.models ?? []) {
    const provider = model.provider;
    if (!groups.has(provider)) groups.set(provider, []);
    groups.get(provider).push({
      name: model.model_ref, label: modelLabel(model),
      disabled: Boolean(place && !usable(model, place)), reason: model.places?.[place]?.error,
      // The server lists each family's newest models first; the rest come after them.
      older: model.latest_in_family === false,
    });
  }
  if (catalog.combos?.length) groups.set(COMBOS_GROUP, catalog.combos.map(({ name }) => ({ name, label: name })));
  return Array.from(groups, ([provider, models]) => ({ provider, models }));
}

export function savedGroups(catalog, tagsResponse) {
  const aliases = catalog.aliases ?? [];
  const tags = Object.fromEntries(aliases.map(({ name, tags }) => [name, tags ?? tagsResponse?.tags?.alias?.[name]]));
  return groupByTag(aliases.map(({ name }) => name), tags).map(({ tag, names }) => ({
    tag: tag === t("Untagged") ? t("No tag") : tag, items: names.map((name) => ({ name })),
  }));
}

export function validateSelection(sel, catalog) {
  if (sel?.mode === SELECTION_MODE.ALIAS) {
    if (!byName(catalog?.aliases, sel.alias)) return [t("Choose a model")];
    return sel.approval === AUTO_PRESET && !autoSupported(sel, catalog) ? [t`Auto approval: ${AUTO_UNSUPPORTED.toLowerCase()}`] : [];
  }
  if (!known(catalog, sel?.model)) return [t("Choose a model")];
  if (!sel.place) return [t("Choose a place")];
  if (sel.approval === AUTO_PRESET && !autoSupported(sel, catalog)) return [t`Auto approval: ${AUTO_UNSUPPORTED.toLowerCase()}`];
  const model = findModel(catalog, sel.model);
  if (model && !usable(model, sel.place)) return [model.places?.[sel.place]?.error ?? t("Choose a model")];
  return [];
}

/** What the model that will run the turn says about folders (see `workspaceUse`). Without a catalog: a plain folder. */
export function workspaceOf(sel, catalog) {
  const named = sel?.mode === SELECTION_MODE.ALIAS;
  const aliasView = named ? byName(catalog?.aliases, sel.alias) : null;
  const connection = named ? null : effectiveConnection(sel, catalog);
  const source = named ? aliasView : connection;
  const place = byName(catalog?.places, sel?.place);
  return workspaceUse({
    traits: source
      ? { usesWorkspace: source.uses_workspace, dataPolicy: source.data_policy, workspaceConsent: source.workspace_consent }
      : null,
    onHost: !place || machineOf(place) === HOST,
    noFolder: sel?.noFolder === true, consent: sel?.trainingWorkspace === true, placeFolder: Boolean(place?.cwd),
    filesConsent: sel?.trainingFiles === true,
    hasFolder: Boolean(sel?.folder),
  });
}

/** Why a folder cannot be chosen on `placeName` for the selected model (null: it can). Child places are never locked. */
export function folderLock(sel, catalog, placeName) {
  return workspaceOf({ ...sel, place: placeName }, catalog).locked;
}

/**
 * Whether moving a conversation's last run target to the selected place keeps it in the same conversation. True only
 * for a model that does not use folders (an API model: the server rebuilds its history from every turn, with no
 * session keyed by place) whose turn stays on the Host with the same effective connection. Models, aliases and
 * every other place change go on forking.
 */
export function placeChangeKeepsConversation(previous, sel, catalog) {
  if (previous?.mode !== SELECTION_MODE.COMPOSE || sel?.mode !== SELECTION_MODE.COMPOSE || previous.name !== sel.model) return false;
  const onHost = (name) => { const place = byName(catalog?.places, name); return Boolean(place) && machineOf(place) === HOST; };
  if (!onHost(previous.place) || !onHost(sel.place)) return false;
  const before = effectiveConnection({ ...previous, model: previous.name }, catalog);
  const after = effectiveConnection(sel, catalog);
  return Boolean(before && after) && before.name === after.name && workspaceOf(sel, catalog).kind === "none";
}

/**
 * The request fields of a selection. With the catalog, the folder is left out when the model does not use it or
 * may train on it (unless this conversation allowed that), and the consent travels in `selection` for that send only.
 */
export function requestFields(sel, catalog = null) {
  const { approval, project, alias, model, toolset, place, folder, effort, connection } = sel ?? {};
  const use = catalog ? workspaceOf(sel, catalog) : null;
  const cwd = (use ? use.sendCwd : sel?.noFolder !== true) ? folder : null;
  const consent = use?.sendConsent ? { allow_training_workspace: true } : {};
  if (sel?.mode === SELECTION_MODE.ALIAS) return { model: alias ?? "", selection: { approval, project, ...consent }, cwd };
  if (!model) return { model: "", selection: { approval, project, ...consent }, cwd };
  const selectedEffort = model.includes("/") ? effort : null;
  return {
    model: model && place ? `adhoc:${model}/${toolset || "-"}/${place}${selectedEffort ? `@${selectedEffort}` : ""}` : "",
    selection: {
      model, toolset, place, approval, project,
      ...(selectedEffort ? { effort: selectedEffort } : {}), ...(connection ? { connection } : {}), ...consent,
    },
    cwd,
  };
}

/**
 * What a send runs: the alias, or the model at its place with the connection it asks for (null: the server's
 * default). The connection asked for, not the one that runs, is what the CLI session resumes by.
 */
export function runTarget(sel) {
  const { mode, alias, model, place, connection } = sel;
  const named = mode === SELECTION_MODE.ALIAS;
  return { mode, name: named ? alias : model, place, connection: named ? null : connection ?? null };
}

export function runTargetForModel(model, catalog) {
  if (!model) return null;
  if (model.startsWith("adhoc:")) {
    const parts = model.slice(6).split("/");
    // The last part is `<place>[@<effort>][#<connection>]`; the server adds the connection when one was asked for.
    const [last, connection] = (parts.pop() ?? "").split("#");
    parts.pop();
    return { mode: SELECTION_MODE.COMPOSE, name: parts.join("/"), place: last.split("@")[0],
      ...(connection ? { connection } : {}) };
  }
  return { mode: SELECTION_MODE.ALIAS, name: model, place: byName(catalog?.aliases, model)?.place ?? null };
}

export const APPROVAL_NAMES = {
  "read-only": t("Read only"), "ask-all": t("Ask all"), "edit-auto": t("Auto edit"),
  "edit-auto-ask": t("Auto edit, ask"), auto: t("Auto"), full: t("Full"),
};

/** What each one allows, in a line (the words of the Host's catalog). */
export const APPROVAL_TITLES = {
  "read-only": t("Read only"), "ask-all": t("Ask for everything but reads"), "edit-auto": t("Auto edit, no commands"),
  "edit-auto-ask": t("Auto edit, ask for the rest"), auto: t("Auto (provider reviews risky actions)"), full: t("Allow everything"),
};

// Short chip labels for narrow screens, chosen by the approval value, not by the width.
// Each value gets its own label (5 characters at most), taken from the words of its full label.
export const APPROVAL_SHORT = Object.freeze({
  "read-only": t("Read"), "ask-all": t("Ask"), ask: t("Ask"), "edit-auto": t("Edit"), "edit-auto-ask": t("Edit?"), auto: t("Auto"), full: t("Full"),
});

/** The short approval label: the mapped name, else the first word of the label. */
export function approvalShortLabel(approval, label) {
  return APPROVAL_SHORT[approval] ?? String(label ?? "").split(" ")[0];
}

export function chipLabels(sel, catalog) {
  const model = findModel(catalog, sel?.model);
  const label = model ? modelLabel(model) : sel?.model ?? t("Choose model");
  const approval = sel?.approval ?? catalog?.default_preset;
  // The server opens the place's own folder when no cwd is sent, so "No folder" shows it for a model that may use it.
  const placeFolder = byName(catalog?.places, sel?.place)?.cwd;
  const use = workspaceOf(sel, catalog);
  // A folder the model will not get shows as none; the choice stays in the selection for when the consent is given.
  const folderPath = use.kind === "withheld" && !use.sendCwd ? null
    : sel?.noFolder ? (use.kind === "normal" ? placeFolder : null) : sel?.folder ?? placeFolder;
  // A worktree keeps its repository's name in the chip; its own name goes beside it.
  const worktree = worktreeOf(folderPath);
  const folderName = folderPath ? worktree?.folder ?? folderChipLabel(folderPath) : null;
  return {
    model: [label, effortLabel(sel?.effort)].filter(Boolean).join(" "),
    // Set when the selected model is no longer offered by its provider's CLI; the chat still opens on it.
    modelWarning: notOfferedNote(model),
    // A model run with an API key is billed per token: the chip says so.
    billing: effectiveConnection(sel, catalog)?.auth === "api_key" ? "API" : null,
    toolset: sel?.toolset ?? t("No toolset"),
    place: sel?.place ?? t("Choose place"),
    folder: folderPath ?? t("No folder"),
    // The folder as the chip names it; null when there is none.
    folderName: folderName ?? (sel?.noFolder ? t("No folder") : null),
    worktree: sel?.place ? worktree?.name ?? null : null,
    approval: APPROVAL_NAMES[approval] ?? approval ?? t("Default approval"),
    // The whole folder chip: "No folder" stands alone (no place name appended), otherwise "folder · place".
    folderChip: !sel?.place ? t("Choose folder") : !folderPath && (sel?.noFolder || use.kind === "withheld") ? t("No folder")
      : [folderName, sel.place].filter(Boolean).join(" · "),
  };
}

export function settingsPatch(sel) {
  const named = sel?.mode === SELECTION_MODE.ALIAS;
  return {
    alias: named ? sel.alias : null, model: named ? null : sel?.model ?? null,
    toolset: named ? null : sel?.toolset ?? null, place: sel?.place ?? null,
    cwd: sel?.folder ?? null, reasoning_effort: sel?.effort ?? null,
    approval: sel?.approval ?? null, project: sel?.project ?? null,
  };
}

export function allowedPresets(catalog) {
  return (catalog.presets ?? []).filter(({ id, ceiling }) => (id !== "full" && id !== "auto" && ceiling !== "full") || catalog.allow_full === true)
    .map((preset) => ({ ...preset, label: APPROVAL_NAMES[preset.id] ?? preset.label }));
}

export const AUTO_PRESET = "auto";
export const AUTO_HINT = t("The provider reviews risky actions");
export const AUTO_UNSUPPORTED = t("Not supported by this connection");

/**
 * Whether the run target of `sel` has the provider's own auto mode (`auto_mode: "native"` on the alias or on the
 * connection that runs the model). A target without that information (a combo, no connection) does not count.
 */
export function autoSupported(sel, catalog) {
  if (sel?.mode === SELECTION_MODE.ALIAS) return byName(catalog?.aliases, sel.alias)?.auto_mode === "native";
  const connection = effectiveConnection(sel, catalog);
  const mode = connection ? catalog?.auto_mode?.[connection.name] ?? connection.auto_mode : null;
  return mode === "native";
}

/**
 * `next` after a change of run target: Auto does not survive a target that cannot run it. It falls back to the
 * approval the selection had before (when that was not Auto), else the default preset. In a `fresh` chat an approval
 * nobody chose simply becomes the new target's own default.
 * @returns {{ selection: object, fellBack: boolean }}
 */
export function settleAutoApproval(previous, next, catalog, { fresh = false } = {}) {
  if (fresh && next?.approvalDefault) return { selection: withDefaultApproval(next, catalog), fellBack: false };
  if (next?.approval !== AUTO_PRESET || autoSupported(next, catalog)) return { selection: next, fellBack: false };
  const before = previous?.approval && previous.approval !== AUTO_PRESET ? previous.approval : catalog?.default_preset ?? null;
  return { selection: { ...next, approval: before }, fellBack: true };
}

/**
 * The selection a new chat opens with when its default alias can no longer be used. Whatever `base` brought
 * (another alias, a Full approval, a folder) is narrowed to what is safe to show: no alias, an approval that is
 * never Full, and the place's own folder. The caller blocks Send until the owner picks again.
 */
export function unavailableDefaultSelection(base, catalog) {
  const presetIds = (catalog?.presets ?? []).map((preset) => preset.id ?? preset);
  const narrowest = presetIds.includes("read-only") ? "read-only" : "ask-all";
  const approval = base.approval && base.approval !== "full" ? base.approval : narrowest;
  // Another alias's toolset, effort and connection are not the model's own defaults: they go with it.
  const fromAlias = base.mode === SELECTION_MODE.ALIAS;
  return {
    ...base, alias: null, mode: SELECTION_MODE.COMPOSE, approval, project: null, toolset: null,
    noFolder: false, trainingWorkspace: false, trainingFiles: false,
    ...(fromAlias && { effort: null, connection: null }),
    folder: byName(catalog?.places, base.place)?.cwd ?? null,
  };
}
