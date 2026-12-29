// Secrets: pure data helpers (names, display strings, references that are not managed yet).

import { t } from "../../core/i18n.js";

export function suggestSecretName(raw) {
  return String(raw || "")
    .replace(/[^A-Za-z0-9_.-]+/g, "-")
    .replace(/^[-._]+|[-._]+$/g, "")
    .toLowerCase()
    .slice(0, 128) || "secret-key";
}

/** Offered before any tag exists, so the first secret can already say what it is. */
const COMMON_TAGS = [t("API key"), "Token", t("Password")];

export function tagSuggestions(byName) {
  return [...new Set([...COMMON_TAGS, ...Object.values(byName || {}).flat()])];
}

const HEADER_PLACEHOLDER = /\{\{header:[A-Za-z0-9-]+\}\}/;

function unmanagedConnections(config) {
  const items = [];
  for (const [connName, conn] of Object.entries(config?.connections || {}).sort()) {
    if (!conn?.secret || !conn.secret.startsWith("env:")) continue;
    items.push({
      kind: "connection",
      target: connName,
      label: `connection:${connName} (${conn.provider || ""})`,
      current: conn.secret,
      suggested_name: suggestSecretName(conn.secret.slice(4)),
    });
  }
  return items;
}

function unmanagedMcpValues(mcpName, server) {
  const items = [];
  for (const section of ["env", "headers"]) {
    const mapping = server?.[section];
    if (!mapping || typeof mapping !== "object") continue;
    for (const [key, val] of Object.entries(mapping).sort()) {
      if (typeof val !== "string" || !val || HEADER_PLACEHOLDER.test(val)) continue;
      items.push({
        kind: "mcp",
        target: `mcp:${mcpName}.${section}.${key}`,
        label: `mcp:${mcpName} ${section}.${key}`,
        current: "literal",
        suggested_name: suggestSecretName(`${mcpName}-${key}`),
      });
    }
  }
  return items;
}

/** References still using `env:NAME` or literal values, derived from the config when the API does not list them. */
export function collectFallbackUnmanaged(config) {
  const mcps = Object.entries(config?.mcps || {}).sort()
    .flatMap(([name, server]) => unmanagedMcpValues(name, server));
  return [...unmanagedConnections(config), ...mcps];
}

export function formatMasked(entry) {
  if (!entry.set) return "—";
  return entry.last4 ? `••••${entry.last4}` : "••••";
}

/** "Used by openai, MCP weather", from the references the Host reports (`connections.openai`, `mcps.weather`). */
export const userNames = (usedBy) => usedBy
  .map((name) => name.replace(/^connections\./, "").replace(/^mcps\./, "MCP ").replace(/^settings\./, t("setting "))).join(", ");

export function usedByText(usedBy) {
  return usedBy.length ? t`Used by ${userNames(usedBy)}` : t("Not used");
}
