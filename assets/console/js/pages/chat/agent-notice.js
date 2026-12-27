// 通知ブロック (<agent-notification> / <command-notification> / <approval-request> / <restart-notification>) の除去と、会話タイムライン用区切り行の表示モデル (DOM 非依存)。

import { t } from "../../core/i18n.js";
import { wakeNotice } from "./agents-model.js";

// The server only prepends notice blocks to a prompt, so only the contiguous leading run (after optional whitespace) counts.
// A later block written by the owner (quoted or in a code fence) is ordinary text.
// Kinds: a delegated agent's result, a background command's end, a child's approval request put to the parent,
// and the line the Host sends to continue a turn that its restart or a usage limit cut off.
// What is inside a block was written by a child agent or a command, so it is never shown as the turn's words.
const BLOCK_TAGS = "agent-notification|command-notification|approval-request|restart-notification|limit-notification";
const LEADING_NOTICES_RE = new RegExp(`^\\s*(?:<(${BLOCK_TAGS})>[\\s\\S]*?<\\/\\1>\\s*)+`);
const NOTICE_BLOCK_CAPTURE_RE = new RegExp(`<(${BLOCK_TAGS})>([\\s\\S]*?)<\\/\\1>`, "g");
const KIND_BY_TAG = Object.freeze({
  "agent-notification": "agent",
  "command-notification": "command",
  "approval-request": "approval_request",
});
const LABEL_MAX_CHARS = 60;

// A tag counts only at the start of a line (the server writes each field on its own line), so text a child put
// inside a field cannot stand in for a real one.
function readTag(block, tag) {
  const match = new RegExp(`^<${tag}>([\\s\\S]*?)<\\/${tag}>\\r?$`, "m").exec(block);
  return match ? match[1].trim() : null;
}

function leadingNoticeBlocks(text) {
  const match = LEADING_NOTICES_RE.exec(text);
  return match ? match[0] : "";
}

/**
 * ユーザー発言の先頭に前置された通知ブロック (`<agent-notification>`・`<command-notification>`・`<approval-request>`) の連なりだけを除き、
 * 残った本文の先頭の空行と末尾の改行を詰める。本文中の後続のブロックはそのまま残す。
 */
export function stripNotices(text) {
  if (typeof text !== "string" || !text) return "";
  const lead = leadingNoticeBlocks(text);
  if (!lead) return text;
  const stripped = text
    .slice(lead.length)
    .replace(/^(?:[ \t]*\r?\n)+/, "")
    .replace(/(?:\r?\n[ \t]*)+$/, "");
  return stripped.trim() === "" ? "" : stripped;
}

function parseNoticeBlocks(text) {
  const lead = leadingNoticeBlocks(typeof text === "string" ? text : "");
  if (!lead) return [];
  const list = [];
  for (const match of lead.matchAll(NOTICE_BLOCK_CAPTURE_RE)) {
    // It is not a notice about anything; the turn's origin draws its line.
    if (match[1] === "restart-notification" || match[1] === "limit-notification") continue;
    const kind = KIND_BY_TAG[match[1]];
    const block = match[2];
    if (kind === "command") {
      const code = Number.parseInt(readTag(block, "exit-code") ?? "", 10);
      list.push({
        kind,
        task_id: readTag(block, "command-id"),
        agent: readTag(block, "label"),
        status: readTag(block, "status"),
        exit_code: Number.isInteger(code) ? code : null,
      });
    } else if (kind === "approval_request") {
      list.push({ kind, task_id: readTag(block, "request-id"), agent: readTag(block, "agent"), status: "approval_request" });
    } else {
      list.push({
        kind,
        task_id: readTag(block, "task-id"),
        agent: readTag(block, "agent"),
        status: readTag(block, "status"),
      });
    }
  }
  return list;
}

function noticeLabel(notice, { cut = false } = {}) {
  const text = [notice?.agent, notice?.task_id]
    .find((value) => typeof value === "string" && value.trim());
  if (!text) return t("agent");
  // The long-label cut is only for the newer kinds; an agent's label is shown as it always was.
  const chars = Array.from(text.trim());
  return cut && chars.length > LABEL_MAX_CHARS ? `${chars.slice(0, LABEL_MAX_CHARS).join("")}…` : chars.join("");
}

function noticeKind(notice) {
  if (notice?.kind === "command") return "command";
  if (notice?.kind === "approval_request" || notice?.status === "approval_request") return "approval_request";
  return "agent";
}

// A delegated agent's status. Anything the console does not know is kept as it is (neutral), never read as completed.
function normalizeStatus(status) {
  const raw = typeof status === "string" ? status.trim().toLowerCase() : "";
  if (raw === "completed") return "completed";
  if (raw === "failed" || raw === "error") return "failed";
  if (raw === "cancelled" || raw === "canceled") return "cancelled";
  return raw ? raw.slice(0, 20) : "updated";
}

const STATUS_WORDS = Object.freeze({
  completed: t("completed"), failed: t("failed"), cancelled: t("cancelled"), updated: t("updated"), finished: t("finished"),
  timeout: t("timed out"), lost: t("lost"), exited: t("exited"),
});
const statusWord = (status) => (Object.hasOwn(STATUS_WORDS, status) ? STATUS_WORDS[status] : status);

