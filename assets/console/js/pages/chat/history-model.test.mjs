import assert from "node:assert/strict";
import { test } from "node:test";
import { mixedSessions } from "../../../../../tests/support/chat-sessions-fixture.mjs";
import {
  CONSOLE_OWNER,
  HISTORY_KIND,
  HISTORY_SOURCE,
  classifySession,
  displayTitle,
  filterSessions,
  historyRangeText,
  labelTitle,
  matchesSource,
  sessionSource,
  shortAge,
  sourceBadge,
} from "./history-model.js";
import {
  HISTORY_KIND_KEY,
  HISTORY_RULES_KEY,
  HISTORY_SOURCE_KEY,
  loadHistoryKind,
  loadHistoryRules,
  loadHistorySource,
  saveHistoryKind,
  saveHistoryRules,
  saveHistorySource,
} from "./chat-preferences.js";

const RULES = { autoOwners: ["briefing-bot"], autoAliases: ["secretary-briefing"], labelFields: ["edition_label"] };
const EMPTY = { autoOwners: [], autoAliases: [], labelFields: ["edition_label"] };
const fixedTime = () => "12/12 21:00";

function item(overrides = {}) {
  return {
    conversation_key: "chat:x", title: "x", custom_title: null, model: "local-claude",
    origin_owner: null, origin_source: null, owners: [], last_seen_at: "2026-12-12T12:00:00.000Z",
    ...overrides,
  };
}

test("classify_table_follows_owner_then_alias_rules", () => {
  const cases = [
    ["manual json owned by admin", item({ owners: [CONSOLE_OWNER], model: "secretary-briefing" }), RULES, "mine"],
    ["automated run owned only by bot", item({ owners: ["briefing-bot"] }), RULES, "auto"],
    ["admin and bot mixed", item({ owners: [CONSOLE_OWNER, "briefing-bot"] }), RULES, "mine"],
    ["bot and phone-app mixed", item({ owners: ["briefing-bot", "phone-app"] }), RULES, "unclassified"],
    ["no owners and alias model", item({ owners: [], model: "secretary-briefing" }), RULES, "auto"],
    ["phone-app owner and alias model", item({ owners: ["phone-app"], model: "secretary-briefing" }), RULES, "unclassified"],
    ["no owners and no rules", item({ owners: [] }), EMPTY, "unclassified"],
    ["provisional without owners field", item({ owners: undefined }), RULES, "mine"],
  ];
  for (const [name, session, rules, expected] of cases) {
    assert.equal(classifySession(session, rules), expected, name);
  }
});

test("fixture_items_land_in_exactly_one_of_mine_or_auto", () => {
  const items = mixedSessions();
  const all = filterSessions(items, HISTORY_KIND.ALL, { autoOwners: ["briefing-bot"] });
  const mine = filterSessions(items, HISTORY_KIND.MINE, { autoOwners: ["briefing-bot"] });
  const auto = filterSessions(items, HISTORY_KIND.AUTO, { autoOwners: ["briefing-bot"] });

  assert.equal(all.length, items.length);
  assert.equal(auto.length, 700);
  assert.equal(mine.length, 10);
  assert.equal(mine.length + auto.length, all.length);
  const autoKeys = new Set(auto.map((s) => s.conversation_key));
  assert.equal(mine.some((s) => autoKeys.has(s.conversation_key)), false);
});

test("owner_null_sessions_stay_in_mine", () => {
  const session = item({ origin_owner: null, owners: [], title: "旅行の計画" });
  assert.equal(classifySession(session, RULES), "unclassified");
  assert.deepEqual(filterSessions([session], HISTORY_KIND.MINE, RULES), [session]);
});

test("empty_rules_show_every_session_in_mine", () => {
  const items = mixedSessions();
  assert.deepEqual(filterSessions(items, HISTORY_KIND.MINE, EMPTY), filterSessions(items, HISTORY_KIND.ALL, EMPTY));
});

