// How much of the subscription is used on the connection that will run the next message (pure).
import { effectiveConnection } from "./selection/selection-model.js";
import { quotaDisplayLabel } from "../../components/provider-quota.js";
import { resetLabel, tightestWindowIndex } from "../../core/format.js";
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
  const percent = Math.max(0, Math.min(100, Math.round(Number(win.used_percent))));
  const raw = String(win.label || win.window || "").trim();
  const label = quotaDisplayLabel(raw);
  const reset = win.resets_at ? resetLabel(win.resets_at) : null;
  const resets = reset ? t` · resets ${/^\d+[dhm]/.test(reset) ? "in " : ""}${reset}` : "";
  return {
    percent, short: shortLabel(raw, label),
    // The same steps as the bars of the Dashboard (provider-quota.js).
    tone: percent >= 90 ? "is-critical" : percent >= 70 ? "is-warning" : "",
    label: t`Quota: ${label} ${percent}% used${resets}`,
  };
}
