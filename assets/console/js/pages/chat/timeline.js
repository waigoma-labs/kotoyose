import { noticeDividerModel, stripNotices, wakeLimitDividerModel } from "./agent-notice.js";
import { queuedDividerModel } from "./queue-model.js";
import { hasUserMessage } from "./rewind-model.js";
// Tool timeline, approval card, and historical turn view components (pure view — never calls fetch directly).

import { runTargetLabel } from "./helpers.js";
import { dot } from "../../components/badge.js";
import { el } from "../../core/dom.js";
import { rowMeta } from "../../components/list.js";
import { durationLabel, timeLabel, tokenPair } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { buildSegments, hasTextSegment, textOnlySegments } from "./segments.js";
import { buildSegmentView } from "./segment-view.js";
import { userMessageParts } from "./message-attachments.js";
import { buildUserMessage } from "./user-message.js";
import { buildQuestionCard } from "./question-card.js";
import { buildReviewNotes } from "./approval-review.js";
import { isQuestionApproval } from "./question-card-model.js";
import { buildTurnTail } from "./turn-tail.js";
import { isBackgroundChild, resolveHistoricalTurnStatus } from "./turn-status.js";

export { buildToolTimeline } from "./tool-timeline.js";

const APPROVAL_DECISION_META = Object.freeze({
  allow_once: Object.freeze({ className: "is-allowed", label: t("Allowed"), tone: "positive" }),
  allow_for_session: Object.freeze({ className: "is-allowed", label: t("Allowed for this session"), tone: "positive" }),
  reject_once: Object.freeze({ className: "is-rejected", label: t("Rejected"), tone: "negative" }),
});
const DEFAULT_DECIDED_META = Object.freeze({ className: "is-decided", label: t("Decided"), tone: "" });

export function buildApprovalCard(ev, onDecide) {
  const status = el("span", { class: "small muted", "aria-live": "polite" }, t("Waiting for decision"));
  const allowBtn = el("button", { type: "button", class: "btn btn-sm btn-primary" }, t("Allow once"));
  const rejectBtn = el("button", { type: "button", class: "btn btn-sm btn-quiet-danger" }, t("Reject once"));
  const headChip = el("span", { class: "chip chip-state" }, dot("warning"), t("Approval required"));
  // The server refuses a session-wide answer to a request that can only be allowed once.
  const sessionBtn = ev.once ? null : el("button", { type: "button", class: "btn btn-sm", onclick: () => decide("allow_for_session") }, t("Allow for this session"));
  const buttons = [allowBtn, sessionBtn, rejectBtn].filter(Boolean);
  const actions = el("div", { class: "chat-approval-actions" }, buttons, status);
  const card = el("div", { class: "chat-approval", role: "region", "aria-label": t("Tool approval request") },
    el("div", { class: "chat-approval-head" },
      headChip,
      ev.tool_kind ? el("span", { class: "place-tag" }, ev.tool_kind) : null),
    el("p", { class: "chat-approval-title mono" }, ev.title || ev.tool_call_id || t("Tool call")),
    buildReviewNotes(ev.review),
    actions);

  function applyDecision(decision) {
    if (!decision) return;
    const meta = APPROVAL_DECISION_META[decision] || DEFAULT_DECIDED_META;
    card.classList.remove("is-allowed", "is-rejected", "is-decided");
    card.classList.add(meta.className);
    headChip.replaceChildren(dot(meta.tone), meta.label);
    status.className = "small muted";
    status.textContent = meta.label;
    actions.replaceChildren(status);
  }

  async function decide(decision) {
    for (const button of buttons) button.disabled = true;
    status.className = "small muted";
    status.textContent = t("Submitting…");
    try {
      await onDecide(ev.request_id, decision);
      applyDecision(decision);
    } catch (err) {
      for (const button of buttons) button.disabled = false;
      status.className = "error";
      status.textContent = err.message;
    }
  }

  allowBtn.addEventListener("click", () => decide("allow_once"));
  rejectBtn.addEventListener("click", () => decide("reject_once"));

  if (ev.decision) applyDecision(ev.decision);
  card.syncDecision = applyDecision;
  return card;
}

