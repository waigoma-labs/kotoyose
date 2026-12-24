import assert from "node:assert/strict";
import { test } from "node:test";
import * as folderModel from "./folder-model.js";
import { folderChipLabel, folderMenu, groupWorktrees, worktreeOf } from "./folder-model.js";

test("folder_model_has_no_client_within_roots", () => {
  // B21: no client withinRoots — server decides root containment.
  assert.equal("withinRoots" in folderModel, false);
});

test("folder_menu_browse_modes_and_notes", () => {
  assert.deepEqual(
    folderMenu({ recent: ["/work/a", "/work/b"], place: { name: "host", browse: "host", roots: ["/work"] } }),
    { recent: ["/work/a", "/work/b"], canBrowse: true, note: null },
  );

  assert.deepEqual(
    folderMenu({ recent: ["C:\\work\\a"], place: { name: "win", browse: "child", roots: ["C:\\work"] } }),
    { recent: ["C:\\work\\a"], canBrowse: true, note: null },
  );

  assert.deepEqual(
    folderMenu({ recent: ["/work/a"], place: { name: "host-no-roots", browse: "none", roots: [] } }),
    { recent: ["/work/a"], canBrowse: false, note: null },
  );

  assert.deepEqual(
    folderMenu({ recent: ["C:\\work\\a"], place: { name: "old-win", browse: "child_unsupported", roots: ["C:\\work"] } }),
    { recent: ["C:\\work\\a"], canBrowse: false, note: "Update the Child to browse folders" },
  );

  assert.deepEqual(
    folderMenu({ recent: ["C:\\work\\a"], place: { name: "off-win", browse: "child_offline", roots: ["C:\\work"] } }),
    { recent: ["C:\\work\\a"], canBrowse: false, note: "Child is offline" },
  );

  // Unknown external place.browse narrows safely to non-browsable without inventing a reason.
  assert.deepEqual(
    folderMenu({ recent: ["/work/a"], place: { name: "future", browse: "future_mode", roots: [] } }),
    { recent: ["/work/a"], canBrowse: false, note: null },
  );

  assert.deepEqual(folderMenu({ recent: [], place: null }), { recent: [], canBrowse: false, note: null });
  assert.deepEqual(folderMenu(), { recent: [], canBrowse: false, note: null });
});

test("folder_menu_accepts_recent_objects_and_preserves_order", () => {
  const input = [
    { path: "/work/api", last_used_at: "2026-12-03T10:00:00Z" },
    { path: "/etc/outside", last_used_at: "2026-12-03T09:00:00Z" },
    { path: "/work/api", last_used_at: "2026-12-03T08:00:00Z" },
    { path: "" },
    null,
  ];
  const menu = folderMenu({ recent: input, place: { name: "host", browse: "host", roots: ["/work"] } });
  // B21: does not drop paths outside roots client-side; deduplicates exact repeats preserving order.
  assert.deepEqual(menu, { recent: ["/work/api", "/etc/outside"], canBrowse: true, note: null });
  assert.equal(input.length, 5);
});

test("folder chip labels handle trailing separators, Windows paths and roots", () => {
  assert.equal(folderChipLabel("/work/project/"), "project");
  assert.equal(folderChipLabel("C:\\work\\project"), "project");
  assert.equal(folderChipLabel("C:\\"), "C:\\");
  assert.equal(folderChipLabel("/"), "/");
});

test("folder machines: this machine first, then the Children, with each machine's places", async () => {
  const { folderMachines } = await import("./folder-model.js");
  const places = [
    { name: "lab", on: "host" }, { name: "legacy" }, { name: "win-work", on: "child:win" },
    { name: "gone", on: "child:ghost", browse: "child_offline" },
  ];
  const children = [{ name: "win", status: "online" }, { name: "mac", status: "waiting" }, { name: "old", status: "revoked", revoked: true }];
  assert.deepEqual(folderMachines(places, children).map(({ id, label, online, places: own }) => [id, label, online, own.map(({ name }) => name)]), [
    ["host", "This machine", true, ["lab", "legacy"]],
    ["child:win", "win", true, ["win-work"]],
    ["child:mac", "mac", false, []],
    ["child:ghost", "ghost", false, ["gone"]],
  ]);
  assert.deepEqual(folderMachines([], undefined).map(({ id }) => id), ["host"], "no places and no Children still list this machine");
});

