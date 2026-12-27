// Renders an assistant turn as its chronological segments: markdown text, collapsed Thinking rows and collapsed
// tool rows ("Ran 3 commands"), in arrival order (DOM only; the segment list comes from segments.js).
//
// Two or more Thinking / tool rows in a row (no text between them) fold into one step group ("Thought, ran 9
// commands"), closed until the user opens it, so a long run of work does not push the reply down the page.
//
// Live: `sync(items, { live })` is called on every store update and only touches what changed (the markdown of the
// segment that received text, new tool events). The current thinking/tools segment may be open; once a later segment
// starts, it collapses. History: `setHistorical(items)` renders everything collapsed, tool rows built on first open.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { renderMarkdown } from "../../components/markdown.js";
import { createReplyFiles } from "./reply-files.js";
import { formatStepGroupSummary, formatToolGroupSummary, isEntryFailed, warningCountLabel } from "./tool-event.js";
import { buildToolTimeline } from "./tool-timeline.js";
import { SEGMENT_TYPE } from "./segments.js";

const THINKING_LABEL = Object.freeze({ streaming: t("Thinking…"), idle: t("Thinking") });

function createTextView(segment, { onFileLink, filePlace }) {
  const files = onFileLink && filePlace ? createReplyFiles({ place: filePlace, onFileLink }) : null;
  return { segment, node: el("div", { class: "chat-segment chat-segment--text" }), rendered: null, onFileLink, files };
}

function createThinkingView(segment, onToggle) {
  const summary = el("summary", { class: "chat-thinking-summary" }, THINKING_LABEL.idle);
  const body = el("div", { class: "chat-thinking-body" });
  const node = el("details", { class: "chat-thinking chat-segment chat-segment--thinking" }, summary, body);
  if (typeof onToggle === "function") node.addEventListener("toggle", () => onToggle(node.open));
  return { segment, node, summary, body, rendered: null, label: THINKING_LABEL.idle };
}

function createToolsView(segment, { computeDiff, onToggle, onFileLink, filePlace }) {
  const files = onFileLink && filePlace ? createReplyFiles({ place: filePlace, onFileLink }) : null;
  const timeline = buildToolTimeline({ computeDiff, renderImage: files?.standaloneImage ?? null, onActivityToggle: onToggle, summarize: formatToolGroupSummary });
  timeline.node.className = `${timeline.node.className} chat-segment chat-segment--tools`;
  return { segment, node: timeline.node, timeline, eventCount: 0, settled: false };
}

/** An empty place in the flow where the page puts the approval or question card for `segment.requestId`. */
function createApprovalSlotView(segment) {
  return { segment, node: el("div", { class: "chat-segment chat-segment--approval" }), slot: true };
}

/**
 * A message the user handed to the running turn, at the place it arrived, in a bubble like their other messages. The text is set as text (never as markdown
 * or HTML), and the view is fixed, so a later sync leaves it alone.
 */
function createSteerView(segment) {
  const node = el("div", { class: "chat-segment chat-segment--steer" },
    el("div", { class: "chat-steer-label small muted" }, t("You (mid-turn)")),
    el("div", { class: "chat-steer-bubble chat-msg-text" }, segment.text));
  return { segment, node, fixed: true };
}

const VIEW_FACTORIES = Object.freeze({
  [SEGMENT_TYPE.APPROVAL]: (segment) => createApprovalSlotView(segment),
  [SEGMENT_TYPE.STEER]: (segment) => createSteerView(segment),
  [SEGMENT_TYPE.TEXT]: (segment, options) => createTextView(segment, options),
  [SEGMENT_TYPE.THINKING]: (segment, options) => createThinkingView(segment, options.onToggle),
  [SEGMENT_TYPE.TOOLS]: (segment, options) => createToolsView(segment, options),
});

