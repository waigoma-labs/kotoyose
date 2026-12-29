// MCP servers registered on a Child, offered next to the Host's own as `child:<name>` references.

import { t } from "../core/i18n.js";

const PREFIX = "child:";

const named = (item) => (typeof item === "string" ? { name: item } : item ?? {});

/** Child MCP references known to the Host, each with the Children that have it (an offline Child keeps its list). */
function childMcps(children) {
  const found = new Map();
  for (const child of children ?? []) {
    if (child.revoked) continue;
    for (const { name, description } of (child.mcp ?? []).map(named)) {
      if (!name) continue;
      const entry = found.get(PREFIX + name) ?? { on: [], description: null };
      entry.on.push(child.connected === false ? t`${child.name} (offline)` : child.name);
      entry.description ??= description ?? null;
      found.set(PREFIX + name, entry);
    }
  }
  return found;
}

/**
 * What a `child:<name>` reference is, in one line: its description, the Children that have it, and that a place on
 * the Host cannot use it. Null for a Host MCP. `children` is null when the list could not be read.
 */
export function childMcpNote(reference, children) {
  if (!reference.startsWith(PREFIX)) return null;
  const entry = childMcps(children).get(reference);
  if (!entry) return children ? t("Not on any child now. Only for places on a child.") : t("Only for places on a child.");
  return [entry.description, t`On ${entry.on.join(", ")}. Only for places on a child.`].filter(Boolean).join(" · ");
}

/** Options for the MCP list: the Host's servers, then every Child's. */
export function mcpOptions(hostOptions, children) {
  const onChildren = [...childMcps(children).keys()].sort().map((value) => ({
    value, label: value, description: childMcpNote(value, children), group: t("On a child"),
  }));
  if (!onChildren.length) return hostOptions;
  return [...hostOptions.map((option) => ({ ...option, group: t("On this Host") })), ...onChildren];
}
