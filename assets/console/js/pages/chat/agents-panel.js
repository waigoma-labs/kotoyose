// Agents panel of the side pane: delegated child agents, approvals and stop. Where it shows (and the drawer on a phone)
// belongs to side-pane.js; this module only draws the list and tells its owner when an approval first appears.

import { dot, statusChip } from "../../components/badge.js";
import { el, preservingFocus } from "../../core/dom.js";
import { chatHref } from "../executions/routes.js";
import { agentRows, launcherSummary, panelBadge, shouldAutoOpen, wakeNotice } from "./agents-model.js";
import { buildApprovalCard } from "./timeline.js";

const STATE_META = Object.freeze({
  running: Object.freeze({ tone: "ring-positive", label: "Running" }),
  approval: Object.freeze({ tone: "warning", label: "Approval" }),
  completed: Object.freeze({ tone: "positive", label: "Completed" }),
  failed: Object.freeze({ tone: "negative", label: "Failed" }),
  cancelled: Object.freeze({ tone: "", label: "Cancelled" }),
});

function fallbackSummaryFromPayload(payload) {
  const agents = Array.isArray(payload?.agents) ? payload.agents : [];
  let running = 0;
  let approvals = 0;
  for (const agent of agents) {
    if (agent?.status === "running") {
      running += 1;
      if (Array.isArray(agent.approvals)) approvals += agent.approvals.length;
    }
  }
  return { running, approvals };
}