/** The card for a pending permission request: the question card when it asks questions, else the approval card. */
export function buildPendingCard(ev, onDecide) {
  return isQuestionApproval(ev) ? buildQuestionCard(ev, onDecide) : buildApprovalCard(ev, onDecide);
}

export function buildNoticeDivider(model) {
  if (!model) return null;
  const toneClass = model.tone === "negative" ? " is-error" : "";
  return el("div", { class: `chat-handoff-divider chat-notice-divider${toneClass}` },
    el("div", { class: "chat-handoff-summary chat-handoff-summary--static" },
      el("span", { class: "chat-handoff-label chat-notice-label" },
        el("span", { class: "chat-notice-glyph", "aria-hidden": "true" }, "ⓘ"),
        " ",
        model.text)));
}

/** The marks at the head of a turn: "N queued messages" (sent together from the queue), then the notice / auto-resume line. */
function headDividerModels(source) {
  return [queuedDividerModel(source), noticeDividerModel(source)].filter(Boolean);
}

/** Changes when the head marks do, so a live turn rebuilds them only then. "" for none. */
export function headDividersKey(source) {
  return headDividerModels(source).map((model) => `${model.tone}:${model.text}`).join("|");
}

/** The head marks as one node (the mark itself when it is alone), or null. */
export function buildHeadDividers(source) {
  const nodes = headDividerModels(source).map(buildNoticeDivider);
  if (nodes.length <= 1) return nodes[0] ?? null;
  return el("div", { class: "chat-turn-head" }, nodes);
}

export function buildWakeStatusDivider(model) {
  if (!model) return null;
  const toneClass = model.isError ? " is-error" : " is-paused";
  return el("div", {
    class: `chat-handoff-divider chat-notice-divider chat-notice-divider--status${toneClass}`,
    role: "status",
  },
    el("div", { class: "chat-handoff-summary chat-handoff-summary--static" },
      el("span", { class: "chat-handoff-label chat-notice-label" },
        el("span", { class: "chat-notice-glyph", "aria-hidden": "true" }, "ⓘ"),
        " ",
        model.text)));
}