test("sessions_with_the_same_title_are_both_kept", () => {
  const a = item({ conversation_key: "chat:a", title: "同じ名前の相談", owners: [CONSOLE_OWNER] });
  const b = item({ conversation_key: "chat:b", title: "同じ名前の相談", owners: [CONSOLE_OWNER] });
  assert.deepEqual(filterSessions([a, b], HISTORY_KIND.MINE, RULES), [a, b]);
});

test("automated_run_title_uses_label_and_time_from_truncated_json", () => {
  const session = mixedSessions().find((s) => s.conversation_key === "chat:briefing-0");
  assert.equal(session.title.length, 120);
  assert.equal(displayTitle(session, RULES, { formatTime: fixedTime }), "夕刊 · 12/12 21:00");
});

test("default_format_time_is_local_mm_dd_hh_mm", () => {
  const session = item({
    owners: ["briefing-bot"], title: '{"edition_label":"夕刊"}',
    last_seen_at: new Date(2026, 11, 12, 21, 0).toISOString(),
  });
  assert.equal(displayTitle(session, RULES), "夕刊 · 12/12 21:00");
});

test("label_of_25_chars_or_missing_label_falls_back_to_title", () => {
  const longLabel = "あ".repeat(25);
  const long = item({ owners: ["briefing-bot"], title: `{"edition_label":"${longLabel}"}` });
  const none = item({ owners: ["briefing-bot"], title: "週末の記録" });
  assert.equal(displayTitle(long, RULES, { formatTime: fixedTime }), long.title);
  assert.equal(displayTitle(none, RULES, { formatTime: fixedTime }), "週末の記録");
});

test("label_is_not_used_for_sessions_that_are_not_automated", () => {
  const session = item({ owners: [CONSOLE_OWNER], title: '{"edition_label":"夕刊"}' });
  assert.equal(displayTitle(session, RULES, { formatTime: fixedTime }), '{"edition_label":"夕刊"}');
});

test("custom_title_wins_over_everything", () => {
  const session = item({ owners: ["briefing-bot"], custom_title: "手動の名前", title: '{"edition_label":"夕刊"}' });
  assert.equal(displayTitle(session, RULES, { formatTime: fixedTime }), "手動の名前");
});

test("auto_title_sits_between_the_manual_title_and_the_rules", () => {
  const automated = item({ owners: ["briefing-bot"], title: '{"edition_label":"夕刊"}', auto_title: "夕刊の整理" });
  assert.equal(displayTitle(automated, RULES, { formatTime: fixedTime }), "夕刊の整理");
  assert.equal(displayTitle({ ...automated, custom_title: "手動の名前" }, RULES, { formatTime: fixedTime }), "手動の名前");
  assert.equal(displayTitle(item({ title: "first words", auto_title: null }), EMPTY), "first words");
});

test("display_title_falls_back_to_conversation_key_then_dash", () => {
  assert.equal(displayTitle(item({ title: "", conversation_key: "chat:k" }), EMPTY), "chat:k");
  assert.equal(displayTitle(item({ title: "", conversation_key: "" }), EMPTY), "—");
});

test("history_range_text_shows_loaded_of_total_only_while_rows_remain", () => {
  assert.equal(historyRangeText({ loaded: 50, total: 710 }), "50 of 710");
  assert.equal(historyRangeText({ loaded: 710, total: 710 }), "");
});

function throwingStorage() {
  return {
    getItem() { throw new Error("denied"); },
    setItem() { throw new Error("quota"); },
  };
}

test("load_history_rules_returns_defaults_when_storage_fails_or_json_is_broken", () => {
  const defaults = { autoOwners: [], autoAliases: [], labelFields: ["edition_label"] };
  assert.deepEqual(loadHistoryRules(throwingStorage()), defaults);
  assert.deepEqual(loadHistoryRules({ getItem: () => "{broken" }), defaults);
  assert.deepEqual(loadHistoryRules(null), defaults);
});