test("placeForFolder: the deepest root on the same machine holds the folder", async () => {
  const { placeForFolder } = await import("./folder-model.js");
  const places = [
    { name: "home", on: "host", roots: ["/srv/me"] },
    { name: "proj", on: "host", roots: ["/srv/me/proj/"] },
    { name: "bare", on: "host", roots: [] },
    { name: "win", on: "child:win", roots: ["C:\\Work"] },
  ];
  assert.equal(placeForFolder(places, "host", "/srv/me/proj/src")?.name, "proj");
  assert.equal(placeForFolder(places, "host", "/srv/me/projects")?.name, "home", "a sibling with the same prefix is not inside");
  assert.equal(placeForFolder(places, "host", "/srv/me")?.name, "home");
  assert.equal(placeForFolder(places, "host", "/srv"), null);
  assert.equal(placeForFolder(places, "child:win", "c:/work/app")?.name, "win", "drive paths compare case-folded across separators");
  assert.equal(placeForFolder(places, "child:win", "/srv/me"), null, "another machine's roots never hold it");
});

test("placeNameFor: a slug of the folder's name, unique among the places", async () => {
  const { placeNameFor } = await import("./folder-model.js");
  assert.equal(placeNameFor("/srv/me/My Project", []), "my-project");
  assert.equal(placeNameFor("D:\\Programming\\Café_v2.0", []), "cafe_v2.0");
  assert.equal(placeNameFor("/work/app", ["app", "app-2"]), "app-3");
  assert.equal(placeNameFor("C:\\", []), "c");
  assert.equal(placeNameFor("/", []), "folder");
  assert.equal(placeNameFor("/x/..hidden..", []), "hidden");
  assert.equal(placeNameFor("/x/日本語", []), "folder");
});

test("folderDetail: where a recent folder sits under its place's root", async () => {
  const { folderDetail } = await import("./folder-model.js");
  assert.equal(folderDetail({ name: "lab", roots: ["/srv/me/lab/"] }, "/srv/me/lab/src/App"), "src/App");
  assert.equal(folderDetail({ name: "lab", roots: ["/srv/me/lab"] }, "/srv/me/lab"), "lab", "the root itself is the place");
  assert.equal(folderDetail({ name: "w", roots: ["C:\\Work"] }, "c:\\work\\My App"), "My App");
  assert.equal(folderDetail({ name: "w", cwd: "/x" }, "/x/y"), "y", "a place without roots counts from its cwd");
  assert.equal(folderDetail({ name: "w", roots: ["/x"] }, "/a/very/long/path/that/no/root/of/this/place/holds"), "/a/very/lon…/of/this/place/holds");
});

test("new_folder_is_created_then_chosen", async () => {
  const { createAndChooseFolder, newFolderPath } = folderModel;
  assert.equal(newFolderPath("/w/", "a"), "/w/a");
  assert.equal(newFolderPath("C:\\w", "a"), "C:\\w\\a");
  const calls = [];
  const path = await createAndChooseFolder({
    current: "/w", name: " new ",
    create: async (p) => { calls.push(["create", p]); return { path: p }; },
    choose: async (p) => { calls.push(["choose", p]); },
  });
  assert.equal(path, "/w/new");
  assert.deepEqual(calls, [["create", "/w/new"], ["choose", "/w/new"]]);
  assert.equal(await createAndChooseFolder({ current: "/w", name: " ", create: assert.fail, choose: assert.fail }), null);
  await assert.rejects(createAndChooseFolder({
    current: "/w", name: "x", create: async () => { throw new Error("no"); }, choose: assert.fail,
  }), /no/);
});

test("a worktree path names its repository and its worktree", () => {
  assert.deepEqual(worktreeOf("/srv/app/.worktrees/v261"),
    { folder: "app", name: "v261", dir: "/srv/app/.worktrees/v261", root: "/srv/app", inside: null });
  assert.deepEqual(worktreeOf("/srv/app/.claude/worktrees/fix/"),
    { folder: "app", name: "fix", dir: "/srv/app/.claude/worktrees/fix", root: "/srv/app", inside: null });
  assert.deepEqual(worktreeOf("C:\\src\\app\\.worktrees\\fix\\web\\ui"),
    { folder: "ui", name: "fix", dir: "C:\\src\\app\\.worktrees\\fix", root: "C:\\src\\app", inside: "web\\ui" });
  for (const path of ["/srv/app", "/srv/app/.worktrees", "/srv/worktrees/x", "", null]) {
    assert.equal(worktreeOf(path), null, String(path));
  }
});

const on = (place, ...paths) => paths.map((path) => ({ place, path }));
const shape = (rows) => rows.map(({ place, root, main, worktrees }) => ({ place, root, main, worktrees: worktrees.map(({ path }) => path) }));

