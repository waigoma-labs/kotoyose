import assert from "node:assert/strict";
import { test } from "node:test";
import { catalogRefs } from "../../../core/model-catalog.js";
import {
  allowedPresets, initialSelection, lastCompletedTurnModel, chooseModel, chooseModelEffort, chooseEffort,
  chooseApproval, chooseToolset, choosePlace, chooseFolder, chooseAlias, modelGroups, savedGroups,
  effortStepsFor, validateSelection, requestFields, chipLabels, settingsPatch, runTargetForModel,
  chooseModelConnection, connectionsAt, effectiveConnection, runTarget, storedConnection, unavailableDefaultSelection,
  placeChangeKeepsConversation, autoSupported, settleAutoApproval,
} from "./selection-model.js";

const opus = "claude/claude-opus-5-5";
const other = "openrouter/openai/gpt-x";
const catalog = {
  models: [
    { model_ref: opus, provider: "claude", label: "Opus 5.5", driver: "cli", efforts: ["low", "high"],
      places: { host: { connection: "local" }, win: { error: "No Claude login" } } },
    { model_ref: other, provider: "openrouter", places: { win: { connection: "remote" } } },
  ],
  combos: [{ name: "fallback", candidates: [{ model: opus, effort: "high" }] }],
  aliases: [{ name: "lead", tags: ["work"], compose: { model: opus, effort: "high", place: "host", toolset: "coding" } },
    { name: "untagged", compose: { model: "fallback", place: "host" } }],
  places: [{ name: "host", cwd: "/work" }, { name: "win" }],
  presets: ["read-only", "ask-all", "edit-auto", "edit-auto-ask", "full"].map((id) => ({ id })),
  default_preset: "ask-all",
  effort_steps: { cli: ["low", "medium", "high"] },
};
const initial = () => initialSelection({ catalog });

test("saved model and effort restore before project defaults and preference", () => {
  const settings = { model: opus, reasoning_effort: "high", cwd: "/custom", project: "web" };
  const selected = initialSelection({ catalog, sessionSettings: settings, project: { model: other }, preferred: "fallback" });
  assert.equal(selected.model, opus);
  assert.equal(selected.effort, "high");
  assert.equal(selected.folder, "/custom");
  assert.equal(settingsPatch(selected).model, opus);
  assert.equal(settingsPatch(selected).reasoning_effort, "high");
  assert.equal(settingsPatch(selected).project, "web");
});

test("old engine settings and preferred names fall back quietly", () => {
  const selection = initialSelection({ catalog, preferred: "old-engine", sessionSettings: { engine: "old-engine", cwd: "/repo", reasoning_effort: "high" } });
  assert.equal(selection.model, opus);
  assert.equal(selection.effort, null);
  assert.equal(selection.folder, "/repo");
  assert.deepEqual(validateSelection(selection, catalog), []);
});

test("effort is limited to the selected model and default is hidden on the chip", () => {
  assert.deepEqual(effortStepsFor(catalog, opus), ["low", "high"]);
  assert.equal(chipLabels(initial(), catalog).model, "Opus 5.5");
  const high = chooseEffort(initial(), catalog, "high");
  assert.equal(chipLabels(high, catalog).model, "Opus 5.5 High");
  assert.equal(requestFields(high).selection.effort, "high");
  assert.equal(requestFields(high).model, `adhoc:${opus}/-/host@high`);
  assert.equal(chooseEffort(high, catalog, "medium").effort, null);
});

test("effort steps prefer a model's ACP, mixed-driver, or explicitly empty list", () => {
  const effortCatalog = {
    models: [
      { model_ref: "agy/sample", driver: "acp", efforts: ["quick", "think"] },
      { model_ref: "mixed", driver: null, efforts: ["none", "low"] },
      { model_ref: "cli/sample", driver: "cli" },
      { model_ref: "cli/no-efforts", driver: "cli", efforts: [] },
    ],
    effort_steps: { acp: [], cli: ["low", "high"] },
  };
  assert.deepEqual(effortStepsFor(effortCatalog, "agy/sample"), ["quick", "think"]);
  assert.deepEqual(effortStepsFor(effortCatalog, "mixed"), ["none", "low"]);
  assert.deepEqual(effortStepsFor(effortCatalog, "cli/sample"), ["low", "high"]);
  assert.deepEqual(effortStepsFor(effortCatalog, "cli/no-efforts"), []);
  assert.deepEqual(effortStepsFor(effortCatalog, "new-model"), []);
  assert.deepEqual(effortStepsFor(null, "agy/sample"), []);
});