export function renderHistoricalTurn(turn, { initialEvents = null, loadEvents = null, catalog = null, agents = null, onFileLink = null, filePlace = null } = {}) {
  const nodes = [];
  const head = buildHeadDividers(turn);
  if (head) nodes.push(head);
  if (hasUserMessage(turn)) {
    nodes.push(buildUserMessage(userMessageParts(turn, stripNotices(turn.prompt || "")), { fallbackText: t("Attachment") }));
  }

  let latestAgents = Array.isArray(agents) ? agents : null;
  let loadedEvents = false;
  let eventsBtn = null;
  const tailWrap = el("div", { class: "chat-msg-tail" });
  const segmentView = buildSegmentView({ onToggle: () => syncToggleLabel(), onFileLink, filePlace });
  const segmentsId = turn.id != null ? `chat-segments-${turn.id}` : null;
  if (segmentsId) segmentView.node.setAttribute("id", segmentsId);

  function syncToggleLabel() {
    if (!eventsBtn) return;
    if (!segmentView.hasActivity()) {
      eventsBtn.textContent = t("No activity");
      eventsBtn.setAttribute("aria-expanded", "false");
      return;
    }
    const rows = segmentView.activityCount();
    // Warnings are shown under Activity but are not tool rows, so they do not add to the count.
    eventsBtn.textContent = rows > 0 ? t`Activity (${rows})` : (segmentView.hasWarnings() ? t("Activity") : t("Thinking"));
    eventsBtn.setAttribute("aria-expanded", String(segmentView.isAnyOpen()));
  }

  const target = el("div", { class: "chat-run-target small muted", hidden: true });
  const modelMeta = turn.model && !turn.model.startsWith("adhoc:") ? el("span", {}, turn.model) : null;
  function showTarget(label) {
    target.textContent = label ?? "";
    target.hidden = !label;
    if (modelMeta) modelMeta.hidden = Boolean(label);
  }

  /** Segments + the closing note for a turn. Without stored events the final text is the one text segment. */
  function renderTurnBody({ items, events }) {
    const status = resolveHistoricalTurnStatus(turn, events);
    const segments = hasTextSegment(items) ? items : [...items, ...textOnlySegments(turn.response || "")];
    segmentView.setHistorical(segments, { turnStatus: events?.length ? status : null });
    if (latestAgents) segmentView.syncAgents(latestAgents);
    tailWrap.replaceChildren(...buildTurnTail({
      status,
      hasText: hasTextSegment(segments),
      errorMessage: turn.error_message,
      backgroundChild: isBackgroundChild(turn.metadata),
    }));
  }

  function applyLoadedEvents(list, { expand = false } = {}) {
    const event = (list ?? []).findLast((item) => (item.kind ?? item.payload?.type) === "run_target");
    showTarget(runTargetLabel(event?.payload ?? event ?? turn._turnRecord?.runTarget, catalog));
    loadedEvents = true;
    renderTurnBody({ items: buildSegments(list), events: list });
    if (expand && segmentView.hasActivity()) segmentView.setAllOpen(true);
    syncToggleLabel();
  }

  if (turn.id != null && typeof loadEvents === "function") {
    eventsBtn = el("button", {
      type: "button",
      class: "btn btn-sm chat-events-toggle",
      "aria-expanded": "false",
      "aria-controls": segmentsId,
    }, t("Activity"));
    eventsBtn.addEventListener("click", async () => {
      if (loadedEvents) {
        if (!segmentView.hasActivity()) return;
        segmentView.setAllOpen(!segmentView.isAnyOpen());
        syncToggleLabel();
        return;
      }
      eventsBtn.disabled = true;
      eventsBtn.textContent = t("Loading…");
      try {
        const result = await loadEvents(turn.id);
        if (result?.status === "failed") {
          eventsBtn.textContent = t("Activity unavailable");
          eventsBtn.setAttribute("aria-expanded", "false");
          return;
        }
        const list = Array.isArray(result) ? result : (result?.items || result?.events || []);
        applyLoadedEvents(list, { expand: true });
      } catch {
        eventsBtn.textContent = t("Activity unavailable");
        eventsBtn.setAttribute("aria-expanded", "false");
      } finally {
        eventsBtn.disabled = false;
      }
    });
  }

  showTarget(runTargetLabel(turn._turnRecord?.runTarget, catalog));
  const liveRecord = turn._turnRecord;
  if (Array.isArray(initialEvents)) {
    applyLoadedEvents(initialEvents, { expand: false });
  } else if (liveRecord?.segments?.items?.length > 0) {
    // A turn that just finished in this page keeps its segments; the flat events only feed the status.
    loadedEvents = true;
    renderTurnBody({ items: liveRecord.segments?.items ?? [], events: liveRecord.events ?? [] });
    syncToggleLabel();
  } else {
    renderTurnBody({ items: [], events: null });
  }

  const metaParts = [
    modelMeta,
    turn.tokens_in != null || turn.tokens_out != null ? el("span", { class: "mono" }, tokenPair(turn.tokens_in, turn.tokens_out)) : null,
    turn.latency_ms != null ? el("span", { class: "mono" }, durationLabel(turn.latency_ms)) : null,
    turn.received_at ? el("span", { class: "mono" }, timeLabel(turn.received_at)) : null,
  ];

  const assistantNode = el("article", { class: "chat-msg chat-msg--assistant" },
    target, segmentView.node, tailWrap,
    el("div", { class: "chat-msg-meta" }, rowMeta(metaParts), eventsBtn));

  assistantNode.isHydrated = () => loadedEvents;
  assistantNode.hydrateEvents = (items) => {
    if (!Array.isArray(items) || loadedEvents) return false;
    applyLoadedEvents(items, { expand: false });
    return true;
  };
  assistantNode.syncAgents = (nextAgents) => {
    latestAgents = Array.isArray(nextAgents) ? nextAgents : null;
    return segmentView.syncAgents(latestAgents);
  };

  nodes.push(assistantNode);
  // The limit stopped the chain after this turn's response, so the line follows it.
  const limitDivider = wakeLimitDividerModel(turn);
  if (limitDivider) {
    // The conversation hides this line while its own wake footer shows the same fact.
    const limitNode = buildNoticeDivider(limitDivider);
    limitNode.wakeLimitLine = true;
    nodes.push(limitNode);
  }
  return nodes;
}