test("a repository and its worktrees are one row, placed by its newest path", () => {
  const rows = groupWorktrees(on("host",
    "/srv/app/.worktrees/b", "/srv/other", "/srv/app", "/srv/app/web", "/srv/app/.claude/worktrees/a", "/srv/app/.worktrees/b/web"));
  assert.deepEqual(shape(rows), [
    { place: "host", root: "/srv/app", main: "/srv/app",
      worktrees: ["/srv/app/.worktrees/b", "/srv/app/.claude/worktrees/a", "/srv/app/.worktrees/b/web"] },
    { place: "host", root: "/srv/other", main: "/srv/other", worktrees: [] },
    // A subfolder of the repository itself cannot be told from any other folder by its path.
    { place: "host", root: "/srv/app/web", main: "/srv/app/web", worktrees: [] },
  ]);
});

test("repositories of one name at different paths, or in different places, stay apart", () => {
  const rows = groupWorktrees([
    ...on("host", "/a/app/.worktrees/x", "/b/app/.worktrees/x"),
    ...on("win", "/a/app/.worktrees/y", "/a/app"),
  ]);
  assert.deepEqual(rows.map(({ place, root, main }) => [place, root, main]),
    [["host", "/a/app", null], ["host", "/b/app", null], ["win", "/a/app", "/a/app"]]);
});

test("Windows separators and drive case name the same repository", () => {
  const rows = groupWorktrees(on("win", "C:\\src\\app\\.worktrees\\v1", "c:/src/app", "C:/src/app/.claude/worktrees/v2"));
  assert.equal(rows.length, 1);
  assert.equal(rows[0].main, "c:/src/app");
  assert.deepEqual(rows[0].worktrees.map(({ name }) => name), ["v1", "v2"]);
});

test("worktree choices: recent ones newest first, then the rest by name, one row each", () => {
  const { worktreeChoices } = folderModel;
  const rows = worktreeChoices({
    root: "/srv/app",
    recent: ["/srv/app/.worktrees/b/web", "/srv/app", "/srv/other/.worktrees/x", "/srv/app/.claude/worktrees/a", "/srv/app/.worktrees/b"],
    listed: ["/srv/app/.worktrees/d", "/srv/app/.worktrees/b", "/srv/app/.worktrees/c"],
    current: "/srv/app/.worktrees/e/src",
  });
  assert.deepEqual(rows.map(({ path }) => path), [
    "/srv/app/.worktrees/b", "/srv/app/.claude/worktrees/a",
    "/srv/app/.worktrees/c", "/srv/app/.worktrees/d", "/srv/app/.worktrees/e",
  ]);
  assert.deepEqual(rows.map(({ name }) => name), ["b", "a", "c", "d", "e"]);
});

test("worktree choices read Windows separators and drive case as the same folder", () => {
  const { sameFolder, worktreeChoices, worktreeContainers } = folderModel;
  const root = "C:\\src\\app";
  assert.deepEqual(worktreeContainers(root), [`${root}\\.worktrees`, `${root}\\.claude\\worktrees`]);
  assert.deepEqual(worktreeContainers("/srv/app"), ["/srv/app/.worktrees", "/srv/app/.claude/worktrees"]);
  const rows = worktreeChoices({
    root, recent: ["c:/src/app/.worktrees/V1"], listed: [`${root}\\.worktrees\\v1`], current: `${root}\\.worktrees\\v1`,
  });
  assert.deepEqual(rows, [{ name: "V1", path: "c:/src/app/.worktrees/V1" }]);
  assert.equal(sameFolder(rows[0].path, `${root}\\.worktrees\\v1\\`), true);
});

test("placeHolding: the own place wins a tie, another holds the folder, or none", () => {
  const places = [{ name: "a", roots: ["/srv"] }, { name: "b", roots: ["/srv"] }, { name: "c", roots: ["/opt"] }];
  assert.equal(folderModel.placeHolding(places, "b", "/srv/app"), "b");
  assert.equal(folderModel.placeHolding(places, "b", "/opt/app"), "c");
  assert.equal(folderModel.placeHolding(places, "b", "/home/app"), null);
});

test("worktree choices carry the branch of a listed, recent or current worktree", () => {
  const root = "C:\\work\\app";
  const at = (name) => `${root}\\.worktrees\\${name}`;
  const branches = new Map([["One", "feature/one"], ["two", "two"], ["three", "fix/three"]]
    .map(([name, branch]) => [folderModel.comparable(at(name)), branch]));
  const rows = folderModel.worktreeChoices({
    root, recent: ["c:/work/app/.worktrees/one/web"], listed: [at("two"), at("four")], current: at("three"), branches,
  });
  assert.deepEqual(rows.map(({ name, branch }) => [name, branch]),
    [["one", "feature/one"], ["four", undefined], ["three", "fix/three"], ["two", undefined]]);
});
