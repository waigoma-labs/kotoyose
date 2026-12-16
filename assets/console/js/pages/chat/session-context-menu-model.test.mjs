import assert from "node:assert/strict";
import test from "node:test";
import { absoluteChatUrl, RUNNING_REASON, sessionMenuGroups } from "./session-context-menu-model.js";

const projects = [{ name: "work", label: "Work" }];
const state = { running: false, projects, project: "work", canCreateProject: true };

test("the menu lists the conversation actions in groups", () => {
  const groups = sessionMenuGroups(state);
  assert.deepEqual(groups.map((group) => group.map((entry) => entry.label)), [
    ["Open in new tab"], ["Rename", "Copy link"], ["Move to project"], ["Fork", "Copy conversation ID"], ["Delete"],
  ]);
  assert.equal(groups.flat().find((entry) => entry.id === "delete").danger, true);
  assert.equal(groups.flat().some((entry) => entry.disabled), false);
});

test("move offers the projects, marks the current one and ends with New project", () => {
  const submenu = sessionMenuGroups(state)[2][0].submenu;
  assert.deepEqual(submenu.map((entry) => [entry.id, entry.label, entry.current ?? false]),
    [["move", "Work", true], ["move", "No project", false], ["new-project", "New project…", false]]);
  assert.equal(submenu[0].project, "work");
  assert.equal(sessionMenuGroups({ ...state, canCreateProject: false })[2][0].submenu.at(-1).id, "move");
});

test("fork and delete are disabled with a reason while a turn runs; the rest stays available", () => {
  const entries = sessionMenuGroups({ ...state, running: true }).flat();
  const disabled = entries.filter((entry) => entry.disabled).map((entry) => entry.id);
  assert.deepEqual(disabled, ["fork", "delete"]);
  assert.ok(entries.filter((entry) => entry.disabled).every((entry) => entry.reason === RUNNING_REASON));
});

test("links are made absolute against the console address", () => {
  assert.equal(absoluteChatUrl("#/chat/chat%3Aone", "https://kotoyose.example/console/?x=1#/chat"),
    "https://kotoyose.example/console/?x=1#/chat/chat%3Aone");
});
