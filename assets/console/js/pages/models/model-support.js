// Models page logic for CLI-listed models: which rows are not supported and where each provider's list comes from.
// Pure functions: no DOM, so node tests cover them.

import { timeLabel } from "../../core/format.js";

/** Every model the page lists: the selectable ones, then the ones the provider's CLI no longer offers. */
export function pageModels(catalog) {
  return [...(catalog?.models ?? []), ...(catalog?.unsupported_models ?? [])];
}

/** True for a model the provider's CLI did not list on its last successful fetch. */
export function isUnsupported(model) {
  return model?.supported === false;
}

/** Hover text for the Not supported chip. */
export function unsupportedTitle(model) {
  const gone = model?.unavailable;
  if (gone) {
    const reason = gone.reason ? ` (${gone.reason})` : "";
    return `The provider answered HTTP ${gone.status}${reason} ${timeLabel(gone.at)}, so it is left out of the pickers until a run with it succeeds, 24 hours pass, or the Host restarts.`;
  }
  const seen = model?.last_seen ? ` Last seen ${timeLabel(model.last_seen)}.` : "";
  return `The provider's CLI no longer lists this model, so it is left out of the pickers.${seen}`;
}

/**
 * One line per provider whose list can come from a CLI: `{ provider, text, tone }`.
 * `tone` is "warning" when the last fetch failed, otherwise "". Sorted by provider.
 */
export function sourceLines(modelSources, format = timeLabel) {
  return Object.entries(modelSources ?? {}).sort(([a], [b]) => a.localeCompare(b)).map(([provider, info]) => {
    const parts = [];
    if (info.host === false) {
      parts.push("Bundled list", "Children are not queried");
    } else if (info.source === "cli") {
      parts.push("CLI list", `${info.count} ${info.count === 1 ? "model" : "models"}`, `fetched ${format(info.fetched_at)}`);
    } else {
      parts.push("Bundled list", info.error ? "CLI list unavailable" : "CLI list not fetched yet");
    }
    if (info.error) parts.push(`Last refresh failed: ${info.error}`);
    return { provider, text: parts.join(" · "), tone: info.error ? "warning" : "" };
  });
}
