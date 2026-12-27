// 右パネル (Agents と Commands) と同期判定で使う純粋な表示モデル (DOM 非依存)。

import { t } from "../../core/i18n.js";
import { formatToolStatus } from "./tool-event.js";

function parseTimestamp(value) {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value !== "string" || !value) return null;
  const ms = Date.parse(value);
  return Number.isFinite(ms) ? ms : null;
}

function formatElapsed(startedAt, endedAt, status, now) {
  const startMs = parseTimestamp(startedAt);
  if (startMs === null) return "—";
  const endMs = status === "running"
    ? now
    : (parseTimestamp(endedAt) ?? now);
  const diffSec = Math.max(0, Math.floor((endMs - startMs) / 1000));
  if (diffSec < 60) return `${diffSec}s`;
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hrs}h ${remMins}m` : `${hrs}h`;
}

function formatTool(tool, status) {
  if (status !== "running" || !tool) return null;
  if (typeof tool === "string") return tool || null;
  if (typeof tool !== "object") return null;
  const title = typeof tool.title === "string" && tool.title.trim()
    ? tool.title.trim()
    : (typeof tool.name === "string" ? tool.name.trim() : "");
  const rawStatus = typeof tool.status === "string" ? tool.status.trim() : "";
  const statusLabel = formatToolStatus(rawStatus);
  if (title && statusLabel) return `${title} — ${statusLabel}`;
  return title || null;
}

function formatLabel(row) {
  if (typeof row?.label === "string" && row.label.trim()) return row.label.trim();
  const compose = row?.compose;
  if (compose && typeof compose === "object") {
    const parts = [compose.model, compose.toolset].filter((v) => typeof v === "string" && v.trim());
    if (parts.length) return parts.join(" · ");
  }
  return row?.task_id || t("Agent");
}

function normalizeState(status, approvals) {
  const raw = typeof status === "string" ? status.toLowerCase() : "running";
  if ((raw === "running" || !raw) && approvals.length > 0) return "approval";
  if (raw === "cancelled" || raw === "canceled") return "cancelled";
  if (raw === "completed" || raw === "failed" || raw === "running") return raw;
  return "running";
}

function approvalCount(value) {
  if (typeof value === "number") return Number.isFinite(value) ? Math.max(0, value) : 0;
  if (value && typeof value.approvals === "number") return Math.max(0, value.approvals);
  if (Array.isArray(value?.agents)) {
    let total = 0;
    for (const agent of value.agents) {
      if (!agent?.delivered && Array.isArray(agent?.approvals)) {
        total += agent.approvals.length;
      }
    }
    return total;
  }
  return 0;
}

function hasId(setOrArray, id) {
  if (!id || !setOrArray) return false;
  if (typeof setOrArray.has === "function") return setOrArray.has(id);
  if (Array.isArray(setOrArray)) return setOrArray.includes(id);
  return false;
}

/** 未配送の子エージェント一覧を、始めた時刻の新しい順のパネル表示用の行データに整形する。 */
export function agentRows(payload, now = Date.now()) {
  const agents = Array.isArray(payload?.agents) ? payload.agents : [];
  const rows = [];
  for (const row of agents) {
    if (!row || row.delivered === true) continue;
    const rawStatus = typeof row.status === "string" ? row.status.toLowerCase() : "running";
    const approvals = Array.isArray(row.approvals) ? row.approvals : [];
    const state = normalizeState(rawStatus, approvals);
    const canStop = state === "running" || state === "approval";
    rows.push({
      taskId: row.task_id ?? null,
      conversationId: row.conversation_id ?? null,
      label: formatLabel(row),
      elapsed: formatElapsed(row.started_at, row.ended_at, rawStatus, now),
      startedMs: parseTimestamp(row.started_at),
      state,
      tool: formatTool(row.tool, rawStatus),
      approvals,
      canStop,
      errorText: typeof row.error === "string" && row.error ? row.error : null,
    });
  }
  return newestFirst(rows);
}

/** 終わったコマンドを、パネルに残す件数 (新しいものから)。 */
export const RECENT_FINISHED_COMMANDS = 3;

// コマンドの状態を、委譲の子の行と同じ見た目の状態 (STATE_META) に寄せる。
function commandState(status, exitCode) {
  if (status === "running") return "running";
  if (status === "exited" && exitCode === 0) return "completed";
  if (status === "killed") return "cancelled";
  return "failed";
}

function commandDetail(status, exitCode) {
  if (status === "running" || status === "killed") return null;
  if (status === "exited") return Number.isInteger(exitCode) ? t`exit ${exitCode}` : t("exited");
  if (status === "timeout") return t("timed out");
  if (status === "lost") return t("lost (restarted or disconnected)");
  return null;
}

const COMMAND_NAME_CHARS = 40;

// ラベルの無いコマンドは、命令の先頭を名前にする (無ければ ID)。
function commandName(label, command, id) {
  if (typeof label === "string" && label.trim()) return { name: label.trim(), hasLabel: true };
  const text = typeof command === "string" ? command.trim().replace(/\s+/g, " ") : "";
  if (!text) return { name: id, hasLabel: false };
  const chars = Array.from(text);
  return { name: chars.length > COMMAND_NAME_CHARS ? `${chars.slice(0, COMMAND_NAME_CHARS).join("")}…` : text, hasLabel: false };
}

/**
 * 会話のコマンドの一覧 (`/admin/chat/commands/{key}`) をパネルの行にする。実行中はすべて、
 * 終わったものは終了が新しい順に `RECENT_FINISHED_COMMANDS` 件まで。始めた時刻の新しい順に並べる。
 */
export function commandRows(payload, now = Date.now()) {
  const commands = Array.isArray(payload?.commands) ? payload.commands : [];
  const rows = [];
  for (const row of commands) {
    if (!row || typeof row.command_id !== "string") continue;
    const status = typeof row.status === "string" ? row.status : "running";
    const exitCode = Number.isInteger(row.exit_code) ? row.exit_code : null;
    const command = typeof row.command === "string" && row.command ? row.command : null;
    const { name, hasLabel } = commandName(row.label, command, row.command_id);
    rows.push({
      commandId: row.command_id,
      label: name,
      hasLabel,
      state: commandState(status, exitCode),
      elapsed: formatElapsed(row.started_at, row.ended_at, status, now),
      startedMs: parseTimestamp(row.started_at),
      command,
      detail: commandDetail(status, exitCode),
      canStop: status === "running",
      endedAt: parseTimestamp(row.ended_at) ?? 0,
    });
  }
  const running = rows.filter((row) => row.canStop);
  const finished = rows
    .filter((row) => !row.canStop)
    .sort((a, b) => b.endedAt - a.endedAt)
    .slice(0, RECENT_FINISHED_COMMANDS);
  return newestFirst([...running, ...finished]).map(({ endedAt, ...row }) => row);
}

function newestFirst(rows) {
  return rows
    .map((row, index) => ({ row, index }))
    .sort((a, b) => (b.row.startedMs ?? -Infinity) - (a.row.startedMs ?? -Infinity) || a.index - b.index)
    .map(({ row }) => row);
}

/** ヘッダーボタンやサイドバーに出す実行中人数と強調トーンを返す。 */
export function panelBadge(summaryEntry) {
  const agents = Math.max(0, Number(summaryEntry?.running) || 0);
  const commands = Math.max(0, Number(summaryEntry?.commands) || 0);
  const approvals = Math.max(0, Number(summaryEntry?.approvals) || 0);
  return {
    agents,
    commands,
    count: agents + commands,
    tone: approvals > 0 ? "attention" : "neutral",
  };
}

/** Running and approval counts worked out from a conversation's agents payload, for when the summary poll is stale. */
export function summaryFromPayload(payload) {
  const agents = Array.isArray(payload?.agents) ? payload.agents : [];
  let running = 0;
  let approvals = 0;
  for (const agent of agents) {
    if (agent?.status !== "running") continue;
    running += 1;
    if (Array.isArray(agent.approvals)) approvals += agent.approvals.length;
  }
  return { running, approvals };
}

/** The Tasks button's accessible name: its count and approval state are part of it, not only a visual badge. */
export function agentsButtonLabel(badge) {
  if (badge.count <= 0 && badge.tone !== "attention") return t("Background tasks");
  const state = [badge.count > 0 ? t`${badge.count} running` : null, badge.tone === "attention" ? t("needs approval") : null];
  return t`Background tasks (${state.filter(Boolean).join(", ")})`;
}

/** Side pane launcher text for Background tasks: the agents and commands running and the approval state, or null when there is nothing to say. */
export function launcherSummary(summaryEntry) {
  const badge = panelBadge(summaryEntry);
  const parts = [];
  if (badge.agents > 0) parts.push({ text: t`${badge.agents} ${badge.agents === 1 ? "agent" : "agents"} running`, tone: "" });
  if (badge.commands > 0) parts.push({ text: t`${badge.commands} ${badge.commands === 1 ? "command" : "commands"} running`, tone: "" });
  if (badge.tone === "attention") parts.push({ text: t("needs approval"), tone: "warning" });
  return parts.length ? { parts, count: badge.count, live: badge.count > 0 } : null;
}

/** 承認待ちが 0 件から 1 件以上に増えたときだけ自動でパネルを開く。 */
export function shouldAutoOpen(prev, next) {
  return approvalCount(prev) === 0 && approvalCount(next) > 0;
}

/** ポーリング結果から turnStore 同期 / 履歴再読込 / 何もしない のいずれかを決める。 */
export function wakeAction(summaryEntry, knownTurnIds, liveTurnIds) {
  if (!summaryEntry || typeof summaryEntry !== "object") return "noop";
  const parentTurnId = summaryEntry.parent_turn_id || null;
  if (parentTurnId && !hasId(liveTurnIds, parentTurnId)) {
    return "sync";
  }
  const wakeTurnId = summaryEntry.last_wake?.turn_id || null;
  if (wakeTurnId && wakeTurnId !== parentTurnId) {
    if (!hasId(liveTurnIds, wakeTurnId) && !hasId(knownTurnIds, wakeTurnId)) {
      return "reload";
    }
  }
  return "noop";
}

/** 自動起動が止まった理由、または起動失敗のエラー文言を返す。 */
export function wakeNotice(entry) {
  if (!entry || typeof entry !== "object") return null;
  if (typeof entry.wake_error === "string" && entry.wake_error.trim()) {
    return t`Could not resume automatically: ${entry.wake_error.trim()}`;
  }
  if (entry.chain?.stopped) {
    const limit = entry.chain?.limit;
    if (typeof limit === "number" && Number.isFinite(limit) && limit > 0) {
      return t`Auto-wake paused after ${limit} consecutive turns. Reply to continue.`;
    }
    return t("Auto-wake paused. Reply to continue.");
  }
  return null;
}

/** 子ごとに出す判断の履歴の件数 (新しいものから)。 */
export const DECISIONS_PER_AGENT = 3;

const DECISION_STAGES = Object.freeze({ rule: t("Rule"), judge: t("Judge"), parent: t("Parent"), user: t("You") });

// 結果の言葉。段が最後に決めた結果 (`decision`) と、判断役が答えた元の結果 (`judge_decision`) から作る。
function decisionResult(row) {
  if (row.decision === "allow") return t("allowed");
  if (row.decision === "deny") return t("denied");
  // The reason says what the judge answered; the result only says it was not taken.
  if (row.judge_decision === "allow") return t("not applied");
  if (row.judge_decision === "deny") return t("would deny, not applied");
  if (row.judge_decision === "unsure") return t("unsure");
  return t("no decision");
}

/**
 * `GET /admin/approval-decisions` の応答を、子 (task_id) ごとの履歴の行にする。応答は新しい順で、
 * 子ごとに `DECISIONS_PER_AGENT` 件まで。task_id の無い行は子に結べないので捨てる。
 * 理由は伏せ済みだが、子が判断役に言わせた文でありうるので、描画側は textContent で出す。
 */
export function decisionHistory(payload) {
  const rows = Array.isArray(payload?.decisions) ? payload.decisions : [];
  const byTask = new Map();
  for (const row of rows) {
    const taskId = typeof row?.task_id === "string" ? row.task_id : "";
    const stage = typeof row?.stage === "string" ? DECISION_STAGES[row.stage] : null;
    if (!taskId || !stage) continue;
    const list = byTask.get(taskId) ?? [];
    if (list.length >= DECISIONS_PER_AGENT) continue;
    const result = decisionResult(row);
    const reason = typeof row.reason === "string" ? row.reason.trim() : "";
    list.push({
      id: row.id ?? null,
      stage: row.stage,
      result,
      outcome: row.decision === "allow" || row.decision === "deny" ? row.decision : "pass",
      text: `${stage}: ${result}${reason ? ` — ${reason}` : ""}`,
      tool: typeof row.tool_title === "string" && row.tool_title ? row.tool_title : null,
    });
    byTask.set(taskId, list);
  }
  return byTask;
}

/** 判断の履歴を取り直すかを決める印。子の増減・状態の変化・承認の数の変化で変わる。 */
export function decisionsSignature(payload) {
  const agents = Array.isArray(payload?.agents) ? payload.agents : [];
  return agents
    .filter((row) => row && row.delivered !== true && row.task_id)
    .map((row) => `${row.task_id}:${row.status}:${Array.isArray(row.approvals) ? row.approvals.length : 0}`)
    .join("|");
}

/** 取り直す必要があるか。子がいて、印が変わったか、まだ走っている子がいて前回から `minMs` 経ったとき。 */
export function shouldFetchDecisions(payload, lastSignature, lastAt, now, minMs) {
  const signature = decisionsSignature(payload);
  if (!signature) return false;
  if (signature !== lastSignature) return true;
  const running = (payload.agents ?? []).some((row) => row && row.delivered !== true && row.status === "running");
  return running && now - lastAt >= minMs;
}
