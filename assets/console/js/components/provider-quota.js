import { dot } from "./badge.js";
import { el } from "../core/dom.js";
import { resetLabel, tightestWindowIndex } from "../core/format.js";
import { t } from "../core/i18n.js";

/** When a window resets: `text` for the screen ("in 2h 5m"), `title` with the date. */
export function quotaResetInfo(win) {
  if (win && win.resets_at) {
    const targetMs = new Date(win.resets_at).getTime();
    const abs = Number.isFinite(targetMs)
      ? new Date(targetMs).toLocaleString([], {
          year: "numeric",
          month: "2-digit",
          day: "2-digit",
          hour: "2-digit",
          minute: "2-digit",
          hour12: false,
        })
      : String(win.resets_at);
    const rel = resetLabel(win.resets_at);
    const text = /^\d+[dhm]/.test(rel) ? t`in ${rel}` : rel;
    return { text, title: abs };
  }
  if (win && win.resets_text) {
    return { text: win.resets_text, title: win.resets_text };
  }
  return { text: "", title: null };
}

const AGY_BUCKET_LABELS = {
  "gemini-weekly": t("Gemini · Weekly"),
  "gemini-5h": t("Gemini · Session (5h)"),
  "3p-weekly": t("Claude & GPT · Weekly"),
  "3p-5h": t("Claude & GPT · Session (5h)"),
  "gemini-argon-wtu-weekly": t("Argon · Weekly"),
  "gemini-argon-wtu-5h": t("Argon · Session (5h)"),
};
const AGY_GROUP_ALIASES = {
  "gemini models": "Gemini",
  "claude and gpt models": t("Claude & GPT"),
  "gemini 4 argon": "Argon",
};

/**
 * Provider ごとに違う窓の名前を同じ言い方にそろえる (表示だけ。title には元の名前を残す)。
 * Claude CLI: "Current session" / "Current week (all models)" / "Current week (Fable)"
 * Codex:      "5h" / "7d"
 * Antigravity: "Gemini · Weekly" / "Gemini · Session (5h)" / "Claude & GPT · Weekly" / "Argon · Weekly"
 */
export function quotaDisplayLabel(raw) {
  const label = String(raw || "").trim();
  const lower = label.toLowerCase();
  if (lower === "current session" || lower === "5h" || lower === "primary") return t("Session (5h)");
  if (lower === "7d" || lower === "secondary" || lower === "current week (all models)") return t("Weekly (7d)");
  const week = /^current week \((.+)\)$/i.exec(label);
  if (week) return t`Weekly · ${week[1]}`;
  if (AGY_BUCKET_LABELS[lower]) return AGY_BUCKET_LABELS[lower];
  const groupWin = /^(.+?)\s*[·•]\s*(.+)$/.exec(label);
  if (groupWin) {
    const rawGroup = groupWin[1].trim();
    const group = AGY_GROUP_ALIASES[rawGroup.toLowerCase()] || rawGroup;
    const rawWin = groupWin[2].trim();
    const winLower = rawWin.toLowerCase();
    const win = (winLower === "weekly" || winLower === "7d" || winLower === "seven_day")
      ? t("Weekly")
      : (winLower === "5h" || winLower === "five_hour" || winLower === "session" || winLower === "session (5h)")
        ? t("Session (5h)")
        : rawWin;
    return `${group} · ${win}`;
  }
  return label || t("Quota");
}

/** The subscriptions whose quota is shown: all but those with "Show quota on Dashboard" off in Providers. */
export function quotaConnections(connections) {
  const subs = (connections || []).filter((conn) => conn && conn.kind === "subscription");
  const shown = subs.filter((conn) => conn.show_quota !== false);
  return { shown, hidden: subs.length - shown.length };
}

/**
 * Where each connection's numbers come from, by id: `{ quota, via, sameAs }`. `via` is the connection they are read
 * from, `sameAs` an earlier one in the list with exactly the same numbers; both are null for numbers of its own.
 */
