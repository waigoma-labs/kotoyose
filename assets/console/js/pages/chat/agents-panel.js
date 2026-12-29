// The Agents section of the side pane's Background tasks: delegated child agents, approvals and stop (background
// commands are the other section, commands-panel.js). Where it shows (and the drawer on a phone) belongs to side-pane.js and the header's Tasks
// button to agents-toggle.js; this module only draws the list and tells its owner when an approval first appears.

import { el, preservingFocus } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { chatHref } from "../executions/routes.js";
import { agentRows, decisionHistory, launcherSummary, panelBadge, shouldAutoOpen, summaryFromPayload, wakeNotice } from "./agents-model.js";
import { createStopControl, taskRow } from "./task-row.js";
import { buildPendingCard } from "./timeline.js";

export function mountAgentsPanel({ onCancelAgent, onDecideApproval, onApprovalNeeded } = {}) {
  let currentKey = null;
  let currentPayload = null;
  let currentDecisions = new Map();
  let currentSummary = null;
  let prevApprovals = 0;
  let lastRenderSignature = null;
  const approvalCards = new Map();
  const stop = createStopControl({
    onStop: onCancelAgent,
    fallbackError: t("Could not stop agent"),
    redraw: () => {
      lastRenderSignature = null;
      renderBody();
    },
  });

  const body = el("div", { class: "chat-agents-body" });
  // The summary poll and the conversation poll run in parallel, so the open conversation's
  // approval count is the larger of the two; a stale summary must not hide a new approval.
  function effectiveSummary() {
    const fallback = summaryFromPayload(currentPayload);
    const summaryApprovals = Number(currentSummary?.approvals) || 0;
    return {
      running: currentSummary?.running ?? fallback.running,
      approvals: Math.max(summaryApprovals, fallback.approvals),
    };
  }

  function buildAgentItem(row) {
    const errMsg = (row.taskId && stop.error(row.taskId)) || row.errorText;

    if (!row.canStop && row.taskId) stop.forget(row.taskId);

    // The name is the way into the child's conversation, when it has one.
    const name = row.conversationId
      ? el("a", { class: "chat-agent-link", href: chatHref(row.conversationId) }, row.label)
      : el("span", {}, row.label);

    const approvalNodes = row.approvals
      .filter((approval) => approval?.request_id)
      .map((approval) => {
        let card = approvalCards.get(approval.request_id);
        if (!card) {
          card = buildPendingCard(approval, (requestId, decision, answers) => onDecideApproval?.(requestId, decision, answers));
          approvalCards.set(approval.request_id, card);
        }
        return card;
      });

    const isCancelledOnly = row.state === "cancelled" && !(row.taskId && stop.error(row.taskId));
    return taskRow({
      state: row.state,
      name,
      elapsed: row.elapsed,
      stop: row.canStop ? stop.button(row.taskId, row.label) : null,
      details: [
        row.tool ? el("div", { class: "chat-agent-tool small muted mono" }, row.tool) : null,
        row.decisions?.length ? el("div", { class: "chat-agent-decisions", role: "group", "aria-label": t("Recent approval decisions") },
          row.decisions.map((line) => el("p", {
            class: `hint chat-agent-decision is-${line.outcome}`,
            title: line.tool || null,
          }, line.text))) : null,
        errMsg ? el("p", { class: isCancelledOnly ? "hint chat-agent-error" : "error chat-agent-error" }, errMsg) : null,
        approvalNodes.length ? el("div", { class: "chat-approvals-wrap" }, approvalNodes) : null,
      ],
    });
  }

  function renderBody() {
    const noticeText = wakeNotice(currentPayload);
    const rows = agentRows(currentPayload)
      .map((r) => ({ ...r, decisions: currentDecisions.get(r.taskId) ?? [] }));
    const signature = JSON.stringify({
      noticeText,
      isError: Boolean(currentPayload?.wake_error),
      rows: rows.map((r) => ({
        ...r,
        stopping: r.taskId ? stop.isStopping(r.taskId) : false,
        cancelError: r.taskId ? stop.error(r.taskId) : null,
      })),
    });
    if (signature === lastRenderSignature) return;
    lastRenderSignature = signature;

    const activeApprovalIds = new Set();
    for (const row of rows) {
      for (const approval of row.approvals) {
        if (approval?.request_id) activeApprovalIds.add(approval.request_id);
      }
    }
    for (const requestId of [...approvalCards.keys()]) {
      if (!activeApprovalIds.has(requestId)) approvalCards.delete(requestId);
    }

    const children = [];
    if (noticeText) {
      children.push(el("div", {
        class: currentPayload?.wake_error ? "chat-agents-wake-notice is-error" : "chat-agents-wake-notice",
        role: "status",
      }, noticeText));
    }
    if (rows.length === 0) {
      children.push(el("p", { class: "hint chat-agents-empty" }, t("No background agents")));
    } else {
      children.push(el("ul", { class: "chat-agents-list" }, rows.map(buildAgentItem)));
    }
    preservingFocus(body, () => body.replaceChildren(...children));
  }

  function updateSummary(summaryEntry) {
    currentSummary = summaryEntry || null;
  }

  /** The child approval decisions of the open conversation (`null` clears them). Another conversation's list is ignored. */
  function updateDecisions(key, payload) {
    if (key !== currentKey) return;
    currentDecisions = payload ? decisionHistory(payload) : new Map();
    renderBody();
  }

  function updateConversation(key, payload) {
    if (key !== currentKey) {
      currentKey = key;
      prevApprovals = 0;
      lastRenderSignature = null;
      approvalCards.clear();
      stop.clear();
      currentDecisions = new Map();
    }
    currentPayload = payload || null;
    const nextApprovals = effectiveSummary().approvals;
    if (shouldAutoOpen(prevApprovals, nextApprovals)) onApprovalNeeded?.();
    prevApprovals = nextApprovals;
    renderBody();
  }

  function reset(nextKey = null) {
    currentKey = nextKey;
    currentPayload = null;
    currentSummary = null;
    prevApprovals = 0;
    lastRenderSignature = null;
    approvalCards.clear();
    stop.clear();
    currentDecisions = new Map();
    renderBody();
  }

  renderBody();

  return {
    node: body,
    updateSummary,
    updateConversation,
    updateDecisions,
    reset,
    badge: () => panelBadge(effectiveSummary()),
    summary: () => launcherSummary(effectiveSummary()),
  };
}