test("combo never serializes a direct effort", () => {
  const high = chooseEffort(initial(), catalog, "high");
  const selected = chooseModel(high, catalog, "fallback");
  assert.equal(selected.effort, null);
  assert.deepEqual(effortStepsFor(catalog, selected.model), []);
  assert.deepEqual(requestFields({ ...selected, effort: "high" }), {
    model: "adhoc:fallback/-/host",
    selection: { model: "fallback", place: "host", toolset: null, approval: "ask-all", project: null },
    cwd: null,
  });
});

test("named alias exposes parts and becomes compose upon editing a part", () => {
  const lead = chooseAlias(chooseFolder(initial(), catalog, "/custom"), catalog, "lead");
  assert.equal(lead.folder, "/custom");
  assert.equal(chipLabels(lead, catalog).model, "Opus 5.5 High");
  assert.equal(chipLabels(lead, catalog).toolset, "coding");
  assert.equal(requestFields(lead).model, "lead");
  assert.equal(settingsPatch(lead).alias, "lead");
  const changed = chooseToolset(lead, catalog, "research");
  assert.equal(changed.alias, "lead");
  assert.equal(changed.mode, "compose");
  assert.equal(requestFields(changed).selection.toolset, "research");
  assert.equal(settingsPatch(changed).alias, null);
});

test("changing place clears its folder and resolves the fallback model at the new place", () => {
  const win = choosePlace(chooseFolder(initial(), catalog, "/custom"), catalog, "win");
  assert.equal(win.model, other);
  assert.equal(win.folder, null);
  assert.deepEqual(runTargetForModel(requestFields(win).model, catalog), { mode: "compose", name: other, place: "win" });
  assert.deepEqual(validateSelection({ ...win, model: opus }, catalog), ["No Claude login"]);
});

test("models group by provider and combos, and saved aliases group by tag", () => {
  const groups = modelGroups(catalog, "win");
  assert.deepEqual(groups.map((group) => group.provider), ["claude", "openrouter", "Combos"]);
  assert.deepEqual(groups[0].models[0], { name: opus, label: "Opus 5.5", disabled: true, reason: "No Claude login", older: false });
  assert.deepEqual(savedGroups(catalog).map(({ tag }) => tag), ["work", "No tag"]);
});

test("approvals retain catalog order and Full requires allow_full", () => {
  assert.deepEqual(allowedPresets(catalog).map(({ label }) => label), ["Read only", "Ask all", "Auto edit", "Auto edit, ask"]);
  assert.equal(allowedPresets({ ...catalog, allow_full: true }).at(-1).label, "Full");
});

test("failed, stopped and live turns cannot override the last completed alias", () => {
  const turns = [{ status: "done_unread", model: "lead" }, { status: "failed", model: "untagged" }, { status: "running", model: other }];
  assert.equal(lastCompletedTurnModel(turns), "lead");
  assert.equal(initialSelection({ catalog, turns, preferred: other }).alias, "lead");
});

test("a newly chosen model starts from its remembered effort, or Default when that is stale", () => {
  const start = chooseModel(initial(), catalog, "fallback");
  assert.equal(chooseModel(start, catalog, opus, "high").effort, "high");
  assert.equal(chooseModel(start, catalog, opus, "medium").effort, null, "Opus no longer offers medium");
  assert.equal(chooseModel(start, catalog, opus).effort, null);
  const high = chooseEffort(initial(), catalog, "high");
  assert.equal(chooseModel(high, catalog, opus, "low").effort, "high", "choosing the current model keeps its effort");
  assert.equal(chooseModel(high, catalog, "fallback", "high").effort, null, "combos take no effort");
});

test("an effort chosen beside another model selects that model with it", () => {
  const lead = chooseAlias(initial(), catalog, "lead");
  const low = chooseModelEffort(lead, catalog, opus, "low");
  assert.equal(low.model, opus);
  assert.equal(low.effort, "low");
  assert.equal(low.mode, "compose");
  assert.equal(chooseModelEffort(chooseModel(initial(), catalog, "fallback"), catalog, opus, null).effort, null);
  assert.equal(chooseModelEffort(initial(), catalog, opus, "max").effort, null);
  const current = initial();
  assert.equal(chooseModelEffort(current, catalog, "gone", "low"), current, "an unknown model changes nothing");
});

