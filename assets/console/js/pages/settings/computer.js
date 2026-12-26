// Settings > Advanced, "This computer": which AI tools are installed, whether agents can be kept apart, and a reload
// of the settings file.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { dot } from "../../components/badge.js";
import { formRow, settingList, settingRow, stateText } from "../../components/setting-row.js";

/** The CLIs behind the drivers. The three ACP tools share one driver, which reports the first one it finds. */
const TOOLS = [
  { driver: "claude.agent-sdk", name: "Claude Code" },
  { driver: "codex.app-server", name: "Codex" },
  { driver: "cli.acp", name: "Cursor, Antigravity or Grok" },
];
const SANDBOX = [
  { key: "bwrap", name: "Bubblewrap (bwrap)", yes: "Installed", no: "Not installed. Sandboxed chats need it." },
  { key: "landlock", name: "Landlock", yes: "Available", no: "Not available in this kernel" },
];

const facts = (items) => el("dl", { class: "setting-facts" }, items.map(({ name, ok, text, path }) => [
  el("dt", {}, name),
  el("dd", {}, el("span", { class: "row-status" }, dot(ok ? "positive" : ""), text), path ? el("div", { class: "mono small muted" }, path) : null),
]));

const list = new Intl.ListFormat("en", { type: "conjunction" });

function toolsRow(machine) {
  const row = formRow({
    title: "Installed AI tools",
    sub: true,
    load: machine,
    open: "Show details",
    value: () => null,
    form: ({ drivers = {} }) => facts(TOOLS.map(({ driver, name }) => {
      const tool = drivers[driver] ?? {};
      return { name, ok: tool.installed, text: tool.installed ? tool.cli_version || "Installed" : "Not installed", path: tool.cli_binary };
    })),
    onShow: (node, { drivers = {} }) => {
      const found = TOOLS.filter(({ driver }) => drivers[driver]?.installed).map(({ name }) => name);
      node.setDescription(found.length ? `${list.format(found)}.` : "None found. Install Claude Code or Codex to use a subscription here.");
    },
  });
  return row;
}

const sandboxRow = (machine) => formRow({
  title: "Sandbox",
  description: "Keeps an agent away from the rest of your files.",
  sub: true,
  load: machine,
  open: "Show details",
  value: ({ isolation = {} }) => (isolation.enabled ? stateText("Ready", "on") : stateText("Not available", "warning")),
  form: ({ isolation = {}, platform, arch }) => el("div", { class: "form" },
    facts(SANDBOX.map(({ key, name, yes, no }) => ({ name, ok: isolation[key], text: isolation[key] ? yes : no }))),
    el("p", { class: "hint" }, `This computer: ${[platform, arch].filter(Boolean).join(", ") || "unknown"}.`)),
});

function reloadRow() {
  const row = settingRow({ title: "Reload the settings file", description: "Only needed after you edit config.yml by hand.", sub: true });
  const reload = el("button", { class: "btn", type: "button", onclick: async () => {
    if (reload.disabled) return;
    reload.disabled = true;
    row.setError("");
    row.setNote("");
    try {
      await api.reloadConfig();
      row.setNote("Reloaded.");
    } catch (error) {
      row.setError(error.message);
    } finally {
      reload.disabled = false;
    }
  } }, "Reload");
  row.setSide(reload);
  return row;
}

export function computerSection() {
  // Both rows read one answer; a retry asks again.
  let answer = null;
  const machine = () => {
    answer ??= api.machine().catch((error) => {
      answer = null;
      throw error;
    });
    return answer;
  };
  return settingList([toolsRow(machine), sandboxRow(machine), reloadRow()], { title: "This computer" });
}
