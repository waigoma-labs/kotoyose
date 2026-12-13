// DOM-free history classification and display names for the chat sidebar.

export const HISTORY_KIND = Object.freeze({ MINE: "mine", AUTO: "auto", ALL: "all" });
export const CONSOLE_OWNER = "admin";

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

export function filterSessions(items, kind, rules) {
  if (kind === HISTORY_KIND.ALL) return items.slice();
  if (kind === HISTORY_KIND.AUTO) return items.filter((item) => classifySession(item, rules) === "auto");
  return items.filter((item) => classifySession(item, rules) !== "auto");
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
  const label = labelTitle(item, rules);
  if (label) {
    const time = formatTime(item.last_seen_at);
    return time ? `${label} · ${time}` : label;
  }
  return item.title || item.conversation_key || "—";
}

export function historyRangeText({ kind, shown, loaded, total }) {
  if (kind === HISTORY_KIND.ALL) return `${loaded} of ${total}`;
  return `${shown} shown · ${loaded} of ${total} loaded`;
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

// Compact age for list rows: "now", "5m", "23h", "1d", "5mo", "2y". Empty when the time is unreadable.
export function shortAge(iso, now = Date.now()) {
  const then = new Date(iso).getTime();
  if (!iso || Number.isNaN(then)) return "";
  const age = Math.max(0, now - then);
  if (age < MINUTE) return "now";
  if (age < HOUR) return `${Math.floor(age / MINUTE)}m`;
  if (age < DAY) return `${Math.floor(age / HOUR)}h`;
  if (age < 30 * DAY) return `${Math.floor(age / DAY)}d`;
  if (age < 365 * DAY) return `${Math.min(11, Math.floor(age / (30 * DAY)))}mo`;
  return `${Math.floor(age / (365 * DAY))}y`;
}
