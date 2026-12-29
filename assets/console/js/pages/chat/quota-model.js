// How much of the subscription is used on the connection that will run the next message (pure).
import { effectiveConnection } from "./selection/selection-model.js";
import { quotaConnections, quotaDisplayLabel, quotaResetInfo, quotaSources, quotaUse } from "../../components/provider-quota.js";
import { canonicalProviderId } from "../../components/provider-names.js";
import { tightestWindowIndex } from "../../core/format.js";
import { t } from "../../core/i18n.js";

/** The name of the connection a selection runs on, or null (a combo picks one only when it runs). */
export function selectedConnection(sel, catalog, config) {
  const named = sel?.mode === "alias" ? config?.aliases?.[sel.alias]?.connection : null;
  return named ?? effectiveConnection({ ...sel, mode: "compose" }, catalog)?.name ?? null;
}

/**
 * Whether a window limits `model`. Claude names a model in its own window ("Current week (Fable)") and Antigravity
 * names model groups ("Claude & GPT · Weekly"); a window that names nothing known applies to every model.
 */
export function windowApplies(label, model) {
  const ref = String(model ?? "").toLowerCase();
  const text = String(label ?? "").toLowerCase();
  const week = /^current week \((.+)\)$/.exec(text);
  if (week) return week[1] === "all models" || ref.includes(week[1].split(" ")[0]);
  const argon = ref.includes("argon");
  if (/^argon|^gemini 4 argon|^gemini-argon/.test(text)) return argon;
  if (/^gemini/.test(text)) return ref.includes("gemini") && !argon;
  if (/^3p-|^claude (and|&) gpt/.test(text)) return /claude|gpt/.test(ref);
  return true;
}

/**
 * The connections with numbers to show, the selected one first and then every other subscription. Connections that share
 * one quota are one entry.
 */
export function quotaList(connections, selected) {
  const first = connections.filter(({ id }) => id === selected);
  const list = [...first, ...quotaConnections(connections).shown.filter(({ id }) => id !== selected)];
  const sources = quotaSources(list);
  const seen = new Set();
  return list.filter(({ id }) => {
    const { quota, via, sameAs } = sources.get(id);
    const owner = via ?? sameAs ?? id;
    if (quota.length === 0 || seen.has(owner)) return false;
    seen.add(owner);
    return true;
  }).map(({ id }) => ({ id, quota: sources.get(id).quota, via: sources.get(id).via, selected: id === selected }));
}

/** `quotaList` by provider, the selected one's first: `[{ provider, entries }]`. */
export function quotaGroups(connections, selected) {
  const providers = new Map(connections.map(({ id, provider }) => [id, canonicalProviderId(provider) ?? id]));
  const groups = new Map();
  for (const entry of quotaList(connections, selected)) {
    const provider = providers.get(entry.id);
    groups.set(provider, [...(groups.get(provider) ?? []), entry]);
  }
  return [...groups].map(([provider, entries]) => ({ provider, entries }));
}

/** The window's length in a word, read from the provider's own name of it: the shown one is translated. */
const shortLabel = (raw, label) => {
  if (/5h|five_hour|session|^primary$/i.test(raw)) return "5h";
  return /week|7d|seven_day|^secondary$/i.test(raw) ? t("Week") : label.split(" · ").at(-1);
};

/** The numbers of the meter, taken from the window closest to its limit; null when nothing is known. */
export function quotaMeterModel(quota, model) {
  const windows = (Array.isArray(quota) ? quota : [])
    .filter((win) => Number.isFinite(Number(win?.used_percent ?? NaN)) && windowApplies(win.label || win.window, model));
  const win = windows[tightestWindowIndex(windows)];
  if (!win) return null;
  const { percent, tone } = quotaUse(win);
  const raw = String(win.label || win.window || "").trim();
  const label = quotaDisplayLabel(raw);
  const reset = quotaResetInfo(win).text;
  const resets = reset ? t` · resets ${reset}` : "";
  return {
    percent, short: shortLabel(raw, label),
    tone: { negative: "is-critical", warning: "is-warning" }[tone] ?? "",
    label: t`Quota: ${label} ${percent}% used${resets}`,
  };
}
