// Pure rules of the conversation memo (no DOM): the kinds and their order, the sections of the list, the count shown
// for it, and which tool calls of a turn mean the memo may have changed.

import { t } from "../../core/i18n.js";
import { isEntryActive, normalizeToolEvent } from "./tool-event.js";

/** The kinds in the order their sections are shown. */
export const MEMO_KINDS = Object.freeze([
  Object.freeze({ id: "decision", label: t("Decision"), heading: t("Waiting for you") }),
  Object.freeze({ id: "todo", label: t("To do"), heading: t("To do") }),
  Object.freeze({ id: "note", label: t("Note"), heading: t("Good to know") }),
]);
export const DEFAULT_MEMO_KIND = "todo";
export const MEMO_TEXT_MAX = 500;

/** The API's answer as `{ items, open }`, whatever it holds. */
export function normalizeMemo(payload) {
  return { items: Array.isArray(payload?.items) ? payload.items : [], open: Number(payload?.open) || 0 };
}

/** `{ groups: [{ kind, heading, items }], done }`: open items by kind (empty kinds left out), done ones apart. */
export function memoSections(items) {
  const open = items.filter((item) => item.status !== "done");
  return {
    groups: MEMO_KINDS
      .map(({ id, heading }) => ({ kind: id, heading, items: open.filter((item) => item.kind === id) }))
      .filter((group) => group.items.length),
    done: items.filter((item) => item.status === "done"),
  };
}

/** The side pane's summary of the memo; no tone, since an open item is not an alert. */
export function memoSummary(open) {
  return open > 0 ? { parts: [{ text: t`${open} open`, tone: "" }], count: open } : null;
}

// The memo tools as each driver names them: bare, Claude's `mcp__kotoyose__x`, ACP's `x (kotoyose MCP Server)`.
const MEMO_TOOL = /^(?:(?:mcp__kotoyose__)?(?:read|update)_memo|(?:read|update)_memo \(kotoyose MCP Server\))$/;
// Codex reports every MCP call under this one name, without the server or the tool.
const UNNAMED_MCP_CALL = "mcpToolCall";

export function mayBeMemoCall(toolName) {
  return toolName === UNNAMED_MCP_CALL || MEMO_TOOL.test(toolName ?? "");
}

/**
 * Reads a live turn's events from `from` on. `pending` holds the ids of memo calls that have not ended and is updated.
 * True when at least one of them ended.
 */
export function scanMemoCalls(events, from, pending) {
  let ended = false;
  for (let index = from; index < events.length; index += 1) {
    const event = normalizeToolEvent(events[index]);
    if (!event.id) continue;
    if (event.eventKind === "tool_call" && mayBeMemoCall(event.toolName)) pending.add(event.id);
    const over = event.eventKind === "tool_result" || (event.status !== null && !isEntryActive(event));
    if (over && pending.delete(event.id)) ended = true;
  }
  return ended;
}