export function quotaSources(connections) {
  const owners = new Map();
  return new Map(connections.map(({ id, quota_from, state }) => {
    const quota = Array.isArray(state?.quota) ? state.quota : [];
    const via = quota_from || state?.quota_via || null;
    const signature = quotaSignature(quota);
    const sameAs = via ? null : owners.get(signature) ?? null;
    if (signature && !owners.has(signature)) owners.set(signature, via ?? id);
    return [id, { quota, via, sameAs }];
  }));
}

const FILL_TONES = { positive: "ok", warning: "warning", negative: "danger" };

/** How full a window is: a whole percent and the tone that goes with it, the same steps wherever it is shown. */
export function quotaUse(win) {
  const percent = Math.max(0, Math.min(100, Math.round(Number(win?.used_percent) || 0)));
  return { percent, tone: percent >= 90 ? "negative" : percent >= 70 ? "warning" : "positive" };
}

export function renderQuotaRows(quota, { via = null } = {}) {
  const list = Array.isArray(quota) ? quota : [];
  if (list.length === 0) return null;
  return el("div", { class: "quota-rows" },
    via ? el("div", { class: "quota-via hint mono" }, t`via ${via}`) : null,
    list.map((win) => {
      const { percent: pct, tone } = quotaUse(win);
      const raw = win.label || win.window || "quota";
      const label = quotaDisplayLabel(raw);
      const reset = quotaResetInfo(win);
      return el("div", { class: "quota-win" },
        dot(tone),
        el("span", { class: "quota-label", title: raw }, label),
        el("div", { class: "quota-track" },
          el("div", { class: `quota-fill ${FILL_TONES[tone]}`, style: `width: ${pct}%` })),
        el("span", { class: "quota-pct mono" }, t`${pct}% used`),
        el("span", { class: "quota-reset mono", title: reset.title }, reset.text));
    }));
}

function quotaSignature(quota) {
  const list = Array.isArray(quota) ? quota : [];
  if (list.length === 0) return "";
  return JSON.stringify(list.map((win) => ({
    label: String((win && (win.label || win.window)) || ""),
    used_percent: (win && win.used_percent !== undefined) ? win.used_percent : null,
    resets_at: (win && win.resets_at !== undefined) ? win.resets_at : null,
    resets_text: (win && win.resets_text !== undefined) ? win.resets_text : null,
  })));
}

export function renderCompactQuota(quota, { kind = "via", sourceId, via = null, open = false, onToggle = () => {} } = {}) {
  const list = Array.isArray(quota) ? quota : [];
  if (list.length === 0 || !sourceId) return null;
  const idx = tightestWindowIndex(list);
  const tightest = idx >= 0 ? list[idx] : list[0];
  const { percent: pct, tone } = quotaUse(tightest);
  const reset = quotaResetInfo(tightest);
  const prefix = kind === "same" ? t`Same quota as ${sourceId}` : t`Quota via ${sourceId}`;
  const resetPart = reset.text ? t` · resets ${reset.text}` : "";
  const text = t`${prefix} · tightest ${pct}%${resetPart}`;

  let expanded = false;
  let rowsNode = null;
  const toggleBtn = el("button", {
    type: "button",
    class: `quota-compact is-${tone}`,
    "aria-expanded": "false",
    title: reset.title ? `${text} (${reset.title})` : text,
  },
  dot(tone),
  el("span", { class: "quota-compact-text" }, text));

  const wrap = el("div", { class: "quota-compact-wrap" }, toggleBtn);

  const setExpanded = (value) => {
    expanded = value;
    toggleBtn.setAttribute("aria-expanded", expanded ? "true" : "false");
    wrap.classList.toggle("is-expanded", expanded);
    if (expanded) {
      if (!rowsNode) {
        rowsNode = renderQuotaRows(list, { via });
      }
      if (rowsNode) wrap.append(rowsNode);
    } else if (rowsNode && rowsNode.parentNode) {
      rowsNode.parentNode.removeChild(rowsNode);
    }
  };

  toggleBtn.addEventListener("click", (event) => {
    event.preventDefault();
    event.stopPropagation();
    setExpanded(!expanded);
    onToggle(expanded);
  });
  if (open) setExpanded(true);

  return wrap;
}
