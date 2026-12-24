// The Side chat panel of the side pane: questions and answers in order, and its own small message box. It draws the state
// side-sync.js gives it and reports what the owner did. The main conversation's views are not used here: they belong to
// the one conversation on the screen.

import { confirmDialog } from "../../components/confirm.js";
import { icon } from "../../components/icons.js";
import { errorLine, loadingState } from "../../components/states.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { loadSendKey } from "./chat-preferences.js";
import { sendKeyHint, shouldSubmitOnEnter, softKeyboardVisible } from "./enter-policy.js";
import { buildLiveIndicator } from "./live-indicator.js";
import { buildSegmentView } from "./segment-view.js";
import { textOnlySegments } from "./segments.js";
import { sideReasonText } from "./side-model.js";
import { buildTurnTail } from "./turn-tail.js";
import { buildUserMessage } from "./user-message.js";

const FINISHED = new Set(["completed", "failed", "stopped"]);
// From this far above the end, new text still pulls the list down with it.
const PINNED_PX = 40;
const FLASH_MS = 1400;

/** A button that says for a moment what it did. */
function actionButton(label, run) {
  const button = el("button", { type: "button", class: "btn btn-sm chat-sidechat-action" }, label);
  let timer = null;
  button.addEventListener("click", async () => {
    button.textContent = await run();
    clearTimeout(timer);
    timer = setTimeout(() => { button.textContent = label; }, FLASH_MS);
    timer.unref?.();
  });
  return button;
}

/**
 * `onSend(text)`, `onStop()`, `onRetry(turnId)`, `onReconnect()`, `onReload()`, `onNew()`, `onDraft(text)` and
 * `onAdd(text)` (an answer for the main message box).
 */
