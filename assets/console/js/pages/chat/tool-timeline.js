// Tool timeline view: one Thinking block plus one collapsible Activity list of tool rows (DOM only; no fetch).
// The turn view builds one of these per tools segment (see segment-view.js).

import { dot } from "../../components/badge.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import {
  finalizeToolEntryForTurnStatus,
  formatActivitySummary,
  isWarningEvent,
  overlayAgentEntry,
  warningCountLabel,
  warningLine,
  warningMessage,
} from "./tool-event.js";
import {
  buildToolRow,
  isEntryFailed,
  isIgnoredTimelineEvent,
  isThinkingEvent,
  mergeToolEntry,
  normalizeToolEvent,
  patchToolRow,
} from "./tool-row.js";

const THINKING_SUMMARY_LABEL = Object.freeze({
  streaming: t("Thinking…"),
  idle: t("Thinking"),
});

export function buildToolTimeline({ computeDiff = null, renderImage = null, onActivityToggle = null, summarize = formatActivitySummary } = {}) {
  const items = new Map();
  const openIds = new Set();
  let pendingLazyEntries = null;
  let thinkingText = "";
  let thinkingState = "idle";
  let userToggledActivity = false;
  let expectedActivityOpen = false;
  let hasFailedEntry = false;
  // Warning lines in the list. They are not in `items`, so count(), entries() and the summary leave them out.
  let noteCount = 0;

  const thinkingBody = el("div", { class: "chat-thinking-body" });
  const thinkingSummary = el("summary", { class: "chat-thinking-summary" }, THINKING_SUMMARY_LABEL.idle);
  const thinkingDetails = el("details", { class: "chat-thinking", hidden: true }, thinkingSummary, thinkingBody);

  const list = el("ul", { class: "chat-activity-list" });
  const summary = el("summary", { class: "chat-activity-summary" }, t("Activity"));
  const activityDetails = el("details", { class: "chat-activity", hidden: true }, summary, list);

  const wrapper = el("div", { class: "chat-timeline", hidden: true }, thinkingDetails, activityDetails);

  function materializeLazyRows() {
    if (!pendingLazyEntries) return;
    const entries = pendingLazyEntries;
    pendingLazyEntries = null;
    for (const [key, entry] of entries) {
      const node = buildToolRow(entry, {
        isOpen: false,
        onToggle: handleRowToggle,
        computeDiff,
        renderImage,
      });
      items.set(key, { entry, node });
      list.append(node);
    }
  }

  summary.addEventListener("click", () => {
    userToggledActivity = true;
  });
  activityDetails.addEventListener("toggle", () => {
    if (activityDetails.open !== expectedActivityOpen) {
      userToggledActivity = true;
    }
    expectedActivityOpen = activityDetails.open;
    if (activityDetails.open) materializeLazyRows();
    if (typeof onActivityToggle === "function") onActivityToggle(activityDetails.open);
  });

  function setActivityOpen(nextOpen) {
    const open = Boolean(nextOpen);
    expectedActivityOpen = open;
    if (open) materializeLazyRows();
    activityDetails.open = open;
  }

  function syncVisibility() {
    wrapper.hidden = thinkingDetails.hidden && activityDetails.hidden;
  }

  /** A warning as one line, appended in arrival order beside the tool rows. The full text is in the title. */
  function appendNote(message) {
    list.append(el("li", { class: "chat-activity-item chat-activity-note", title: message || null },
      dot("warning"),
      el("span", { class: "chat-activity-note-text" }, warningLine(message))));
    noteCount += 1;
  }

  /** The Activity heading: the base text, plus a warning count when the list holds warnings. */
  function renderHeading(base) {
    if (!noteCount) {
      summary.textContent = base;
      return;
    }
    summary.replaceChildren(base, el("span", { class: "chat-warning-count" }, warningCountLabel(noteCount)));
  }

  function renderThinking() {
    thinkingDetails.hidden = !thinkingText;
    thinkingSummary.textContent = THINKING_SUMMARY_LABEL[thinkingState] || THINKING_SUMMARY_LABEL.idle;
    thinkingBody.textContent = thinkingText || "";
    syncVisibility();
  }

  function handleRowToggle(id, isOpen) {
    if (!id) return;
    if (isOpen) openIds.add(id);
    else openIds.delete(id);
  }

  function allEntries() {
    if (pendingLazyEntries) return [...pendingLazyEntries.values()];
    return [...items.values()].map((item) => item.entry);
  }

  function updateActivitySummary() {
    const all = allEntries();
    activityDetails.hidden = all.length === 0 && noteCount === 0;
    syncVisibility();
    if (!all.length) {
      hasFailedEntry = false;
      activityDetails.className = "chat-activity";
      renderHeading(t("Activity"));
      return;
    }

    hasFailedEntry = all.some(isEntryFailed);
    activityDetails.className = hasFailedEntry ? "chat-activity is-error" : "chat-activity";
    renderHeading(summarize(all));
  }

  function upsertRow(key, ev) {
    materializeLazyRows();
    const existing = items.get(key);
    const prevEntry = existing?.entry;
    const nextEntry = mergeToolEntry(prevEntry || {}, { ...ev, id: key });
    if (existing) {
      patchToolRow(existing.node, prevEntry, nextEntry, {
        isOpen: openIds.has(key),
        onToggle: handleRowToggle,
        computeDiff,
        renderImage,
      });
      existing.entry = nextEntry;
    } else {
      const node = buildToolRow(nextEntry, {
        isOpen: openIds.has(key),
        onToggle: handleRowToggle,
        computeDiff,
        renderImage,
      });
      items.set(key, { entry: nextEntry, node });
      list.append(node);
    }
  }

  /** Returns "row" for a tool row, "note" for a warning, or null when nothing shows in the list. */
  function ingestEvent(raw, fallbackPrefix) {
    const ev = normalizeToolEvent(raw);
    if (isThinkingEvent(ev.eventKind)) {
      if (typeof ev.text === "string" && ev.text) {
        thinkingText += ev.text;
        renderThinking();
      }
      return null;
    }
    if (isWarningEvent(ev.eventKind)) {
      appendNote(warningMessage(raw));
      return "note";
    }
    if (isIgnoredTimelineEvent(ev.eventKind)) return null;

    const key = ev.id || `${fallbackPrefix}-${items.size + 1}`;
    upsertRow(key, ev);
    return "row";
  }

  /** Reports whether tool rows and/or warnings were added, so the caller decides whether to open Activity. */
  function addEvents(events, start = 0) {
    let rows = false;
    let notes = false;
    for (let i = start; i < events.length; i += 1) {
      const kind = ingestEvent(events[i], "ev");
      if (kind === "row") rows = true;
      else if (kind === "note") notes = true;
    }
    if (rows || notes) updateActivitySummary();
    return { rows, notes };
  }

  return {
    node: wrapper,
    open(isOpen = true) { setActivityOpen(isOpen); },
    autoOpen() { if (!userToggledActivity) setActivityOpen(true); },
    autoCollapse() {
      if (userToggledActivity || openIds.size > 0) return;
      // Keep Activity open when any tool failed so failures are never hidden silently.
      if (hasFailedEntry) {
        setActivityOpen(true);
        return;
      }
      setActivityOpen(false);
    },
    openThinking() { thinkingDetails.open = true; },
    setThinking(text) {
      const next = typeof text === "string" ? text : "";
      if (next === thinkingText) return;
      thinkingText = next;
      renderThinking();
    },
    setThinkingState(state) {
      const next = state === "streaming" ? "streaming" : "idle";
      if (next === thinkingState) return;
      thinkingState = next;
      thinkingSummary.textContent = THINKING_SUMMARY_LABEL[thinkingState];
    },
    addEvent: (ev) => addEvents([ev]),
    addEvents,
    finalizeTurn(turnStatus) {
      let changed = false;
      if (pendingLazyEntries) {
        for (const [key, entry] of pendingLazyEntries) {
          const next = finalizeToolEntryForTurnStatus(entry, turnStatus);
          if (next !== entry) {
            pendingLazyEntries.set(key, next);
            changed = true;
          }
        }
      } else {
        for (const [key, item] of items) {
          const next = finalizeToolEntryForTurnStatus(item.entry, turnStatus);
          if (next !== item.entry) {
            patchToolRow(item.node, item.entry, next, {
              isOpen: openIds.has(key),
              onToggle: handleRowToggle,
              computeDiff,
              renderImage,
            });
            item.entry = next;
            changed = true;
          }
        }
      }
      if (changed) updateActivitySummary();
    },
    syncAgents(agents) {
      if (!Array.isArray(agents) || !agents.length) return false;
      const byConv = new Map();
      for (const agent of agents) {
        if (agent?.conversation_id) byConv.set(agent.conversation_id, agent);
      }
      if (!byConv.size) return false;
      let changed = false;
      if (pendingLazyEntries) {
        for (const [key, entry] of pendingLazyEntries) {
          const agent = entry.conversationKey ? byConv.get(entry.conversationKey) : null;
          if (!agent) continue;
          const next = overlayAgentEntry(entry, agent);
          if (next !== entry) {
            pendingLazyEntries.set(key, next);
            changed = true;
          }
        }
      } else {
        for (const [key, item] of items) {
          const agent = item.entry.conversationKey ? byConv.get(item.entry.conversationKey) : null;
          if (!agent) continue;
          const next = overlayAgentEntry(item.entry, agent);
          if (next !== item.entry) {
            patchToolRow(item.node, item.entry, next, {
              isOpen: openIds.has(key),
              onToggle: handleRowToggle,
              computeDiff,
              renderImage,
            });
            item.entry = next;
            changed = true;
          }
        }
      }
      if (changed) updateActivitySummary();
      return changed;
    },
    setHistorical(events, { lazy = false, turnStatus = null } = {}) {
      items.clear();
      openIds.clear();
      pendingLazyEntries = null;
      list.replaceChildren();
      noteCount = 0;
      thinkingText = "";
      thinkingState = "idle";
      thinkingDetails.open = false;
      userToggledActivity = false;
      setActivityOpen(false);

      const mergedEntries = new Map();
      // Rows (by first arrival) and warnings in arrival order, so a warning keeps its place among the rows.
      const sequence = [];
      for (const raw of events || []) {
        const ev = normalizeToolEvent(raw);
        if (isThinkingEvent(ev.eventKind)) {
          if (typeof ev.text === "string" && ev.text) thinkingText += ev.text;
          continue;
        }
        if (isWarningEvent(ev.eventKind)) {
          sequence.push({ message: warningMessage(raw) });
          continue;
        }
        if (isIgnoredTimelineEvent(ev.eventKind)) continue;
        const key = ev.id || `hist-${raw?.seq ?? mergedEntries.size + 1}`;
        if (!mergedEntries.has(key)) sequence.push({ key });
        mergedEntries.set(key, mergeToolEntry(mergedEntries.get(key) || {}, { ...ev, id: key }));
      }
      if (turnStatus) {
        for (const [key, entry] of mergedEntries) {
          const finalized = finalizeToolEntryForTurnStatus(entry, turnStatus);
          if (finalized !== entry) mergedEntries.set(key, finalized);
        }
      }

      renderThinking();
      const anyFailed = [...mergedEntries.values()].some(isEntryFailed);
      // Lazy rows are appended only when opened, which would move a warning ahead of them; with warnings, build in order.
      const hasNotes = sequence.some((step) => step.key === undefined);
      if (lazy && !anyFailed && !hasNotes) {
        pendingLazyEntries = mergedEntries;
      } else {
        for (const step of sequence) {
          if (step.key === undefined) {
            appendNote(step.message);
            continue;
          }
          const entry = mergedEntries.get(step.key);
          const node = buildToolRow(entry, {
            isOpen: false,
            onToggle: handleRowToggle,
            computeDiff,
            renderImage,
          });
          items.set(step.key, { entry, node });
          list.append(node);
        }
      }
      updateActivitySummary();
      if (anyFailed) setActivityOpen(true);
    },
    count: () => (pendingLazyEntries ? pendingLazyEntries.size : items.size),
    /** Warning lines in the list (not tool rows, so count() does not include them). */
    warningCount: () => noteCount,
    hasNotes: () => noteCount > 0,
    /** The merged tool entries (rows not built yet included), for a summary across several groups. */
    entries: () => allEntries(),
    hasFailed: () => hasFailedEntry,
    hasContent: () => (pendingLazyEntries ? pendingLazyEntries.size : items.size) > 0 || Boolean(thinkingText),
    hasOpenRows: () => openIds.size > 0,
    isUserToggled: () => userToggledActivity,
    isActivityOpen: () => Boolean(activityDetails.open),
  };
}