const token = { name: "claude-token", auth: "subscription", places: ["host", "win"] };
const key = { name: "claude-apikey", auth: "api_key", places: ["host"] };
const twoWays = { ...catalog, models: [
  { ...catalog.models[0], connections: [token, key], places: { host: { connection: "claude-token" }, win: { connection: "claude-token" } } },
  { ...catalog.models[1], latest_in_family: false },
] };

test("the connections of a model are those that run it at the place, in the server's order", () => {
  assert.deepEqual(connectionsAt(twoWays, opus, "host"), [token, key]);
  assert.deepEqual(connectionsAt(twoWays, opus, "win"), [token]);
  assert.deepEqual(connectionsAt(twoWays, opus, null), [], "no place, no choice");
  assert.deepEqual(connectionsAt(twoWays, other, "win"), []);
  assert.equal(modelGroups(twoWays, "host")[1].models[0].older, true);
});

test("a chosen connection is sent, shown on the chip and dropped where it cannot run the model", () => {
  const start = initialSelection({ catalog: twoWays });
  assert.equal(start.connection, null);
  assert.equal(effectiveConnection(start, twoWays), token, "the server's default runs it");
  assert.equal(requestFields(start).selection.connection, undefined);
  assert.equal(chipLabels(start, twoWays).billing, null);
  const api = chooseModelConnection(start, twoWays, opus, "claude-apikey");
  assert.equal(requestFields(api).selection.connection, "claude-apikey");
  assert.equal(chipLabels(api, twoWays).billing, "API");
  assert.deepEqual(runTarget(api), { mode: "compose", name: opus, place: "host", connection: "claude-apikey" });
  assert.equal(runTarget(start).connection, null, "the default is asked for by sending none");
  assert.equal(chooseModelConnection(start, twoWays, opus, "unknown").connection, null);
  assert.equal(choosePlace(api, twoWays, "win").connection, null, "the API key does not run at win");
  assert.equal(chooseEffort(api, twoWays, "high").connection, "claude-apikey", "another part keeps it");
  assert.equal(chooseModel(chooseModel(api, twoWays, "fallback"), twoWays, opus, null, "claude-apikey").connection, "claude-apikey",
    "a model chosen again starts from its remembered connection");
  assert.equal(initialSelection({ catalog: twoWays, rememberedConnection: () => "claude-apikey" }).connection, "claude-apikey");
  const lead = chooseAlias(api, twoWays, "lead");
  assert.equal(effectiveConnection(lead, twoWays), null, "an alias brings its own");
  assert.equal(requestFields(lead).selection.connection, undefined);
});

test("a conversation reopens on its stored connection, a new chat on the remembered one", () => {
  const remembered = () => "claude-token";
  const reopened = (connection) => initialSelection({ catalog: twoWays, rememberedConnection: remembered,
    sessionSettings: { model: opus, place: "host", connection } });
  assert.equal(reopened("claude-apikey").connection, "claude-apikey");
  assert.equal(reopened(null).connection, null, "it ran without one, so it keeps sending none");
  assert.equal(initialSelection({ catalog: twoWays, rememberedConnection: remembered, sessionSettings: { model: opus } }).connection,
    "claude-token", "a project's defaults store no connection");
  assert.equal(storedConnection({ connection: null }), null);
  assert.equal(storedConnection({}), undefined);
  assert.equal(storedConnection(null), undefined);
});

test("a run's alias name may end in the connection it asked for", () => {
  assert.deepEqual(runTargetForModel(`adhoc:${opus}/-/host@high#claude-apikey`, catalog),
    { mode: "compose", name: opus, place: "host", connection: "claude-apikey" });
  assert.deepEqual(runTargetForModel(`adhoc:${opus}/coding/host#claude-apikey`, catalog),
    { mode: "compose", name: opus, place: "host", connection: "claude-apikey" });
});

