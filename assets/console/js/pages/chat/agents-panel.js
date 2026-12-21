// Agents panel of the side pane: delegated child agents, approvals and stop. Where it shows (and the drawer on a phone)
// belongs to side-pane.js and the header's Agents button to agents-toggle.js; this module only draws the list and tells
// its owner when an approval first appears.

import { dot, statusChip } from "../../components/badge.js";
import { el, preservingFocus } from "../../core/dom.js";
import { chatHref } from "../executions/routes.js";
import { decisionHistory, launcherSummary, panelBadge, panelRows, shouldAutoOpen, summaryFromPayload, wakeNotice } from "./agents-model.js";
import { buildPendingCard } from "./timeline.js";

const STATE_META = Object.freeze({
  running: Object.freeze({ tone: "ring-positive", label: "Running" }),
  approval: Object.freeze({ tone: "warning", label: "Approval" }),
  completed: Object.freeze({ tone: "positive", label: "Completed" }),
  failed: Object.freeze({ tone: "negative", label: "Failed" }),
  cancelled: Object.freeze({ tone: "", label: "Cancelled" }),
});

export function mountAgentsPanel({ onCancelAgent, onCancelCommand, onDecideApproval, onApprovalNeeded } = {}) {
  let currentKey = null;
  let currentPayload = null;
  let currentCommands = null;
  let currentDecisions = new Map();
  let currentSummary = null;
  let prevApprovals = 0;
  let lastRenderSignature = null;
  const approvalCards = new Map();
  const stoppingIds = new Set();
  const cancelErrors = new Map();
  const stoppingCommands = new Set();
  const commandErrors = new Map();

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
          card = buildPendingCard(approval, (requestId, decision, answers) => onDecideApproval?.(requestId, decision, answers));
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
      row.decisions?.length ? el("div", { class: "chat-agent-decisions", role: "group", "aria-label": "Recent approval decisions" },
        row.decisions.map((line) => el("p", {
          class: `hint chat-agent-decision is-${line.outcome}`,
          title: line.tool || null,
        }, line.text))) : null,
      errMsg ? el("p", { class: isCancelledOnly ? "hint chat-agent-error" : "error chat-agent-error" }, errMsg) : null,
      approvalNodes.length ? el("div", { class: "chat-approvals-wrap" }, approvalNodes) : null);
  }

  // A background command (started by the agent with start_command) reuses the child row: label, elapsed, stop.
  function buildCommandItem(row) {
    const meta = STATE_META[row.state] || STATE_META.running;
    const stopping = stoppingCommands.has(row.commandId);
    const errMsg = commandErrors.get(row.commandId);
    if (!row.canStop) {
      stoppingCommands.delete(row.commandId);
      commandErrors.delete(row.commandId);
    }
    const stopBtn = row.canStop ? el("button", {
      type: "button",
      class: "btn btn-sm btn-quiet-danger chat-agent-stop",
      disabled: stopping,
      onclick: async () => {
        if (stoppingCommands.has(row.commandId)) return;
        stoppingCommands.add(row.commandId);
        commandErrors.delete(row.commandId);
        stopBtn.disabled = true;
        stopBtn.textContent = "Stopping…";
        try {
          await onCancelCommand?.(row.commandId);
        } catch (err) {
          stoppingCommands.delete(row.commandId);
          commandErrors.set(row.commandId, err?.message || "Could not stop command");
          lastRenderSignature = null;
          renderBody();
        }
      },
    }, stopping ? "Stopping…" : "Stop") : null;
    // A running command shows its (shortened) text; a finished one shows how it ended.
    // Without a label the name already is the start of the command, so a running row has no second line.
    const line = row.canStop ? (row.hasLabel ? row.command : null) : row.detail;
    return el("li", { class: `chat-agent-row is-${row.state}` },
      el("div", { class: "chat-agent-head" },
        el("span", { class: "chat-agent-name", title: row.command || "" }, dot(meta.tone), el("span", {}, row.label)),
        el("span", { class: "chat-agent-elapsed mono small muted" }, row.elapsed),
        el("span", { class: "chat-agent-actions" },
          row.state !== "running" ? statusChip({ tone: meta.tone, label: meta.label }) : null,
          stopBtn)),
      line ? el("div", { class: "chat-agent-tool small muted mono" }, line) : null,
      errMsg ? el("p", { class: "error chat-agent-error" }, errMsg) : null);
  }

  function renderBody() {
    const noticeText = wakeNotice(currentPayload);
    // Delegated agents and background commands share one list, newest first.
    const all = panelRows(currentPayload, currentCommands)
      .map((r) => (r.kind === "agent" ? { ...r, decisions: currentDecisions.get(r.taskId) ?? [] } : r));
    const rows = all.filter((r) => r.kind === "agent");
    const signature = JSON.stringify({
      noticeText,
      isError: Boolean(currentPayload?.wake_error),
      rows: all.map((r) => (r.kind === "agent"
        ? {
          ...r,
          stopping: r.taskId ? stoppingIds.has(r.taskId) : false,
          cancelError: r.taskId ? cancelErrors.get(r.taskId) || null : null,
        }
        : {
          ...r,
          stopping: stoppingCommands.has(r.commandId),
          cancelError: commandErrors.get(r.commandId) || null,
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
    if (all.length === 0) {
      children.push(el("p", { class: "hint chat-agents-empty" }, "No background agents"));
    } else {
      children.push(el("ul", { class: "chat-agents-list" }, all.map((r) => (r.kind === "agent" ? buildAgentItem(r) : buildCommandItem(r)))));
    }
    preservingFocus(body, () => body.replaceChildren(...children));
  }

  function updateSummary(summaryEntry) {
    currentSummary = summaryEntry || null;
  }

  /** The conversation's background commands (`null` clears them). Another conversation's list is ignored. */
  function updateCommands(key, payload) {
    if (key !== currentKey) return;
    currentCommands = payload || null;
    renderBody();
  }

  /** The child approval decisions of the open conversation (`null` clears them). Another conversation's list is ignored. */
  function updateDecisions(key, payload) {
    if (key !== currentKey) return;
    currentDecisions = payload ? decisionHistory(payload) : new Map();
    renderBody();
  }

  function clearCommands() {
    currentCommands = null;
    stoppingCommands.clear();
    commandErrors.clear();
  }

  function updateConversation(key, payload) {
    if (key !== currentKey) {
      currentKey = key;
      prevApprovals = 0;
      lastRenderSignature = null;
      approvalCards.clear();
      stoppingIds.clear();
      cancelErrors.clear();
      currentDecisions = new Map();
      clearCommands();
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
    stoppingIds.clear();
    cancelErrors.clear();
    currentDecisions = new Map();
    clearCommands();
    renderBody();
  }

  renderBody();

  return {
    node: body,
    updateSummary,
    updateConversation,
    updateCommands,
    updateDecisions,
    reset,
    badge: () => panelBadge(effectiveSummary()),
    summary: () => launcherSummary(effectiveSummary()),
  };
}
