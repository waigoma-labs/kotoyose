// Child updates: pure formatting for the host's published packages (no DOM).

const LABELS = { "windows-x64": "Windows x64", "linux-x64": "Linux x64", "linux-arm64": "Linux arm64" };
const CHIPS = {
  current: { tone: "positive", label: "Up to date" },
  older: { tone: "warning", label: "Behind host" },
  missing: { tone: "", label: "Missing" },
  newer: { tone: "warning", label: "Ahead of host" },
};

/** "3 min ago" for an ISO time, or "" when there is none. */
export function ageLabel(iso, now = Date.now()) {
  const at = Date.parse(iso);
  if (!iso || Number.isNaN(at)) return "";
  const minutes = Math.floor(Math.max(0, now - at) / 60000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours} hr ago`;
  return `${Math.floor(hours / 24)} days ago`;
}

/** One row per platform: label, published version, status chip, last attempt and last error. */
export function childUpdateRows(view, now = Date.now()) {
  return (view?.platforms || []).map((item) => {
    const age = ageLabel(item.last_attempt_at, now);
    return {
      platform: item.platform,
      label: LABELS[item.platform] || item.platform,
      published: item.published_version ? `v${item.published_version}` : "Not published",
      isPublished: Boolean(item.published_version),
      chip: CHIPS[item.status] || { tone: "", label: String(item.status) },
      attempt: age ? `tried ${age}` : "",
      error: item.last_error || null,
    };
  });
}

export function summaryLine(view) {
  if (!view?.host_version) return "";
  const mode = view.auto_fetch
    ? "fetched automatically at startup"
    : "automatic fetch is off; use the button or publish by hand";
  return `Host v${view.host_version} · ${mode}`;
}

/** The fetch button: running (reported by the host or just clicked) disables it. */
export function fetchButtonState(view, pending) {
  const busy = Boolean(pending || view?.running);
  return { label: busy ? "Fetching…" : "Fetch from release", disabled: busy };
}
