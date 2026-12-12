export const FIXTURE_OWNERS = { console: "admin", bot: "briefing-bot", phone: "phone-app" };

const interval = 30 * 60 * 1000;

function session(key, timestamp, owner, title) {
  const seen = new Date(timestamp).toISOString();
  return {
    conversation_key: `chat:${key}`, runtime_session_id: null, provider: null,
    model: owner === FIXTURE_OWNERS.bot ? "secretary-briefing" : "local-claude",
    title, custom_title: null, turn_count: 1, first_seen_at: seen, last_seen_at: seen,
    total_tokens_in: 100, total_tokens_out: 50, project: null,
    is_active: false, live_status: null,
    origin_owner: owner, origin_source: owner === null ? "import:claude" : null,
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
    [null, "旅行の計画"],
    [phone, "買い物リスト"],
    [admin, "同じ名前の相談"],
    [null, "読書メモ"],
    [admin, "同じ名前の相談"],
    [phone, "散歩コース"],
    [null, "料理のメモ"],
    [admin, "週末の予定"],
  ];
  extras.forEach(([owner, title], i) => {
    items.push(session(`extra-${i}`, now - (60.5 + i * 65) * interval, owner, title));
  });
  items.push({
    ...session("mixed", now - 650.5 * interval, bot, "夕刊の続き"),
    owners: [admin, bot], turn_count: 2,
  });
  return items.sort((a, b) => b.last_seen_at.localeCompare(a.last_seen_at));
}

export function pageOf(items, { limit, offset, q }) {
  const query = (q ?? "").toLowerCase();
  const filtered = query ? items.filter(({ title, conversation_key }) =>
    title?.toLowerCase().includes(query) || conversation_key.toLowerCase().includes(query)) : items;
  return { items: filtered.slice(offset, offset + limit), total: filtered.length };
}
