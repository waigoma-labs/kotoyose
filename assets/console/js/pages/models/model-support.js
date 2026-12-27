// Models page logic for CLI-listed models: which rows are not supported and where each provider's list comes from.
// Pure functions: no DOM, so node tests cover them.

import { timeLabel } from "../../core/format.js";
import { counted, t } from "../../core/i18n.js";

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
    return t`The provider answered HTTP ${gone.status}${reason} ${timeLabel(gone.at)}, so it is left out of the pickers until a run with it succeeds, 24 hours pass, or the Host restarts.`;
  }
  const seen = model?.last_seen ? t` Last seen ${timeLabel(model.last_seen)}.` : "";
  return t`The provider's CLI no longer lists this model, so it is left out of the pickers.${seen}`;
}

/** Short text for one Child connection's list state (`model_sources[*].children[]`, `connection.model_list`). */
export function childListText(info, format = timeLabel) {
  const models = counted(info.count, "model");
  const last = info.fetched_at ? t`last list ${models}, fetched ${format(info.fetched_at)}` : "";
  const withLast = (head) => (last ? `${head} (${last})` : head);
  switch (info.status) {
    case "fetched": return t`${models}, fetched ${format(info.fetched_at)}`;
    case "failed": return withLast(t`failed: ${info.error || t("unknown")}`);
    case "pending": return t("fetching");
    case "offline": return withLast(t("not queried: Child offline"));
    case "unsupported": return withLast(t("not queried: Child app does not list models"));
    case "policy_off": return withLast(t("not queried: disabled by the Child's policy"));
    default: return "";
  }
}

/**
 * One line per provider whose list can come from a CLI: `{ provider, text, tone }`.
 * `tone` is "warning" when the last fetch failed, otherwise "". Sorted by provider.
 */
export function sourceLines(modelSources, format = timeLabel) {
  return Object.entries(modelSources ?? {}).sort(([a], [b]) => a.localeCompare(b)).map(([provider, info]) => {
    const parts = [];
    if (info.source === "cli") {
      parts.push(t("CLI list"), counted(info.count, "model"), t`fetched ${format(info.fetched_at)}`);
    } else {
      parts.push(t("Bundled list"), info.error ? t("CLI list unavailable") : t("CLI list not fetched yet"));
    }
    if (info.error) parts.push(t`Last refresh failed: ${info.error}`);
    // Children are asked too; the ones that cannot be asked say why.
    const children = (info.children ?? []).map((child) => `${child.child}: ${childListText(child, format)}`);
    if (children.length) parts.push(t`Children: ${children.join("; ")}`);
    return { provider, text: parts.join(" · "), tone: info.error ? "warning" : "" };
  });
}