test("an unavailable default alias leaves no alias, no Full approval and no foreign folder", () => {
  const leftover = { ...chooseAlias(initial(), catalog, "lead"), approval: "full", folder: "/elsewhere", project: "web" };
  const safe = unavailableDefaultSelection(leftover, catalog);
  assert.equal(safe.alias, null);
  assert.equal(safe.mode, "compose");
  assert.equal(safe.approval, "read-only");
  assert.equal(safe.folder, "/work");
  assert.equal(safe.project, null);
  assert.equal(safe.toolset, null, "a toolset from the leftover alias does not carry over");
  assert.equal(safe.effort, null);
  assert.equal(safe.connection, null);
  const ownModel = unavailableDefaultSelection({ ...initial(), effort: "high", connection: "local", toolset: "coding" }, catalog);
  assert.equal(ownModel.effort, "high", "a plain model keeps its own effort and connection");
  assert.equal(ownModel.connection, "local");
  assert.equal(ownModel.toolset, null);
  const noReadOnly = { ...catalog, presets: [{ id: "ask-all" }, { id: "full" }] };
  assert.equal(unavailableDefaultSelection({ ...leftover, approval: null }, noReadOnly).approval, "ask-all");
  assert.equal(unavailableDefaultSelection({ ...leftover, approval: "edit-auto" }, catalog).approval, "edit-auto");
});

const withUnsupported = {
  ...catalog,
  unsupported_models: [{ model_ref: "codex/gpt-old", provider: "codex", label: "GPT Old", supported: false,
    efforts: ["low", "high"], places: { host: { connection: "codex-cli" } } }],
};

test("a saved model the CLI no longer offers stays selected with a warning and is not offered by the pickers", () => {
  const selection = initialSelection({
    catalog: withUnsupported, sessionSettings: { model: "codex/gpt-old", reasoning_effort: "high", place: "host" },
  });
  assert.equal(selection.model, "codex/gpt-old");
  assert.equal(selection.effort, "high");
  assert.deepEqual(validateSelection(selection, withUnsupported), []);
  assert.match(chipLabels(selection, withUnsupported).modelWarning, /No longer offered/);
  assert.equal(chipLabels(initialSelection({ catalog: withUnsupported }), withUnsupported).modelWarning, null);
  const listed = modelGroups(withUnsupported, "host").flatMap(({ models }) => models.map(({ name }) => name));
  assert.ok(!listed.includes("codex/gpt-old"));
  // A new chat never falls back to it.
  assert.notEqual(initialSelection({ catalog: withUnsupported }).model, "codex/gpt-old");
});

test("remembered efforts and connections are pruned against offered and unsupported models alike", () => {
  assert.deepEqual(catalogRefs(withUnsupported), [opus, other, "codex/gpt-old"]);
  assert.deepEqual(catalogRefs(null), []);
});

test("a place change keeps the conversation only for a folderless model that stays on the same Host connection", () => {
  const nemotron = "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning";
  const cat = {
    models: [
      { model_ref: nemotron, provider: "nvidia", connections: [
        { name: "nv", places: ["host", "work", "win"], uses_workspace: false, data_policy: "training_allowed" }] },
      { model_ref: "x/two", provider: "x", connections: [
        { name: "a", places: ["host"], uses_workspace: false }, { name: "b", places: ["work"], uses_workspace: false }] },
      { model_ref: opus, provider: "claude", connections: [{ name: "local", places: ["host", "work"], uses_workspace: true }] },
    ],
    places: [{ name: "host", on: "host", cwd: "/h" }, { name: "work", on: "host", cwd: "/w" }, { name: "win", on: "child:win", cwd: "C:/w" }],
  };
  const sel = (model, place) => ({ mode: "compose", model, place, connection: null });
  const prev = (model, place, connection) => ({ mode: "compose", name: model, place, ...(connection ? { connection } : {}) });
  assert.equal(placeChangeKeepsConversation(prev(nemotron, "host"), sel(nemotron, "work"), cat), true);
  assert.equal(placeChangeKeepsConversation(prev(nemotron, "host", "nv"), sel(nemotron, "work"), cat), true);
  // A Child place runs the turn elsewhere.
  assert.equal(placeChangeKeepsConversation(prev(nemotron, "host"), sel(nemotron, "win"), cat), false);
  assert.equal(placeChangeKeepsConversation(prev(nemotron, "win"), sel(nemotron, "host"), cat), false);
  // Another effective connection runs it.
  assert.equal(placeChangeKeepsConversation(prev("x/two", "host"), sel("x/two", "work"), cat), false);
  // A model that uses folders resumes by place.
  assert.equal(placeChangeKeepsConversation(prev(opus, "host"), sel(opus, "work"), cat), false);
  // Aliases and unknown models keep today's rule.
  assert.equal(placeChangeKeepsConversation({ mode: "alias", name: "lead", place: "host" }, { mode: "alias", alias: "lead", place: "work" }, cat), false);
});