export function mountSideChatPanel({
  onSend, onStop, onRetry, onReconnect, onReload, onNew, onDraft, onAdd, confirm = confirmDialog,
}) {
  let state = { key: null, phase: "none", turns: [], running: false };
  let drawnDraft = null;
  let introSignature = null;
  // One view per turn, built once: an opened Thinking row and a focused button stay as they are.
  const views = new Map();

  const newButton = el("button", {
    type: "button", class: "btn btn-sm chat-sidechat-new",
    title: "Delete this side chat and start a new one from the conversation as it is now",
    onclick: () => startNew(),
  }, "New side chat");
  const head = el("div", { class: "chat-sidechat-head", hidden: true },
    el("span", { class: "chat-sidechat-context" }, "Knows the conversation up to your first question."), newButton);

  const intro = el("div", { class: "chat-sidechat-intro" });
  const list = el("div", { class: "chat-sidechat-turns" });
  // As the conversation's own message list: a log that does not read out every piece of text.
  const log = el("div", {
    class: "chat-sidechat-log", role: "log", "aria-live": "off", "aria-label": "Side chat messages", tabindex: "0",
  }, intro, list);

  const reasonLine = el("p", { class: "hint chat-sidechat-reason", role: "status", hidden: true });
  const sendError = el("div", { class: "chat-sidechat-error" });
  const note = el("p", { class: "hint chat-sidechat-note", hidden: true });
  const input = el("textarea", {
    class: "input chat-input", rows: 1, placeholder: "Ask a side question…", "aria-label": "Side question",
  });
  const sendButton = el("button", { type: "button", class: "btn btn-primary chat-sidechat-send" });
  // Not a <form>: Enter is handled here, and the composer stays the page's one form.
  const box = el("div", { class: "chat-sidechat-box", hidden: true, "data-unsaved": "own" }, input, sendButton);
  const foot = el("div", { class: "chat-sidechat-foot" }, reasonLine, sendError, note, box);
  const node = el("div", { class: "chat-sidechat" }, head, log, foot);

  function fit() {
    const { style } = input;
    style.height = "";
    if (!input.value || !input.scrollHeight) return;
    style.height = "auto";
    style.height = `${Math.min(input.scrollHeight, 160)}px`;
  }

  function submit() {
    if (state.running || state.resetting || !input.value.trim()) return;
    onSend(input.value);
  }

  input.addEventListener("input", () => {
    onDraft(input.value);
    fit();
    paintSend();
  });
  input.addEventListener("keydown", (event) => {
    // Escape that only cancels an IME conversion must not close the drawer around the panel.
    if (event.key === "Escape" && (event.isComposing || event.keyCode === 229)) event.preventDefault();
    if (!shouldSubmitOnEnter(event, { sendKey: loadSendKey(), softKeyboard: softKeyboardVisible(globalThis) })) return;
    event.preventDefault();
    submit();
  });
  sendButton.addEventListener("click", () => {
    if (state.running) onStop();
    else submit();
  });

  async function startNew() {
    const asked = state.key;
    if (state.turns.some((turn) => turn.response) && !(await confirm({
      title: "Start a new side chat?",
      message: "This side chat's questions and answers are deleted. The main conversation is not changed.",
      confirmLabel: "New side chat",
    }))) return;
    // Another conversation was opened while the question was on screen.
    if (state.key !== asked) return;
    onNew();
    input.focus();
  }

  // One button, so the focus stays on it when Send turns into Stop.
  let face = null;
  function paintSend() {
    const running = Boolean(state.running);
    if (face !== running) {
      face = running;
      sendButton.replaceChildren(icon(running ? "stop" : "arrow-up"));
      sendButton.setAttribute("aria-label", running ? "Stop" : "Send question");
      sendButton.setAttribute("title", running ? "Stop" : "Send question");
      sendButton.className = `btn ${running ? "btn-danger" : "btn-primary"} chat-sidechat-send`;
    }
    sendButton.disabled = running ? Boolean(state.stopping) : Boolean(state.resetting) || !input.value.trim();
  }

  // ── turns ──
  function buildView(turn) {
    const view = {
      turn, record: turn.record, segments: buildSegmentView(), indicator: null, drawn: null, tail: null, finalized: false,
    };
    view.tailNode = el("div", { class: "chat-msg-tail" });
    view.actions = el("div", { class: "chat-sidechat-actions", hidden: true },
      actionButton("Copy", async () => ((await writeClipboard(view.turn.response)) ? "Copied" : "Copy failed")),
      actionButton("Add to message", () => {
        onAdd(view.turn.response);
        return "Added";
      }));
    view.node = el("article", { class: "chat-sidechat-turn", "data-focus-key": turn.id },
      buildUserMessage({ text: turn.question }),
      el("div", { class: "chat-msg chat-msg--assistant" }, view.segments.node, view.tailNode, view.actions));
    return view;
  }

  function tailOf(view, turn) {
    const again = (label, run) => el("button", {
      type: "button", class: "btn btn-sm chat-sidechat-again",
      onclick: () => {
        run();
        input.focus();
      },
    }, label);
    const retry = () => (state.supported ? again("Try again", () => onRetry(turn.id)) : null);
    if (turn.status === "in_progress") return [view.indicator.node];
    if (turn.status === "unsent") return [errorLine("Couldn't confirm that this question was sent."), retry()];
    if (turn.status === "lost") return [errorLine("Lost the connection to this answer."), again("Reconnect", onReconnect)];
    const nodes = buildTurnTail({ status: turn.status, hasText: Boolean(turn.response), errorMessage: turn.error });
    return turn.status === "failed" ? [...nodes, retry()] : nodes;
  }

  function paintTurn(view, turn) {
    view.turn = turn;
    const live = turn.status === "in_progress";
    if (view.record) {
      view.segments.sync(view.record.segments.items, { live });
      if (!live && !view.finalized && FINISHED.has(turn.status)) {
        view.finalized = true;
        view.segments.finalize(turn.status);
      }
    } else if (view.shownText !== turn.response) {
      view.shownText = turn.response;
      view.segments.setHistorical(textOnlySegments(turn.response));
    }
    if (live) {
      view.indicator ??= buildLiveIndicator();
      view.indicator.sync(view.record);
    } else {
      view.indicator?.stop();
      view.indicator = null;
    }
    const drawn = JSON.stringify([turn.status, turn.error, Boolean(turn.response), Boolean(state.supported)]);
    if (view.drawn !== drawn) {
      view.drawn = drawn;
      view.tailNode.replaceChildren(...tailOf(view, turn).filter(Boolean));
    }
    for (const button of view.tailNode.querySelectorAll("button")) {
      button.disabled = button.textContent === "Try again" && Boolean(state.running || state.resetting);
    }
    view.actions.hidden = live || !turn.response;
  }

  function paintTurns() {
    const wanted = state.turns.map((turn) => {
      let view = views.get(turn.id);
      // A turn now streamed (again), or now known only from the Host, is drawn from the start.
      if (!view || view.record !== turn.record) {
        view?.indicator?.stop();
        view = buildView(turn);
        views.set(turn.id, view);
      }
      paintTurn(view, turn);
      return view;
    });
    for (const [id, view] of views) {
      if (wanted.includes(view)) continue;
      view.indicator?.stop();
      views.delete(id);
    }
    const nodes = wanted.map((view) => view.node);
    if (nodes.length !== list.children.length || nodes.some((child, index) => list.children[index] !== child)) {
      list.replaceChildren(...nodes);
    }
  }

  function introNodes() {
    if (state.phase === "none" || state.phase === "unsaved") {
      return [el("p", { class: "hint" }, "Side chat is available after your first message.")];
    }
    const nodes = [];
    if (state.loadError) {
      nodes.push(errorLine(`Could not load the side chat: ${state.loadError}`),
        el("button", { type: "button", class: "btn btn-sm", onclick: () => onReload() }, "Retry"));
    } else if (state.phase === "loading") {
      nodes.push(loadingState());
    } else if (state.supported && !state.turns.length) {
      nodes.push(el("p", { class: "hint" }, "Ask about the current conversation without interrupting it."),
        el("p", { class: "hint" }, "No tools, no file changes, and nothing is added to the main conversation."));
    }
    return nodes;
  }

  function render() {
    const pinned = log.scrollHeight - log.scrollTop - log.clientHeight < PINNED_PX;
    const count = list.children.length;
    head.hidden = !(state.turns.length || state.sideKey);
    newButton.disabled = Boolean(state.resetting);
    const signature = JSON.stringify([state.phase, state.loadError, state.supported, state.turns.length === 0]);
    if (signature !== introSignature) {
      introSignature = signature;
      intro.replaceChildren(...introNodes());
    }
    paintTurns();
    const ready = state.phase === "ready";
    reasonLine.hidden = !(ready && !state.supported && state.reason);
    reasonLine.textContent = reasonLine.hidden ? "" : sideReasonText(state.reason);
    // In place of the message box under the answers; with none, at the top where the reader starts.
    if (!state.turns.length && reasonLine.parentNode !== log) log.append(reasonLine);
    else if (state.turns.length && reasonLine.parentNode !== foot) foot.prepend(reasonLine);
    const message = state.sendError ?? "";
    if (sendError.textContent !== message) sendError.replaceChildren(...(message ? [errorLine(message)] : []));
    note.hidden = !(ready && state.supported && !state.turns.length && !state.sideKey);
    note.textContent = note.hidden ? "" : "The first question re-reads this conversation, so it uses more in long conversations.";
    // A running answer can always be stopped.
    box.hidden = !(ready && (state.supported || state.running));
    input.setAttribute("title", sendKeyHint(loadSendKey()));
    paintSend();
    if (pinned || list.children.length > count) log.scrollTop = log.scrollHeight;
  }

  render();

  return {
    node,
    update(next) {
      if (next.key !== state.key) {
        for (const view of views.values()) view.indicator?.stop();
        views.clear();
        introSignature = null;
      }
      state = next;
      if (next.draftVersion !== drawnDraft) {
        drawnDraft = next.draftVersion;
        input.value = next.draft ?? "";
        fit();
      }
      render();
    },
    summary: () => (state.running ? { parts: [{ text: "Answering…", tone: "" }] } : null),
    cleanup() {
      for (const view of views.values()) view.indicator?.stop();
    },
  };
}