function syncText(view) {
  if (view.segment.text === view.rendered) return;
  view.rendered = view.segment.text;
  view.files?.begin();
  view.node.replaceChildren(renderMarkdown(view.rendered, {
    onFileLink: view.onFileLink, fileImage: view.files?.image, fileCard: view.files?.card,
  }));
}

function setThinkingLabel(view, label) {
  if (view.label === label) return;
  view.label = label;
  view.summary.textContent = label;
}

function syncThinking(view, streaming) {
  if (view.segment.text !== view.rendered) {
    view.rendered = view.segment.text;
    view.body.textContent = view.rendered;
  }
  setThinkingLabel(view, streaming ? THINKING_LABEL.streaming : THINKING_LABEL.idle);
}

const isStepView = (view) => Boolean(view.timeline || view.summary);

function createStepGroup(onToggle) {
  const summary = el("summary", { class: "chat-steps-summary" }, t("Activity"));
  const body = el("div", { class: "chat-steps-body" });
  const node = el("details", { class: "chat-steps chat-segment chat-segment--steps" }, summary, body);
  if (typeof onToggle === "function") node.addEventListener("toggle", () => onToggle(node.open));
  return { node, summary, body, members: [], label: null, warnings: 0 };
}

function refreshStepGroup(group) {
  const thinking = group.members.filter((view) => view.summary).length;
  const entries = group.members.flatMap((view) => (view.timeline ? view.timeline.entries() : []));
  const label = formatStepGroupSummary({ thinking, entries });
  const warnings = group.members.reduce((count, view) => count + (view.timeline ? view.timeline.warningCount() : 0), 0);
  if (label !== group.label || warnings !== group.warnings) {
    group.label = label;
    group.warnings = warnings;
    if (warnings) group.summary.replaceChildren(label, el("span", { class: "chat-warning-count" }, warningCountLabel(warnings)));
    else group.summary.textContent = label;
  }
  group.node.classList.toggle("is-error", entries.some(isEntryFailed));
}

/**
 * @param {{ computeDiff?: Function|null, onToggle?: ((isOpen: boolean) => void)|null, onFileLink?: Function|null, filePlace?: (() => string|null)|null }} [options]
 * `onToggle` runs when a Thinking or tool group is opened or closed; `onFileLink(ref, event)` when a `file:` link in the text is clicked.
 * `filePlace` names the place the reply's files are read from; with it, images and file cards show in the text.
 */
