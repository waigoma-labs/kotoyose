import assert from "node:assert/strict";
import { test } from "node:test";
import {
  FOLDER_LOCKS, WORKSPACE_NOTES, folderFlagStore, workspaceUse,
} from "./workspace-model.js";
import {
  chipLabels, chooseFolder, chooseNoFolder, choosePlace, chooseTrainingWorkspace, initialSelection, requestFields,
  workspaceOf, settingsPatch, folderLock,
} from "./selection-model.js";

const conn = (name, extra) => ({ name, auth: "api_key", uses_workspace: true, data_policy: "no_training", places: ["host"], ...extra });
const catalog = {
  models: [
    { model_ref: "nvidia/llama", provider: "nvidia", places: { host: { connection: "nv" }, box: { connection: "nv" } },
      connections: [conn("nv", { uses_workspace: false, data_policy: "training_allowed", places: ["host", "box"] })] },
    { model_ref: "claude/opus", provider: "claude", places: { host: { connection: "free" }, box: { connection: "free" } },
      connections: [conn("free", { data_policy: "training_allowed", workspace_consent: true, places: ["host", "box"] })] },
    { model_ref: "claude/sub", provider: "claude", places: { host: { connection: "sub" } },
      connections: [conn("sub", { auth: "subscription", data_policy: "training_allowed", places: ["host"] })] },
    { model_ref: "claude/safe", provider: "claude", places: { host: { connection: "safe" } },
      connections: [conn("safe", { places: ["host"] })] },
  ],
  aliases: [{ name: "free-alias", compose: null, place: "host", model_ref: "claude/opus", uses_workspace: true, data_policy: "training_allowed", workspace_consent: true }],
  places: [{ name: "host", cwd: "/work" }, { name: "bare" }, { name: "box", on: "child:box" }],
};
const pick = (model, extra = {}) => ({ ...initialSelection({ catalog, settings: {} }), mode: "compose", model, place: "host", connection: null, folder: "/work/app", ...extra });

test("a model that does not use folders never sends a cwd and says so", () => {
  const sel = pick("nvidia/llama");
  assert.equal(requestFields(sel, catalog).cwd, null);
  assert.equal(workspaceOf(sel, catalog).note, WORKSPACE_NOTES.none);
  // Without a catalog the field is just the folder (nothing is known about the model).
  assert.equal(requestFields(sel).cwd, "/work/app");
});

test("a training-allowed workspace model withholds the folder until this conversation allows it", () => {
  const off = pick("claude/opus");
  assert.equal(requestFields(off, catalog).cwd, null);
  assert.equal(requestFields(off, catalog).selection.allow_training_workspace, undefined);
  assert.equal(workspaceOf(off, catalog).note, WORKSPACE_NOTES.withheld);
  assert.equal(workspaceOf(off, catalog).consentable, true);
  const on = chooseTrainingWorkspace(off, catalog, true);
  const fields = requestFields(on, catalog);
  assert.equal(fields.cwd, "/work/app");
  assert.equal(fields.selection.allow_training_workspace, true);
  assert.equal(workspaceOf(on, catalog).note, null);
  assert.equal(chooseTrainingWorkspace(on, catalog, false).trainingWorkspace, false);
});

test("a subscription connection never offers the consent and never sends the folder", () => {
  const sel = pick("claude/sub", { trainingWorkspace: true });
  const use = workspaceOf(sel, catalog);
  assert.equal(use.consentable, false);
  assert.equal(use.note, WORKSPACE_NOTES.withheld);
  assert.equal(requestFields(sel, catalog).cwd, null);
  assert.equal(requestFields(sel, catalog).selection.allow_training_workspace, undefined);
});

test("the consent without a chosen folder sends neither a cwd nor the consent", () => {
  const sel = pick("claude/opus", { trainingWorkspace: true, folder: null });
  const fields = requestFields(sel, catalog);
  assert.equal(fields.cwd, null);
  assert.equal(fields.selection.allow_training_workspace, undefined);
  assert.equal(workspaceOf(sel, catalog).note, WORKSPACE_NOTES.chooseFolder);
  assert.equal(workspaceOf(sel, catalog).consent, true);
});

test("the consent is for training-allowed models on this machine only", () => {
  const safe = pick("claude/safe", { trainingWorkspace: true });
  assert.equal(requestFields(safe, catalog).cwd, "/work/app");
  assert.equal(requestFields(safe, catalog).selection.allow_training_workspace, undefined);
  assert.equal(workspaceOf(safe, catalog).consentable, false);
  const child = pick("claude/opus", { place: "box", trainingWorkspace: true });
  assert.equal(requestFields(child, catalog).cwd, "/work/app");
  assert.equal(requestFields(child, catalog).selection.allow_training_workspace, undefined);
  assert.equal(workspaceOf(child, catalog).consentable, false);
});

test("an alias takes what the catalog says about its connection", () => {
  const sel = { ...pick("claude/opus"), mode: "alias", alias: "free-alias", model: null };
  assert.equal(requestFields(sel, catalog).cwd, null);
  assert.equal(workspaceOf(sel, catalog).consentable, true);
  assert.equal(requestFields({ ...sel, trainingWorkspace: true }, catalog).selection.allow_training_workspace, true);
});

