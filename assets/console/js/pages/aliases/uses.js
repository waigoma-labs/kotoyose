// Alias resource lists and the read-only preview of a selected toolset.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { entityHash } from "../../components/entity-page.js";
import { dot } from "../../components/badge.js";
import { childMcpNote } from "../../components/child-mcps.js";
import { mcpState, toolCount } from "../mcps/status.js";
import { autoWakeDefault } from "../settings/auto-wake-model.js";
import { turnLimitMinutes } from "../settings/turn-limit-model.js";

/** The toolset's own auto-resume count, or the default in Settings when the toolset does not set one. */
function autoResumeText(background, config) {
  if (background?.auto_wake === 0) return t("Auto-resume off");
  if (typeof background?.auto_wake === "number") return t`Auto-resume up to ${background.auto_wake} times`;
  const limit = autoWakeDefault(config);
  if (limit === 0) return t("Auto-resume off (default from Settings)");
  return t`Auto-resume up to ${limit} times (default from Settings)`;
}

/** The toolset's own run limit for the children it starts, or the one in Settings when the toolset does not set one. */
function childLimitText(background, config) {
  if (typeof background?.timeout_minutes === "number") return t`Children stop after ${background.timeout_minutes} min`;
  return t`Children stop after ${turnLimitMinutes(config)} min (default from Settings)`;
}

export const ALIAS_REFERENCES = [
  { key: "prompts", kind: "prompt", title: t("Prompts"), unit: t("prompt"), ordered: true, note: t("joined in this order") },
  { key: "skills", kind: "skill", title: t("Skills"), unit: "skill" },
  { key: "mcps", kind: "mcp", title: t("MCP servers"), unit: t("MCP server") },
  { key: "delegates", kind: "alias", title: t("Hands work to"), unit: t("delegate") },
];

/** Return the resource records available for a list. */
export function referenceEntries(config, key) {
  return key === "delegates" ? { ...config.aliases, ...config.pools } : config[key] ?? {};
}

function mcpPreview(entry) {
  const { tone, label } = mcpState(entry);
  const tools = entry?.state === "connected" ? toolCount(entry) : null;
  return el("span", { class: "state-chip mono small", title: entry?.error },
    dot(tone), tools ? `${label} · ${tools}` : label);
}

/** Render the resources and background limits inherited from the selected toolset. */
export function aliasUses({ toolset, config, mcpStatus, children = null }) {
  return el("section", { class: "sub-section" },
    el("h3", { class: "sub-title" }, t("What it can use")),
    toolset ? [
      ...ALIAS_REFERENCES.map(({ key, title }) => {
        const entries = referenceEntries(config, key);
        return el("section", { class: "sub-section" },
          el("h4", { class: "sub-title" }, title),
          el("div", { class: "item-list" }, (toolset[key] ?? []).map((name) => {
            // The Host checks only its own servers, so a Child's shows where it runs instead of a state.
            const onChild = key === "mcps" ? childMcpNote(name, children) : null;
            const description = onChild ?? entries[name]?.description;
            return el("div", { class: "settings-item-row" },
              el("div", {}, el("span", { class: "mono" }, name),
                description ? el("div", { class: "settings-item-description" }, description) : null),
              key === "mcps" && mcpStatus && !onChild ? mcpPreview(mcpStatus.items?.[name]) : null);
          })));
      }),
      el("section", { class: "sub-section" }, el("h4", { class: "sub-title" }, t("Background")),
        el("div", { class: "item-list" },
          el("div", {}, autoResumeText(toolset.background, config)),
          el("div", {}, childLimitText(toolset.background, config)))),
      toolset.name ? el("a", { href: entityHash("toolsets", toolset.name) }, t`Edit toolset ${toolset.name} →`) : null,
    ] : el("p", { class: "muted" }, t("This alias brings no tools.")));
}