export function buildSegmentView({ computeDiff = null, onToggle = null, onFileLink = null, filePlace = null } = {}) {
  const viewOptions = { computeDiff, onToggle, onFileLink, filePlace };
  const node = el("div", { class: "chat-segments" });
  let views = [];
  let groups = [];
  let agents = null;

  /** Add a segment's view at the end, folding it into a step group with the Thinking / tool rows just before it. */
  function addView(segment) {
    const view = VIEW_FACTORIES[segment.type](segment, viewOptions);
    const previous = views[views.length - 1];
    views.push(view);
    if (!isStepView(view) || !previous || !isStepView(previous)) {
      node.append(view.node);
      return view;
    }
    let group = previous.group;
    if (!group) {
      group = createStepGroup(onToggle);
      groups.push(group);
      previous.node.replaceWith(group.node);
      group.body.append(previous.node);
      group.members.push(previous);
      previous.group = group;
    }
    group.body.append(view.node);
    group.members.push(view);
    group.dirty = true;
    view.group = group;
    return view;
  }

  function refreshGroups(force = false) {
    for (const group of groups) {
      if (!force && !group.dirty) continue;
      refreshStepGroup(group);
      group.dirty = false;
    }
  }

  function toolsViews() {
    return views.filter((view) => view.timeline);
  }

  /** The segment after this one has started (or the turn ended): thinking stops streaming, tool rows collapse. */
  function settle(view) {
    if (view.timeline) {
      if (!view.settled) {
        view.settled = true;
        view.timeline.autoCollapse();
      }
    } else if (view.summary) {
      setThinkingLabel(view, THINKING_LABEL.idle);
    }
  }

  function ingestTools(view, live, isCurrent) {
    const events = view.segment.events;
    // A late tool result can append to a settled segment. Leave every other timeline alone.
    if (events.length === view.eventCount) return;
    const { rows, notes } = view.timeline.addEvents(events, view.eventCount);
    view.eventCount = events.length;
    if (agents) view.timeline.syncAgents(agents);
    if (!rows && !notes) return;
    if (view.group) view.group.dirty = true;
    // A warning alone does not open or collapse Activity; only tool rows do.
    if (!rows) return;
    if (live && isCurrent) view.timeline.autoOpen();
    // A late update (a failure) on a collapsed group must not stay hidden.
    else if (view.settled) view.timeline.autoCollapse();
  }

  return {
    node,
    /** Bring the view in line with the live segment list. */
    sync(items, { live = false } = {}) {
      for (let index = views.length; index < items.length; index += 1) addView(items[index]);
      const lastIndex = views.length - 1;
      views.forEach((view, index) => {
        const isCurrent = live && index === lastIndex;
        if (!isCurrent) settle(view);
        if (view.timeline) ingestTools(view, live, isCurrent);
        else if (view.summary) syncThinking(view, isCurrent);
        else if (!view.slot && !view.fixed) syncText(view);
      });
      refreshGroups();
    },
    /** The turn ended: close every group with the turn status (running tools become stopped on a stop or failure). */
    finalize(turnStatus) {
      for (const view of views) {
        if (view.timeline) {
          view.timeline.finalizeTurn(turnStatus);
          if (agents) view.timeline.syncAgents(agents);
        }
        view.settled = false;
        settle(view);
      }
      refreshGroups(true);
    },
    /** Render a finished turn from its segments (rows are built when a group is opened). */
    setHistorical(items, { turnStatus = null } = {}) {
      views = [];
      groups = [];
      node.replaceChildren();
      for (const segment of items) {
        const view = addView(segment);
        if (view.timeline) {
          view.timeline.setHistorical(segment.events, { lazy: true, turnStatus });
          view.settled = true;
          view.eventCount = segment.events.length;
          if (agents) view.timeline.syncAgents(agents);
        } else if (view.summary) syncThinking(view, false);
        else if (!view.slot && !view.fixed) syncText(view);
      }
      refreshGroups();
    },
    syncAgents(nextAgents) {
      agents = Array.isArray(nextAgents) ? nextAgents : null;
      let changed = false;
      for (const view of toolsViews()) changed = view.timeline.syncAgents(agents) || changed;
      if (changed) refreshGroups(true);
      return changed;
    },
    isEmpty: () => views.length === 0,
    /** Where the card for this approval request belongs in the flow (null when the request has no place yet). */
    approvalSlot: (requestId) => views.find((view) => view.slot && view.segment.requestId === requestId)?.node ?? null,
    /** Tool rows across all groups. */
    activityCount: () => toolsViews().reduce((sum, view) => sum + view.timeline.count(), 0),
    /** Any tools or thinking segment (something an Activity toggle could open). */
    hasActivity: () => views.some((view) => view.timeline || view.summary),
    /** A warning line sits in one of the tools segments (so Activity has something to show with no tool rows). */
    hasWarnings: () => views.some((view) => Boolean(view.timeline?.hasNotes())),
    isAnyOpen: () => groups.some((group) => group.node.open) || views.some((view) => {
      if (view.timeline) return view.timeline.isActivityOpen();
      return Boolean(view.summary) && Boolean(view.node.open);
    }),
    setAllOpen(isOpen) {
      for (const group of groups) group.node.open = Boolean(isOpen);
      for (const view of views) {
        if (view.timeline) view.timeline.open(isOpen);
        else if (view.summary) view.node.open = Boolean(isOpen);
      }
    },
  };
}
