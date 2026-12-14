import { filterSessions } from "../../assets/console/js/pages/chat/history-model.js";

export const FIXTURE_OWNERS = { console: "admin", bot: "briefing-bot", phone: "phone-app" };

const interval = 30 * 60 * 1000;

// Imported rows carry origin_source "import" (this host) or "child:<name>", and the tool as provider.
function session(key, timestamp, owner, title, imported = { provider: "claude", origin_source: "import" }) {
  const seen = new Date(timestamp).toISOString();
  return {
    conversation_key: `chat:${key}`, runtime_session_id: null,
    provider: owner === null ? imported.provider : null,
    model: owner === FIXTURE_OWNERS.bot ? "secretary-briefing" : "local-claude",
    title, custom_title: null, turn_count: 1, first_seen_at: seen, last_seen_at: seen,
    total_tokens_in: 100, total_tokens_out: 50, project: null,
    is_active: false, live_status: null,
    origin_owner: owner, origin_source: owner === null ? imported.origin_source : null,
    owners: owner === null ? [] : [owner],
  };
}

export function mixedSessions({ now = Date.parse("2026-12-12T12:00:00Z") } = {}) {
  const { console: admin, bot, phone } = FIXTURE_OWNERS;
  const items = Array.from({ length: 700 }, (_, i) => {
    const timestamp = now - i * interval;
    const title = JSON.stringify({
      edition_label: "夕刊", generated_at: new Date(timestamp).toISOString(),
      items: [{ headline: "架空の街で週末に開かれる展示会のお知らせ".repeat(4) }],
    }).slice(0, 120);
    return session(`briefing-${i}`, timestamp, bot, title);
  });

  // Insert between briefings without changing their cadence.
  const extras = [
    [admin, '{"question":"JSON で聞いた相談"}'],
    [null, "旅行の計画", { provider: "claude", origin_source: "import" }],
    [null, "読書メモ", { provider: "cursor", origin_source: "import" }],
    [null, "料理のメモ", { provider: "codex", origin_source: "child:laptop" }],
    [phone, "買い物リスト"],
    [admin, "同じ名前の相談"],
    [admin, "同じ名前の相談"],
    [phone, "散歩コース"],
    [admin, "週末の予定"],
  ];
  extras.forEach(([owner, title, imported], i) => {
    items.push(session(`extra-${i}`, now - (60.5 + i * 65) * interval, owner, title, imported));
  });
  items.push({
    ...session("mixed", now - 650.5 * interval, bot, "夕刊の続き"),
    owners: [admin, bot], turn_count: 2,
  });
  return items.sort((a, b) => b.last_seen_at.localeCompare(a.last_seen_at));
}

// Acts like the server: kind/source/rules filter first, then search, then the page.
export function pageOf(items, { limit, offset, q, kind = "all", source = "all", autoOwners = [], autoAliases = [] }) {
  const query = (q ?? "").toLowerCase();
  const kept = filterSessions(items, kind, { autoOwners, autoAliases }, source);
  const filtered = query ? kept.filter(({ title, conversation_key }) =>
    title?.toLowerCase().includes(query) || conversation_key.toLowerCase().includes(query)) : kept;
  return { items: filtered.slice(offset, offset + limit), total: filtered.length };
}
