// What deleting a connection does to `models.<model>.connections`, the exclusive pin that limits which connections
// serve a model. The server unpins on delete; this module says so before the click.

import { t } from "../../core/i18n.js";

/** Models that list the connection, and the subset left with no pin (so any connection of the provider serves them). */
export function deleteImpact(config, connectionId) {
  const unpinned = [];
  const unrestricted = [];
  for (const [model, over] of Object.entries(config?.models || {})) {
    const pins = over?.connections || [];
    if (!pins.includes(connectionId)) continue;
    unpinned.push(model);
    if (pins.every((name) => name === connectionId)) unrestricted.push(model);
  }
  return { unpinned: unpinned.sort(), unrestricted: unrestricted.sort() };
}

/** The warning shown next to the delete confirmation, or "" when no model pins the connection. */
export function deleteNote(impact, providerLabel) {
  if (!impact.unpinned.length) return "";
  const parts = [t`Deleting this connection unpins: ${impact.unpinned.join(", ")}.`];
  if (impact.unrestricted.length) {
    parts.push(t`After that, ${impact.unrestricted.join(", ")} will be served by any ${providerLabel} connection, including API-key billed ones.`);
  }
  return parts.join(" ");
}