test("No folder sends no cwd, shows no note and clears the stored folder", () => {
  const sel = chooseNoFolder(pick("claude/safe"));
  assert.equal(sel.noFolder, true);
  assert.equal(requestFields(sel, catalog).cwd, null);
  assert.equal(chipLabels({ ...sel, place: "bare" }, catalog).folderName, "No folder");
  assert.equal(chipLabels({ ...sel, place: "bare" }, catalog).folderChip, "No folder");
  assert.equal(chipLabels({ ...sel, place: null }, catalog).folderChip, "Choose folder");
  assert.equal(settingsPatch(sel).cwd, null);
  const consenting = chooseNoFolder(pick("claude/opus", { trainingWorkspace: true }));
  assert.equal(requestFields(consenting, catalog).cwd, null);
  assert.equal(requestFields(consenting, catalog).selection.allow_training_workspace, undefined);
  // The consent stays offered after No folder: it is what unlocks choosing a folder again.
  assert.equal(workspaceOf(consenting, catalog).note, WORKSPACE_NOTES.chooseFolder);
  assert.equal(workspaceOf(consenting, catalog).consentable, true);
});

test("the Host folder is locked while a training-allowed model has no consent, and the chip says No folder", () => {
  const off = pick("claude/opus");
  assert.equal(workspaceOf(off, catalog).locked, FOLDER_LOCKS.needConsent);
  assert.equal(chipLabels(off, catalog).folderChip, "No folder");
  assert.equal(folderLock(off, catalog, "host"), FOLDER_LOCKS.needConsent);
  // A Child is not restricted by the data policy.
  assert.equal(folderLock(off, catalog, "box"), null);
  assert.equal(chipLabels({ ...off, place: "box" }, catalog).folderChip, "app · box");
  // The folder is remembered in the selection but not sent.
  assert.equal(off.folder, "/work/app");
  assert.equal(requestFields(off, catalog).cwd, null);
  const on = chooseTrainingWorkspace(off, catalog, true);
  assert.equal(workspaceOf(on, catalog).locked, null);
  assert.equal(chipLabels(on, catalog).folderChip, "app · host");
  assert.equal(chooseTrainingWorkspace(on, catalog, false).folder, "/work/app");
  assert.equal(chipLabels(chooseTrainingWorkspace(on, catalog, false), catalog).folderChip, "No folder");
});

test("a model that never gets a folder keeps the Host folder locked", () => {
  const sub = pick("claude/sub", { trainingWorkspace: true });
  assert.equal(workspaceOf(sub, catalog).locked, FOLDER_LOCKS.never);
  assert.equal(chipLabels(sub, catalog).folderChip, "No folder");
  assert.equal(workspaceOf(pick("claude/safe"), catalog).locked, null);
});

test("a place with its own folder still opens it when No folder is chosen for a model that may use it", () => {
  const sel = chooseNoFolder(pick("claude/safe"));
  assert.equal(workspaceOf(sel, catalog).note, WORKSPACE_NOTES.placeFolder);
  assert.equal(chipLabels(sel, catalog).folderName, "work");
});

test("choosing a folder or another place ends No folder", () => {
  const none = chooseNoFolder(pick("claude/safe"));
  assert.equal(chooseFolder(none, catalog, "/work/x").noFolder, false);
  assert.equal(choosePlace(none, catalog, "bare").noFolder, false);
});

test("workspaceUse covers unknown policy and unknown models", () => {
  assert.equal(workspaceUse({ traits: null }).kind, "normal");
  const unknown = workspaceUse({ traits: { usesWorkspace: true, dataPolicy: "unknown" } });
  assert.deepEqual([unknown.kind, unknown.sendCwd, unknown.consentable, unknown.note], ["withheld", false, false, WORKSPACE_NOTES.unknown]);
});

test("the per-conversation flags live in storage and default to off", () => {
  const data = new Map();
  const storage = { getItem: (k) => data.get(k) ?? null, setItem: (k, v) => data.set(k, v) };
  const store = folderFlagStore(storage);
  const off = { noFolder: false, trainingWorkspace: false, trainingFiles: false };
  assert.deepEqual(store.get("c1"), off);
  store.set("c1", { trainingFiles: true });
  assert.deepEqual(store.get("c1"), { ...off, trainingFiles: true });
  store.set("c1", { trainingWorkspace: true });
  store.set("c2", { noFolder: true });
  assert.deepEqual(folderFlagStore(storage).get("c1"), { ...off, trainingWorkspace: true });
  assert.deepEqual(store.get("c2"), { ...off, noFolder: true });
  store.set("c1", {});
  assert.deepEqual(store.get("c1"), off);
  assert.equal(folderFlagStore(null).set("c1", { noFolder: true }), false);
  assert.deepEqual(folderFlagStore({ getItem: () => "garbage" }).get("c1"), off);
});

test("a reopened conversation restores its flags into the selection", () => {
  const sel = initialSelection({ catalog, sessionSettings: { model: "claude/opus", place: "host", trainingWorkspace: true, noFolder: false } });
  assert.equal(sel.trainingWorkspace, true);
  assert.equal(initialSelection({ catalog, sessionSettings: { model: "claude/opus", place: "host", noFolder: true } }).noFolder, true);
});

test("a worktree shows its repository in the folder chip and its own name apart", () => {
  const labels = chipLabels(pick("claude/safe", { folder: "/work/app/.worktrees/v261" }), catalog);
  assert.equal(labels.folderChip, "app · host");
  assert.equal(labels.worktree, "v261");
  assert.equal(labels.folder, "/work/app/.worktrees/v261");
  assert.equal(chipLabels(pick("claude/safe"), catalog).worktree, null);
  // No label for a folder the model does not get.
  assert.equal(chipLabels(pick("claude/opus", { folder: "/work/app/.worktrees/v261" }), catalog).worktree, null);
});