test("history_rules_round_trip_through_storage", () => {
  const values = new Map();
  const storage = { getItem: (k) => values.get(k) ?? null, setItem: (k, v) => values.set(k, v) };
  assert.equal(saveHistoryRules(RULES, storage), true);
  assert.ok(values.has(HISTORY_RULES_KEY));
  assert.deepEqual(loadHistoryRules(storage), RULES);
});

test("save_history_rules_returns_false_when_storage_throws", () => {
  assert.equal(saveHistoryRules(RULES, throwingStorage()), false);
});

test("history_kind_defaults_to_mine_and_round_trips", () => {
  const values = new Map();
  const storage = { getItem: (k) => values.get(k) ?? null, setItem: (k, v) => values.set(k, v) };
  assert.equal(loadHistoryKind(throwingStorage()), HISTORY_KIND.MINE);
  assert.equal(loadHistoryKind(storage), HISTORY_KIND.MINE);
  assert.equal(saveHistoryKind(HISTORY_KIND.ALL, storage), true);
  assert.ok(values.has(HISTORY_KIND_KEY));
  assert.equal(loadHistoryKind(storage), HISTORY_KIND.ALL);
  assert.equal(saveHistoryKind(HISTORY_KIND.AUTO, throwingStorage()), false);
});

test("labelTitle returns the registered label only for automated runs", () => {
  const bot = item({ owners: ["briefing-bot"], title: '{"edition_label":"夕刊","x":1}' });
  assert.equal(labelTitle(bot, RULES), "夕刊");
  assert.equal(labelTitle(bot, EMPTY), null);
  assert.equal(labelTitle(item({ owners: ["admin"], title: '{"edition_label":"夕刊"}' }), RULES), null);
  assert.equal(labelTitle(item({ owners: ["briefing-bot"], title: "plain" }), RULES), null);
});

test("shortAge picks the largest unit at each boundary", () => {
  const now = Date.UTC(2026, 11, 13, 12, 0, 0);
  const ago = (ms) => new Date(now - ms).toISOString();
  const MIN = 60_000, HOUR = 60 * MIN, DAY = 24 * HOUR;
  assert.equal(shortAge(ago(0), now), "now");
  assert.equal(shortAge(ago(59_999), now), "now");
  assert.equal(shortAge(ago(MIN), now), "1m");
  assert.equal(shortAge(ago(HOUR - 1), now), "59m");
  assert.equal(shortAge(ago(HOUR), now), "1h");
  assert.equal(shortAge(ago(23 * HOUR), now), "23h");
  assert.equal(shortAge(ago(DAY - 1), now), "23h");
  assert.equal(shortAge(ago(DAY), now), "1d");
  assert.equal(shortAge(ago(29 * DAY), now), "29d");
  assert.equal(shortAge(ago(30 * DAY), now), "1mo");
  assert.equal(shortAge(ago(150 * DAY), now), "5mo");
  assert.equal(shortAge(ago(359 * DAY), now), "11mo");
  assert.equal(shortAge(ago(365 * DAY), now), "1y");
  assert.equal(shortAge(ago(800 * DAY), now), "2y");
});

test("shortAge is empty for unreadable input and treats a future time as now", () => {
  assert.equal(shortAge("not a date"), "");
  assert.equal(shortAge(null), "");
  assert.equal(shortAge(undefined), "");
  assert.equal(shortAge(new Date(Date.now() + 5000).toISOString()), "now");
});

test("an import started by another tool is automated, unless the Console continued it", () => {
  const rules = {};
  assert.equal(classifySession({ owners: [], model: "m", origin_by_tool: true }, rules), "auto");
  assert.equal(classifySession({ owners: [], model: "m", origin_by_tool: false }, rules), "unclassified");
  assert.equal(classifySession({ owners: [], model: "m", origin_by_tool: null }, rules), "unclassified");
  assert.equal(classifySession({ owners: [], model: "m" }, rules), "unclassified");
  assert.equal(classifySession({ owners: ["admin"], model: "m", origin_by_tool: true }, rules), "mine");
});

