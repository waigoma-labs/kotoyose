// The moving line under a running turn: animated dots, what the agent is doing now and how long the turn has run,
// so a long silent step (a slow command, a long think) does not look like a stalled turn.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { SEGMENT_TYPE, isWarningOnlySegment } from "./segments.js";

export const LIVE_ACTIVITY = Object.freeze({
  THINKING: t("Thinking"),
  TOOLS: t("Running tools"),
  WRITING: t("Writing"),
  WAITING: t("Waiting for you"),
});

const SEGMENT_ACTIVITY = Object.freeze({
  [SEGMENT_TYPE.THINKING]: LIVE_ACTIVITY.THINKING,
  [SEGMENT_TYPE.TOOLS]: LIVE_ACTIVITY.TOOLS,
  [SEGMENT_TYPE.TEXT]: LIVE_ACTIVITY.WRITING,
  // Just after an approval is decided, the approved tool runs.
  [SEGMENT_TYPE.APPROVAL]: LIVE_ACTIVITY.TOOLS,
  // A message handed to the running turn: the model goes on from it, so the turn is thinking.
  [SEGMENT_TYPE.STEER]: LIVE_ACTIVITY.THINKING,
});

/** What the running turn is doing: waiting on an undecided approval or question, else its latest segment's kind. */
export function liveActivityLabel(record) {
  const approvals = Array.isArray(record?.approvals) ? record.approvals : [];
  if (approvals.some((approval) => approval?.request_id && !approval.decision)) return LIVE_ACTIVITY.WAITING;
  const items = Array.isArray(record?.segments?.items) ? record.segments.items : [];
  // A tools segment holding only warnings runs no tool (a warning can arrive before the CLI starts one), so the
  // label comes from the latest segment that is not one.
  const latest = items.filter((segment) => !isWarningOnlySegment(segment)).at(-1);
  return SEGMENT_ACTIVITY[latest?.type] ?? LIVE_ACTIVITY.THINKING;
}

/** Whole seconds, as "8s", "1m 05s" or "1h 02m". */
export function elapsedLabel(ms) {
  const total = Math.max(0, Math.floor((Number(ms) || 0) / 1000));
  if (total < 60) return `${total}s`;
  const mins = Math.floor(total / 60);
  if (mins < 60) return `${mins}m ${String(total % 60).padStart(2, "0")}s`;
  return `${Math.floor(mins / 60)}h ${String(mins % 60).padStart(2, "0")}m`;
}

/**
 * @param {{ now?: () => number, setInterval?: Function, clearInterval?: Function }} [deps] clock hooks for tests
 */
export function buildLiveIndicator({ now = () => Date.now(), setInterval: every = globalThis.setInterval, clearInterval: stopEvery = globalThis.clearInterval } = {}) {
  const label = el("span", { class: "chat-live-label" }, LIVE_ACTIVITY.THINKING);
  const time = el("span", { class: "chat-live-time mono" }, "0s");
  const dots = el("span", { class: "chat-live-dots", "aria-hidden": "true" }, el("span"), el("span"), el("span"));
  const node = el("div", { class: "chat-live small" }, dots, label, time);
  let startedAt = now();
  let wasConnected = false;
  let timer = null;

  const tick = () => {
    // The view can be dropped without finishing (another conversation opened): stop with it.
    if (node.isConnected) wasConnected = true;
    else if (wasConnected) return stop();
    time.textContent = elapsedLabel(now() - startedAt);
  };
  function stop() {
    if (timer !== null) stopEvery(timer);
    timer = null;
  }
  timer = every?.(tick, 1000) ?? null;
  timer?.unref?.(); // a clock must never keep a test process (Node) alive

  return {
    node,
    sync(record) {
      if (typeof record?.startedAt === "number") startedAt = record.startedAt;
      const next = liveActivityLabel(record);
      if (label.textContent !== next) label.textContent = next;
      node.classList.toggle("is-waiting", next === LIVE_ACTIVITY.WAITING);
      time.textContent = elapsedLabel(now() - startedAt);
    },
    stop,
  };
}