const autoCatalog = {
  ...catalog,
  allow_full: true,
  presets: ["read-only", "edit-auto-ask", "auto", "full"].map((id) => ({ id })),
  auto_mode: { local: "native", remote: "unsupported" },
  models: catalog.models.map((model) => model.model_ref === opus
    ? { ...model, connections: [{ name: "local", places: ["host"] }] }
    : { ...model, connections: [{ name: "remote", places: ["win"] }] }),
  aliases: [{ name: "auto-claude", auto_mode: "native", compose: { model: opus, place: "host" } },
    { name: "auto-local", auto_mode: "unsupported", compose: { model: opus, place: "host" } }],
};

test("Auto is listed like Full and supported only on a native target", () => {
  assert.deepEqual(allowedPresets(autoCatalog).map(({ id }) => id), ["read-only", "edit-auto-ask", "auto", "full"]);
  assert.equal(allowedPresets({ ...autoCatalog, allow_full: false }).some(({ id }) => id === "auto"), false);
  assert.equal(allowedPresets(autoCatalog).find(({ id }) => id === "auto").label, "Auto");
  assert.equal(autoSupported(initialSelection({ catalog: autoCatalog }), autoCatalog), true);
  assert.equal(autoSupported({ mode: "compose", model: other, place: "win" }, autoCatalog), false);
  assert.equal(autoSupported({ mode: "compose", model: "fallback", place: "host" }, autoCatalog), false, "a combo has no connection");
  assert.equal(autoSupported({ mode: "alias", alias: "auto-claude" }, autoCatalog), true);
  assert.equal(autoSupported({ mode: "alias", alias: "auto-local" }, autoCatalog), false);
});

test("a target that cannot run Auto puts the previous approval back, else the default", () => {
  const auto = { ...initialSelection({ catalog: autoCatalog }), approval: "auto" };
  const unsupported = { ...auto, mode: "compose", model: other, place: "win" };
  const settled = settleAutoApproval({ ...auto, approval: "edit-auto-ask" }, unsupported, autoCatalog);
  assert.equal(settled.fellBack, true);
  assert.equal(settled.selection.approval, "edit-auto-ask");
  assert.equal(settleAutoApproval(auto, unsupported, autoCatalog).selection.approval, "ask-all");
  assert.equal(settleAutoApproval(auto, auto, autoCatalog).fellBack, false);
  assert.equal(settleAutoApproval(auto, { ...unsupported, approval: "full" }, autoCatalog).fellBack, false);
});

test("a new chat is on Auto where the tool has it, and follows the model until an approval is chosen", () => {
  const fresh = initialSelection({ catalog: autoCatalog, fresh: true });
  assert.equal(fresh.approval, "auto");
  assert.equal(initialSelection({ catalog: { ...autoCatalog, allow_full: false }, fresh: true }).approval, "ask-all", "not offered");
  assert.equal(initialSelection({ catalog: autoCatalog }).approval, "ask-all", "a conversation that exists keeps its approval");
  assert.equal(initialSelection({ catalog: autoCatalog, fresh: true, sessionSettings: { approval: "read-only" } }).approval, "read-only");

  const away = settleAutoApproval(fresh, { ...fresh, model: other, place: "win" }, autoCatalog, { fresh: true });
  assert.deepEqual([away.selection.approval, away.fellBack], ["ask-all", false]);
  assert.equal(settleAutoApproval(away.selection, { ...away.selection, model: opus, place: "host" }, autoCatalog, { fresh: true }).selection.approval, "auto");
  const chosen = chooseApproval(away.selection, autoCatalog, "ask-all");
  assert.equal(settleAutoApproval(away.selection, { ...chosen, model: opus, place: "host" }, autoCatalog, { fresh: true }).selection.approval, "ask-all");
});

test("Auto on an unsupported target is a validation problem, never a 422 at send", () => {
  const auto = { ...initialSelection({ catalog: autoCatalog }), approval: "auto" };
  assert.deepEqual(validateSelection(auto, autoCatalog), []);
  assert.match(validateSelection({ ...auto, model: other, place: "win" }, autoCatalog)[0], /not supported by this connection/);
  assert.match(validateSelection({ mode: "alias", alias: "auto-local", approval: "auto" }, autoCatalog)[0], /not supported/);
});
