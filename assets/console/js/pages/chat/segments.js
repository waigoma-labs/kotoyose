// Pure builder that arranges one assistant turn into chronological segments (no DOM).
//
// A segment is `{ type: "text", text }`, `{ type: "thinking", text }`, `{ type: "tools", ids, events }`,
// `{ type: "approval", requestId }` (where a live approval or question card sits) or `{ type: "steer", text }` (a
// message the user handed to the running turn, `user_steer`), kept in arrival order. Consecutive items of one type coalesce; any other type closes the current segment. The live reducer
// feeds the builder frame by frame, and history replays persisted `TurnEvent` rows through `buildSegments`, so both
// produce the same list. `record.text` / `record.events` stay the flat views the metrics and Trajectory read.

import {
  appendTextDelta,
  createTextBlockState,
  isIgnoredTimelineEvent,
  isThinkingEvent,
  isWarningEvent,
  markTextBlockStart,
  normalizeToolEvent,
} from "./tool-event.js";

export const SEGMENT_TYPE = Object.freeze({
  TEXT: "text",
  THINKING: "thinking",
  TOOLS: "tools",
  APPROVAL: "approval",
  STEER: "steer",
});

/** A tools segment whose events are all warnings: it runs no tool, so it does not say what the turn is doing. */
export function isWarningOnlySegment(segment) {
  const events = Array.isArray(segment?.events) ? segment.events : [];
  return segment?.type === SEGMENT_TYPE.TOOLS
    && events.length > 0
    && events.every((raw) => isWarningEvent(normalizeToolEvent(raw).eventKind));
}

/** Empty builder: `items` is the ordered segment list, `owners` maps a tool id to the tools segment holding it. */
export function createSegmentBuilder() {
  return { items: [], owners: new Map(), approvals: new Set() };
}

function lastSegment(builder) {
  return builder.items[builder.items.length - 1] ?? null;
}

/** The last segment when it has `type`, otherwise a fresh one of that type (which closes the previous). */
function openSegment(builder, type, create) {
  const last = lastSegment(builder);
  if (last?.type === type) return last;
  const next = create();
  builder.items.push(next);
  return next;
}

/** Append assistant text. A new text block joins the current text segment with a paragraph break (same rules as the flat text). */
export function appendSegmentText(builder, delta, block = null) {
  if (typeof delta !== "string" || !delta) return;
  const segment = openSegment(builder, SEGMENT_TYPE.TEXT, () => ({
    type: SEGMENT_TYPE.TEXT,
    text: "",
    state: createTextBlockState(),
  }));
  segment.state = appendTextDelta(segment.state, delta, block);
  segment.text = segment.state.text;
}

/** An explicit text block boundary: only matters when the current segment is text (otherwise a new segment starts anyway). */
export function markSegmentTextBlock(builder) {
  const last = lastSegment(builder);
  if (last?.type === SEGMENT_TYPE.TEXT) last.state = markTextBlockStart(last.state);
}

/** A message handed to the running turn: its own segment, so it sits between the text and tools around it. */
export function appendSegmentSteer(builder, text) {
  if (typeof text !== "string" || !text) return;
  builder.items.push({ type: SEGMENT_TYPE.STEER, text });
}

export function appendSegmentThinking(builder, text) {
  if (typeof text !== "string" || !text) return;
  const segment = openSegment(builder, SEGMENT_TYPE.THINKING, () => ({ type: SEGMENT_TYPE.THINKING, text: "" }));
  segment.text += text;
}

/** Route a tool event to the segment owning its id; an unknown id joins (or opens) the current tools segment. */
function appendSegmentToolEvent(builder, raw, id) {
  const owner = id ? builder.owners.get(id) : null;
  if (owner) {
    owner.events.push(raw);
    return;
  }
  const segment = openSegment(builder, SEGMENT_TYPE.TOOLS, () => ({ type: SEGMENT_TYPE.TOOLS, ids: [], events: [] }));
  if (id) {
    segment.ids.push(id);
    builder.owners.set(id, segment);
  }
  segment.events.push(raw);
}

/**
 * Mark where a live permission request (approval or question) arrived, so its card stays at that point and later
 * output goes below it. Each request id is placed once.
 */
export function appendSegmentApproval(builder, requestId) {
  if (!requestId || builder.approvals?.has(requestId)) return;
  builder.approvals?.add(requestId);
  builder.items.push({ type: SEGMENT_TYPE.APPROVAL, requestId });
}

/**
 * Feed one non-text-chunk event (live kotoyose event or persisted row): thinking, text block boundary, text delta
 * (persisted only) or a tool event. Controls such as usage / permission_request / run_target are skipped.
 */
export function applySegmentEvent(builder, raw) {
  const ev = normalizeToolEvent(raw);
  if (ev.eventKind === "text_block_start") {
    markSegmentTextBlock(builder);
  } else if (ev.eventKind === "text_delta") {
    appendSegmentText(builder, ev.text, ev.block);
  } else if (ev.eventKind === "user_steer") {
    appendSegmentSteer(builder, ev.text);
  } else if (isThinkingEvent(ev.eventKind)) {
    appendSegmentThinking(builder, ev.text);
  } else if (!isIgnoredTimelineEvent(ev.eventKind)) {
    appendSegmentToolEvent(builder, raw, ev.id);
  }
}

/** Build the segment list for persisted turn events (rows in `seq` order). */
export function buildSegments(events) {
  const builder = createSegmentBuilder();
  for (const raw of Array.isArray(events) ? events : []) applySegmentEvent(builder, raw);
  return builder.items;
}

/** A turn that only has a final text (no events): one text segment, or none when the text is empty. */
export function textOnlySegments(text) {
  const builder = createSegmentBuilder();
  appendSegmentText(builder, text);
  return builder.items;
}

export function hasTextSegment(items) {
  return Array.isArray(items) && items.some((segment) => segment.type === SEGMENT_TYPE.TEXT && segment.text);
}
