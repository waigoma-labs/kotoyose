// The "Background tasks" panel of the side pane: child agents and background commands, one section each.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const section = (title, id, node) => el("section", { class: "chat-tasks-section", "aria-labelledby": id },
  el("h3", { class: "chat-tasks-title", id }, title), node);

export function tasksPanelNode({ agents, commands }) {
  return el("div", { class: "chat-tasks-body" },
    section(t("Agents"), "chat-tasks-agents", agents), section(t("Commands"), "chat-tasks-commands", commands));
}