test("sessionSource tells Kotoyose conversations from imports by tool", () => {
  assert.equal(sessionSource(item()), "kotoyose");
  assert.equal(sessionSource(item({ origin_source: "console", provider: "claude" })), "kotoyose");
  for (const tool of ["claude", "codex", "cursor", "grok"]) {
    assert.equal(sessionSource(item({ origin_source: "import", provider: tool })), tool);
    assert.equal(sessionSource(item({ origin_source: "child:laptop", provider: tool })), tool);
  }
  // An import of some other tool is not Kotoyose and not one of the four.
  assert.equal(sessionSource(item({ origin_source: "import", provider: "vim" })), "other");
  assert.equal(sessionSource(item({ origin_source: "import", provider: null })), "other");
  // A native conversation keeps its provider (a Claude alias) without being an import.
  assert.equal(sessionSource(item({ origin_source: null, provider: "claude" })), "kotoyose");
});

test("filterSessions combines the source with the kind by AND", () => {
  const rows = [
    item({ conversation_key: "a", origin_source: "import", provider: "cursor", owners: [] }),
    item({ conversation_key: "b", origin_source: "import", provider: "cursor", origin_by_tool: true, owners: [] }),
    item({ conversation_key: "c", origin_source: "child:pc", provider: "codex", owners: [] }),
    item({ conversation_key: "d", owners: [CONSOLE_OWNER] }),
  ];
  const keys = (kind, source) => filterSessions(rows, kind, EMPTY, source).map((r) => r.conversation_key);
  assert.deepEqual(keys(HISTORY_KIND.ALL, HISTORY_SOURCE.ALL), ["a", "b", "c", "d"]);
  assert.deepEqual(keys(HISTORY_KIND.ALL), ["a", "b", "c", "d"], "source defaults to All");
  assert.deepEqual(keys(HISTORY_KIND.ALL, "cursor"), ["a", "b"]);
  assert.deepEqual(keys(HISTORY_KIND.MINE, "cursor"), ["a"]);
  assert.deepEqual(keys(HISTORY_KIND.AUTO, "cursor"), ["b"]);
  assert.deepEqual(keys(HISTORY_KIND.ALL, "codex"), ["c"]);
  assert.deepEqual(keys(HISTORY_KIND.ALL, "kotoyose"), ["d"]);
  assert.deepEqual(keys(HISTORY_KIND.ALL, "grok"), []);
  assert.equal(matchesSource(rows[0], undefined), true);
});

test("sourceBadge labels imports by tool and names the child in the tooltip", () => {
  assert.deepEqual(sourceBadge(item({ origin_source: "import", provider: "claude" })), { label: "Claude Code", title: "Claude Code" });
  assert.deepEqual(sourceBadge(item({ origin_source: "child:laptop", provider: "grok" })), { label: "Grok", title: "Grok · from laptop" });
  assert.equal(sourceBadge(item()), null);
  assert.equal(sourceBadge(item({ origin_source: "import", provider: "vim" })), null);
});

test("the source choice is stored per browser, ignores junk, and survives a broken storage", () => {
  const store = new Map();
  const storage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, v) };
  assert.equal(HISTORY_SOURCE_KEY, "kotoyose.chat.historySource");
  assert.equal(loadHistorySource(storage), "all");
  assert.equal(saveHistorySource("cursor", storage), true);
  assert.equal(loadHistorySource(storage), "cursor");
  store.set(HISTORY_SOURCE_KEY, "vim");
  assert.equal(loadHistorySource(storage), "all");
  const broken = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("denied"); } };
  assert.equal(loadHistorySource(broken), "all");
  assert.equal(saveHistorySource("grok", broken), false);
});
