import { moveChoices } from "./projects-model.js";

export const RUNNING_REASON = "Wait for the running turn to finish";

/** A conversation's link as an absolute URL, for a new tab or the clipboard. */
export function absoluteChatUrl(href, base) {
  return new URL(href, base).href;
}

/**
 * The right-click menu of a conversation row: groups of entries, separated on screen. An entry with `submenu` opens
 * a second list instead of acting; `disabled` entries carry the `reason` shown as their title.
 * Fork and Delete wait for a running turn: a fork would copy a half-written history, a delete would pull it away.
 * @param {{ running: boolean, projects: object[], project: string|null, canCreateProject: boolean }} state
 */
export function sessionMenuGroups({ running, projects, project, canCreateProject }) {
  const busy = running ? { disabled: true, reason: RUNNING_REASON } : {};
  const choices = moveChoices(projects, project).map((choice) => ({ id: "move", ...choice }));
  if (canCreateProject) choices.push({ id: "new-project", label: "New project…" });
  return [
    [{ id: "open-tab", label: "Open in new tab" }],
    [{ id: "rename", label: "Rename" }, { id: "copy-link", label: "Copy link" }],
    [{ id: "move", label: "Move to project", submenu: choices }],
    [{ id: "fork", label: "Fork", ...busy }, { id: "copy-id", label: "Copy conversation ID" }],
    [{ id: "delete", label: "Delete", danger: true, ...busy }],
  ];
}
