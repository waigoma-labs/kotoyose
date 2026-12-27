// Settings > Advanced, "This computer": which AI tools are installed, whether agents can be kept apart, and a reload
// of the settings file.

import { api, hostHasSandbox } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { dot } from "../../components/badge.js";
import { factList, formRow, settingList, settingRow, stateText } from "../../components/setting-row.js";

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

const facts = (items) => factList(items.map(({ name, ok, text, path }) => ({
  name, value: [el("span", { class: "row-status" }, dot(ok ? "positive" : ""), text), path ? el("div", { class: "mono small muted" }, path) : null],
})));

const list = new Intl.ListFormat("en", { type: "conjunction" });

function toolsRow(machine) {
  const found = ({ drivers = {} }) => TOOLS.filter(({ driver }) => drivers[driver]?.installed).map(({ name }) => name);
  return formRow({
    title: "Installed AI tools",
    sub: true,
    load: machine,
    value: (data) => (found(data).length ? stateText(list.format(found(data))) : null),
    form: ({ drivers = {} }) => facts(TOOLS.map(({ driver, name }) => {
      const tool = drivers[driver] ?? {};
      return { name, ok: tool.installed, text: tool.installed ? tool.cli_version || "Installed" : "Not installed", path: tool.cli_binary };
    })),
    onShow: (row, data) => row.setDescription(found(data).length ? null : "None found. Install Claude Code or Codex to use a subscription here."),
  });
}

const NO_SANDBOX = "Not available on Windows. Background commands ask each time instead.";

const sandboxRow = (machine) => (hostHasSandbox() ? formRow({
  title: "Sandbox",
  description: "Keeps agents out of your other files.",
  sub: true,
  load: machine,
  value: ({ isolation = {} }) => (isolation.enabled ? stateText("Ready", "on") : stateText("Not available", "warning")),
  form: ({ isolation = {}, platform, arch }) => el("div", { class: "form" },
    facts(SANDBOX.map(({ key, name, yes, no }) => ({ name, ok: isolation[key], text: isolation[key] ? yes : no }))),
    el("p", { class: "hint" }, `This computer: ${[platform, arch].filter(Boolean).join(", ") || "unknown"}.`)),
}) : settingRow({ title: "Sandbox", description: NO_SANDBOX, sub: true }));

function reloadRow() {
  const row = settingRow({ title: "Reload the settings file", description: "After editing config.yml by hand.", sub: true });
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

/** @param {...Node} rows shown above the ones of this section */
export function computerSection(...rows) {
  // Both rows read one answer; a retry asks again.
  let answer = null;
  const machine = () => {
    answer ??= api.machine().catch((error) => {
      answer = null;
      throw error;
    });
    return answer;
  };
  return settingList([...rows, toolsRow(machine), sandboxRow(machine), reloadRow()], { title: "This computer" });
}