function toneForStatus(status) {
  if (status === "failed") return "negative";
  if (status === "completed") return "positive";
  return "neutral";
}

// How a command ended: `exited 0` is good, any other exit, a timeout or a lost command is not, a stop is neutral.
function commandOutcome(notice) {
  const status = normalizeStatus(notice?.status);
  const code = Number.isInteger(notice?.exit_code) ? notice.exit_code : null;
  const text = status === "exited" && code !== null ? t`exited ${code}` : statusWord(status);
  if (status === "exited") return { text, tone: code === null ? "neutral" : code === 0 ? "positive" : "negative" };
  if (status === "timeout" || status === "lost") return { text, tone: "negative" };
  return { text, tone: "neutral" };
}

/** One notice as a short phrase and tone: "writer completed", "command build exited 0", "approval request from writer". */
function describeNotice(notice) {
  const kind = noticeKind(notice);
  const label = noticeLabel(notice, { cut: kind !== "agent" });
  if (kind === "approval_request") return { kind, label, text: t`approval request from ${label}`, tone: "neutral" };
  if (kind === "command") {
    const outcome = commandOutcome(notice);
    return { kind, label, text: t`command ${label} ${outcome.text}`, tone: outcome.tone };
  }
  const status = normalizeStatus(notice?.status);
  return { kind, label, text: `${label} ${statusWord(status)}`, status, tone: toneForStatus(status) };
}

/** ターンまたはライブ記録から、通知・自動再開を示す区切り行の表示モデルを組み立てる。 */
export function noticeDividerModel(source) {
  if (!source || typeof source !== "object") return null;
  const origin = source.turnOrigin ?? source.turn_origin ?? source.metadata?.turn_origin ?? null;
  const rawNotices = source.wakeNotices ?? source.wake_notices ?? source.metadata?.wake_notices ?? null;
  const notices = Array.isArray(rawNotices) && rawNotices.length > 0
    ? rawNotices
    : parseNoticeBlocks(source.prompt);
  const wake = origin === "wake";
  if (origin === "resume" || origin === "limit_resume") {
    const text = origin === "resume" ? t("Resumed after a Host restart") : t("Resumed after a usage limit");
    if (notices.length === 0) return { text, wake: false, count: 0, tone: "neutral" };
    const carried = notices.length === 1 ? describeNotice(notices[0]).text : t`${notices.length} notifications`;
    return { text: `${text} (${carried})`, wake: false, count: notices.length, tone: "neutral" };
  }
  if (!wake && notices.length === 0) return null;

  if (wake && notices.length === 0) {
    return { text: t("Auto-resumed"), wake: true, count: 0, tone: "neutral" };
  }

  const described = notices.map(describeNotice);
  const onlyAgents = described.every((item) => item.kind === "agent");
  const sameTone = new Set(described.map((item) => item.tone)).size === 1 ? described[0].tone : "neutral";

  if (wake) {
    if (described.length === 1) {
      return { text: t`${described[0].text} (auto-resumed)`, wake: true, count: 1, tone: described[0].tone };
    }
    if (!onlyAgents) {
      return { text: t`${described.length} notifications (auto-resumed)`, wake: true, count: described.length, tone: sameTone };
    }
    const statuses = new Set(described.map((item) => item.status));
    const groupStatus = statuses.size === 1 ? [...statuses][0] : "finished";
    return {
      text: t`${described.length} agents ${statusWord(groupStatus)} (auto-resumed)`,
      wake: true,
      count: described.length,
      tone: statuses.size === 1 ? toneForStatus(groupStatus) : "neutral",
    };
  }

  if (described.length === 1) {
    const [only] = described;
    const text = only.kind === "approval_request"
      ? t`Sent with an ${only.text}`
      : only.kind === "command"
        ? t`Sent with result of command ${only.label}`
        : t`Sent with result from ${only.label}`;
    return { text, wake: false, count: 1, tone: "neutral" };
  }
  return {
    text: onlyAgents ? t`Sent with results from ${described.length} agents` : t`Sent with ${described.length} notifications`,
    wake: false,
    count: described.length,
    tone: "neutral",
  };
}

/**
 * 自動起床の連続上限で止まったことを示す行。親の turn の metadata `wake_limit_reached` ({limit, count}) から組み立てる。
 * 無ければ null。1 つの turn に 1 行だけ出す (metadata のキーは 1 つ)。
 */
export function wakeLimitDividerModel(source) {
  const reached = source?.metadata?.wake_limit_reached;
  if (!reached || typeof reached !== "object") return null;
  const { limit, count } = reached;
  if (!Number.isInteger(limit) || !Number.isInteger(count) || count < 0) return null;
  return {
    text: t`Auto-wake paused after ${count} ${count === 1 ? "wake" : "wakes"} (limit ${limit}).`,
    tone: "neutral",
  };
}

/** 連続上限到達や起動エラーで自動再開できなかったときの一時末尾行モデルを返す。 */
export function wakeStatusDividerModel(detail) {
  const text = wakeNotice(detail);
  if (!text) return null;
  const isError = Boolean(typeof detail?.wake_error === "string" && detail.wake_error.trim());
  return { text, isError };
}