export function mountAgentsPanel({ onCancelAgent, onDecideApproval, onToggle, onApprovalNeeded } = {}) {
  let currentKey = null;
  let currentPayload = null;
  let currentSummary = null;
  let prevApprovals = 0;
  let lastRenderSignature = null;
  const approvalCards = new Map();
  const stoppingIds = new Set();
  const cancelErrors = new Map();

  const countBadge = el("span", { class: "chat-agents-count mono", hidden: true });
  const toggle = el("button", {
    type: "button",
    class: "btn btn-sm chat-agents-toggle",
    "aria-controls": "chat-side-pane",
    "aria-expanded": "false",
    "aria-label": "Toggle agents panel",
    onclick: () => onToggle?.(toggle),
  }, "Agents", countBadge);

  const body = el("div", { class: "chat-agents-body" });
  // The summary poll and the conversation poll run in parallel, so the open conversation's
  // approval count is the larger of the two; a stale summary must not hide a new approval.
  function effectiveSummary() {
    const fallback = fallbackSummaryFromPayload(currentPayload);
    const summaryApprovals = Number(currentSummary?.approvals) || 0;
    return {
      running: currentSummary?.running ?? fallback.running,
      approvals: Math.max(summaryApprovals, fallback.approvals),
    };
  }

  function renderBadge() {
    const badge = panelBadge(effectiveSummary());
    countBadge.textContent = badge.count > 0 ? String(badge.count) : "";
    countBadge.hidden = badge.count <= 0;
    toggle.className = badge.tone === "attention"
      ? "btn btn-sm chat-agents-toggle is-attention"
      : "btn btn-sm chat-agents-toggle";
  }

  function buildAgentItem(row) {
    const meta = STATE_META[row.state] || STATE_META.running;
    const stopping = row.taskId ? stoppingIds.has(row.taskId) : false;
    const errMsg = (row.taskId && cancelErrors.get(row.taskId)) || row.errorText;

    if (!row.canStop && row.taskId) {
      stoppingIds.delete(row.taskId);
      cancelErrors.delete(row.taskId);
    }

    const stopBtn = row.canStop ? el("button", {
      type: "button",
      class: "btn btn-sm btn-quiet-danger chat-agent-stop",
      disabled: stopping,
      onclick: async () => {
        if (!row.taskId || stoppingIds.has(row.taskId)) return;
        stoppingIds.add(row.taskId);
        cancelErrors.delete(row.taskId);
        stopBtn.disabled = true;
        stopBtn.textContent = "Stopping…";
        try {
          await onCancelAgent?.(row.taskId);
        } catch (err) {
          stoppingIds.delete(row.taskId);
          cancelErrors.set(row.taskId, err?.message || "Could not stop agent");
          lastRenderSignature = null;
          renderBody();
        }
      },
    }, stopping ? "Stopping…" : "Stop") : null;

    const openLink = row.conversationId
      ? el("a", { class: "btn btn-sm chat-agent-open", href: chatHref(row.conversationId) }, "Open")
      : null;

    const approvalNodes = row.approvals
      .filter((approval) => approval?.request_id)
      .map((approval) => {
        let card = approvalCards.get(approval.request_id);
        if (!card) {
          card = buildApprovalCard(approval, (requestId, decision) => onDecideApproval?.(requestId, decision));
          approvalCards.set(approval.request_id, card);
        }
        return card;
      });

    const isCancelledOnly = row.state === "cancelled" && !(row.taskId && cancelErrors.has(row.taskId));
    return el("li", { class: `chat-agent-row is-${row.state}` },
      el("div", { class: "chat-agent-head" },
        el("span", { class: "chat-agent-name" }, dot(meta.tone), el("span", {}, row.label)),
        el("span", { class: "chat-agent-elapsed mono small muted" }, row.elapsed),
        el("span", { class: "chat-agent-actions" },
          row.state !== "running" ? statusChip({ tone: meta.tone, label: meta.label }) : null,
          openLink,
          stopBtn)),
      row.tool ? el("div", { class: "chat-agent-tool small muted mono" }, row.tool) : null,
      errMsg ? el("p", { class: isCancelledOnly ? "hint chat-agent-error" : "error chat-agent-error" }, errMsg) : null,
      approvalNodes.length ? el("div", { class: "chat-approvals-wrap" }, approvalNodes) : null);
  }

  function renderBody() {
    const noticeText = wakeNotice(currentPayload);
    const rows = agentRows(currentPayload);
    const signature = JSON.stringify({
      noticeText,
      isError: Boolean(currentPayload?.wake_error),
      rows: rows.map((r) => ({
        ...r,
        stopping: r.taskId ? stoppingIds.has(r.taskId) : false,
        cancelError: r.taskId ? cancelErrors.get(r.taskId) || null : null,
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
      children.push(el("p", { class: "hint chat-agents-empty" }, "No background agents"));
    } else {
      children.push(el("ul", { class: "chat-agents-list" }, rows.map(buildAgentItem)));
    }
    preservingFocus(body, () => body.replaceChildren(...children));
  }

  function updateSummary(summaryEntry) {
    currentSummary = summaryEntry || null;
    renderBadge();
  }

  function updateConversation(key, payload) {
    if (key !== currentKey) {
      currentKey = key;
      prevApprovals = 0;
      lastRenderSignature = null;
      approvalCards.clear();
      stoppingIds.clear();
      cancelErrors.clear();
    }
    currentPayload = payload || null;
    const nextApprovals = effectiveSummary().approvals;
    if (shouldAutoOpen(prevApprovals, nextApprovals)) onApprovalNeeded?.();
    prevApprovals = nextApprovals;
    renderBadge();
    renderBody();
  }

  function reset(nextKey = null) {
    currentKey = nextKey;
    currentPayload = null;
    currentSummary = null;
    prevApprovals = 0;
    lastRenderSignature = null;
    approvalCards.clear();
    stoppingIds.clear();
    cancelErrors.clear();
    renderBadge();
    renderBody();
  }

  renderBody();

  return {
    node: body,
    toggle,
    updateSummary,
    updateConversation,
    reset,
    /** The header button's aria-expanded: whether the side pane is showing this panel. */
    setShowing: (showing) => toggle.setAttribute("aria-expanded", String(Boolean(showing))),
    badge: () => panelBadge(effectiveSummary()),
    summary: () => launcherSummary(effectiveSummary()),
  };
}
