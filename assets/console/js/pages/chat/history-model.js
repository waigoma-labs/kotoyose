// DOM-free history classification and display names for the chat sidebar.

import { t } from "../../core/i18n.js";

export const HISTORY_KIND = Object.freeze({ MINE: "mine", AUTO: "auto", ALL: "all" });
export const CONSOLE_OWNER = "admin";

// Where a conversation came from: Kotoyose itself, or a tool whose history was imported (host or child).
export const HISTORY_SOURCE = Object.freeze({
  ALL: "all", KOTOYOSE: "kotoyose", CLAUDE: "claude", CODEX: "codex", CURSOR: "cursor", GROK: "grok",
});
export const SOURCE_LABELS = Object.freeze({
  kotoyose: "Kotoyose", claude: "Claude Code", codex: "Codex", cursor: "Cursor", grok: "Grok",
});
const IMPORTED_TOOLS = ["claude", "codex", "cursor", "grok"];
// An imported conversation whose tool is not one of the four: shown under All only, without a badge.
const OTHER_IMPORT = "other";

const DEFAULT_LABEL_FIELDS = ["edition_label"];

function normalizeRules(rules) {
  return {
    autoOwners: Array.isArray(rules?.autoOwners) ? rules.autoOwners : [],
    autoAliases: Array.isArray(rules?.autoAliases) ? rules.autoAliases : [],
    labelFields: Array.isArray(rules?.labelFields) ? rules.labelFields : DEFAULT_LABEL_FIELDS,
  };
}

// Items without an owners array are provisional (not saved yet), so they stay in "mine".
export function classifySession(item, rules) {
  const { autoOwners, autoAliases } = normalizeRules(rules);
  if (!Array.isArray(item.owners)) return "mine";
  // Once the Console has continued a conversation, it is always the user's own.
  if (item.owners.includes(CONSOLE_OWNER)) return "mine";
  // An import whose file says another tool started it (codex exec, an SDK, `claude -p`) is automated.
  if (item.origin_by_tool === true) return "auto";
  if (item.owners.length > 0) {
    return item.owners.every((owner) => autoOwners.includes(owner)) ? "auto" : "unclassified";
  }
  return autoAliases.includes(item.model) ? "auto" : "unclassified";
}

function importOrigin(item) {
  const origin = typeof item?.origin_source === "string" ? item.origin_source : "";
  if (origin === "import") return { child: null };
  if (origin.startsWith("child:")) return { child: origin.slice("child:".length) || null };
  return null;
}

// "kotoyose" for anything not imported; the tool name for imports of a known tool; "other" otherwise.
export function sessionSource(item) {
  if (!importOrigin(item)) return HISTORY_SOURCE.KOTOYOSE;
  return IMPORTED_TOOLS.includes(item.provider) ? item.provider : OTHER_IMPORT;
}

export function matchesSource(item, source) {
  if (!source || source === HISTORY_SOURCE.ALL) return true;
  return sessionSource(item) === source;
}

// The row label for an imported conversation: its tool, with the child's name in the tooltip. Null otherwise.
export function sourceBadge(item) {
  const source = sessionSource(item);
  if (source === HISTORY_SOURCE.KOTOYOSE || source === OTHER_IMPORT) return null;
  const label = SOURCE_LABELS[source];
  const { child } = importOrigin(item);
  return { label, title: child ? t`${label} · from ${child}` : label };
}

// kind (Mine / Automated / All) and source combine with AND.
export function filterSessions(items, kind, rules, source = HISTORY_SOURCE.ALL) {
  const bySource = items.filter((item) => matchesSource(item, source));
  if (kind === HISTORY_KIND.ALL) return bySource;
  if (kind === HISTORY_KIND.AUTO) return bySource.filter((item) => classifySession(item, rules) === "auto");
  return bySource.filter((item) => classifySession(item, rules) !== "auto");
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function labelFrom(title, fields) {
  if (typeof title !== "string") return null;
  for (const field of fields) {
    const match = new RegExp(`"${escapeRegExp(field)}"\\s*:\\s*"([^"]{1,24})"`).exec(title);
    if (match) return match[1];
  }
  return null;
}

function defaultFormatTime(iso) {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  const pad = (n) => String(n).padStart(2, "0");
  return `${pad(date.getMonth() + 1)}/${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

// The registered label of an automated run, or null when the title has none (custom titles win elsewhere).
export function labelTitle(item, rules) {
  if (classifySession(item, rules) !== "auto") return null;
  return labelFrom(item.title, normalizeRules(rules).labelFields);
}

// Automated runs carry a short label inside the (truncated) JSON title; show it with the time.
export function displayTitle(item, rules, { formatTime = defaultFormatTime } = {}) {
  if (item.custom_title) return item.custom_title;
  if (item.auto_title) return item.auto_title;
  const label = labelTitle(item, rules);
  if (label) {
    const time = formatTime(item.last_seen_at);
    return time ? `${label} · ${time}` : label;
  }
  return item.title || item.conversation_key || "—";
}

// Shown only while part of the matching list is still on the server.
export function historyRangeText({ loaded, total }) {
  return loaded < total ? t`${loaded} of ${total}` : "";
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

// Compact age for list rows: "now", "5m", "23h", "1d", "5mo", "2y". Empty when the time is unreadable.
export function shortAge(iso, now = Date.now()) {
  const then = new Date(iso).getTime();
  if (!iso || Number.isNaN(then)) return "";
  const age = Math.max(0, now - then);
  if (age < MINUTE) return t("now");
  if (age < HOUR) return `${Math.floor(age / MINUTE)}m`;
  if (age < DAY) return `${Math.floor(age / HOUR)}h`;
  if (age < 30 * DAY) return `${Math.floor(age / DAY)}d`;
  if (age < 365 * DAY) return `${Math.min(11, Math.floor(age / (30 * DAY)))}mo`;
  return `${Math.floor(age / (365 * DAY))}y`;
}
