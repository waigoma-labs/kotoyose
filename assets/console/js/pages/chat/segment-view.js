// Renders an assistant turn as its chronological segments: markdown text, collapsed Thinking rows and collapsed
// tool rows ("Ran 3 commands"), in arrival order (DOM only; the segment list comes from segments.js).
//
// Live: `sync(items, { live })` is called on every store update and only touches what changed (the markdown of the
// segment that received text, new tool events). The current thinking/tools segment may be open; once a later segment
// starts, it collapses. History: `setHistorical(items)` renders everything collapsed, tool rows built on first open.

import { el } from "../../core/dom.js";
import { renderMarkdown } from "../../components/markdown.js";
import { formatToolGroupSummary } from "./tool-event.js";
import { buildToolTimeline } from "./tool-timeline.js";
import { SEGMENT_TYPE } from "./segments.js";

const THINKING_LABEL = Object.freeze({ streaming: "Thinking…", idle: "Thinking" });

function createTextView(segment) {
  return { segment, node: el("div", { class: "chat-segment chat-segment--text" }), rendered: null };
}

function createThinkingView(segment, onToggle) {
  const summary = el("summary", { class: "chat-thinking-summary" }, THINKING_LABEL.idle);
  const body = el("div", { class: "chat-thinking-body" });
  const node = el("details", { class: "chat-thinking chat-segment chat-segment--thinking" }, summary, body);
  if (typeof onToggle === "function") node.addEventListener("toggle", () => onToggle(node.open));
  return { segment, node, summary, body, rendered: null, label: THINKING_LABEL.idle };
}

function createToolsView(segment, { computeDiff, onToggle }) {
  const timeline = buildToolTimeline({ computeDiff, onActivityToggle: onToggle, summarize: formatToolGroupSummary });
  timeline.node.className = `${timeline.node.className} chat-segment chat-segment--tools`;
  return { segment, node: timeline.node, timeline, eventCount: 0, settled: false };
}

const VIEW_FACTORIES = Object.freeze({
  [SEGMENT_TYPE.TEXT]: (segment) => createTextView(segment),
  [SEGMENT_TYPE.THINKING]: (segment, options) => createThinkingView(segment, options.onToggle),
  [SEGMENT_TYPE.TOOLS]: (segment, options) => createToolsView(segment, options),
});

function syncText(view) {
  if (view.segment.text === view.rendered) return;
  view.rendered = view.segment.text;
  view.node.replaceChildren(renderMarkdown(view.rendered));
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

/** @param {{ computeDiff?: Function|null, onToggle?: ((isOpen: boolean) => void)|null }} [options] `onToggle` runs when a Thinking or tool group is opened or closed. */
export function buildSegmentView({ computeDiff = null, onToggle = null } = {}) {
  const viewOptions = { computeDiff, onToggle };
  const node = el("div", { class: "chat-segments" });
  let views = [];
  let agents = null;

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
    let addedRow = false;
    while (view.eventCount < events.length) {
      if (view.timeline.addEvent(events[view.eventCount++])) addedRow = true;
    }
    if (agents) view.timeline.syncAgents(agents);
    if (!addedRow) return;
    if (live && isCurrent) view.timeline.autoOpen();
    // A late update (a failure) on a collapsed group must not stay hidden.
    else if (view.settled) view.timeline.autoCollapse();
  }

  return {
    node,
    /** Bring the view in line with the live segment list. */
    sync(items, { live = false } = {}) {
      for (let index = views.length; index < items.length; index += 1) {
        const view = VIEW_FACTORIES[items[index].type](items[index], viewOptions);
        views.push(view);
        node.append(view.node);
      }
      const lastIndex = views.length - 1;
      views.forEach((view, index) => {
        const isCurrent = live && index === lastIndex;
        if (!isCurrent) settle(view);
        if (view.timeline) ingestTools(view, live, isCurrent);
        else if (view.summary) syncThinking(view, isCurrent);
        else syncText(view);
      });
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
    },
    /** Render a finished turn from its segments (rows are built when a group is opened). */
    setHistorical(items, { turnStatus = null } = {}) {
      views = [];
      node.replaceChildren();
      for (const segment of items) {
        const view = VIEW_FACTORIES[segment.type](segment, viewOptions);
        views.push(view);
        node.append(view.node);
        if (view.timeline) {
          view.timeline.setHistorical(segment.events, { lazy: true, turnStatus });
          view.settled = true;
          view.eventCount = segment.events.length;
          if (agents) view.timeline.syncAgents(agents);
        } else if (view.summary) syncThinking(view, false);
        else syncText(view);
      }
    },
    syncAgents(nextAgents) {
      agents = Array.isArray(nextAgents) ? nextAgents : null;
      let changed = false;
      for (const view of toolsViews()) changed = view.timeline.syncAgents(agents) || changed;
      return changed;
    },
    isEmpty: () => views.length === 0,
    /** Tool rows across all groups. */
    activityCount: () => toolsViews().reduce((sum, view) => sum + view.timeline.count(), 0),
    /** Any tools or thinking segment (something an Activity toggle could open). */
    hasActivity: () => views.some((view) => view.timeline || view.summary),
    isAnyOpen: () => views.some((view) => {
      if (view.timeline) return view.timeline.isActivityOpen();
      return Boolean(view.summary) && Boolean(view.node.open);
    }),
    setAllOpen(isOpen) {
      for (const view of views) {
        if (view.timeline) view.timeline.open(isOpen);
        else if (view.summary) view.node.open = Boolean(isOpen);
      }
    },
  };
}
