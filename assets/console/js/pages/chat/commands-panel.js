// Commands panel of the side pane: the background commands of the open conversation (started with start_command), and
// stop. The list is read only while the panel is on screen (agents-sync.js); this module draws what it is given.

import { el, preservingFocus } from "../../core/dom.js";
import { loadingState } from "../../components/states.js";
import { commandRows } from "./agents-model.js";
import { createStopControl, taskRow } from "./task-row.js";

export function mountCommandsPanel({ onCancelCommand } = {}) {
  let currentKey = null;
  let list = null;
  // The conversation's `commands`: running ones and those that just ended together, so it never says how many run.
  let listed = 0;
  let shown = false;
  // True while the list is being kept up to date (the panel is on screen): only then is a running count known.
  let fresh = false;
  let lastRenderSignature = null;
  const stop = createStopControl({
    onStop: onCancelCommand,
    fallbackError: "Could not stop command",
    redraw: () => {
      lastRenderSignature = null;
      render();
    },
  });
  const body = el("div", { class: "chat-agents-body chat-commands-body" });

  function buildItem(row) {
    const errMsg = stop.error(row.commandId);
    if (!row.canStop) stop.forget(row.commandId);
    // A running command shows its (shortened) text; a finished one shows how it ended.
    // Without a label the name already is the start of the command, so a running row has no second line.
    const line = row.canStop ? (row.hasLabel ? row.command : null) : row.detail;
    return taskRow({
      state: row.state,
      name: el("span", {}, row.label),
      nameTitle: row.command || "",
      elapsed: row.elapsed,
      stop: row.canStop ? stop.button(row.commandId, row.label) : null,
      details: [
        line ? el("div", { class: "chat-agent-tool small muted mono" }, line) : null,
        errMsg ? el("p", { class: "error chat-agent-error" }, errMsg) : null,
      ],
    });
  }

  function render() {
    const rows = commandRows(list);
    const loading = !list && listed > 0;
    const signature = JSON.stringify({
      loading,
      rows: rows.map((r) => ({ ...r, stopping: stop.isStopping(r.commandId), cancelError: stop.error(r.commandId) })),
    });
    if (signature === lastRenderSignature) return;
    lastRenderSignature = signature;
    let content;
    if (rows.length) content = el("ul", { class: "chat-agents-list" }, rows.map(buildItem));
    else if (loading) content = loadingState();
    else content = el("p", { class: "hint chat-agents-empty" }, "No background commands");
    preservingFocus(body, () => body.replaceChildren(content));
  }

  function reset(nextKey = null) {
    currentKey = nextKey;
    list = null;
    listed = 0;
    fresh = false;
    lastRenderSignature = null;
    stop.clear();
    render();
  }

  render();

  return {
    node: body,
    /** The conversation's agents payload: another conversation drops what was shown. */
    setConversation(key, payload) {
      if (key !== currentKey) reset(key);
      listed = Number(payload?.commands) || 0;
      render();
    },
    /** The conversation's command list (`null`: it has none). Another conversation's list is ignored. */
    update(key, payload) {
      if (key !== currentKey) return;
      list = payload || null;
      if (!list) listed = 0;
      fresh = shown && Boolean(list);
      render();
    },
    /** Whether the panel is on screen. Off screen the list is no longer read, so its count goes. */
    setShown(next) {
      shown = next;
      if (!next) fresh = false;
    },
    reset,
    summary() {
      const running = fresh ? commandRows(list).filter((row) => row.canStop).length : 0;
      return running ? { parts: [{ text: `${running} running`, tone: "" }] } : null;
    },
  };
}
