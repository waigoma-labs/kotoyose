// The Side chat panel of the side pane: questions and answers in order, and its own small message box. It draws the state
// side-sync.js gives it and reports what the owner did. The main conversation's views are not used here: they belong to
// the one conversation on the screen.

import { confirmDialog } from "../../components/confirm.js";
import { icon } from "../../components/icons.js";
import { errorLine, loadingState } from "../../components/states.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { loadSendKey } from "./chat-preferences.js";
import { sendKeyHint, shouldSubmitOnEnter, softKeyboardVisible } from "./enter-policy.js";
import { buildLiveIndicator } from "./live-indicator.js";
import { buildSegmentView } from "./segment-view.js";
import { textOnlySegments } from "./segments.js";
import { sideReasonText, sideSelection, sideTools } from "./side-model.js";
import { mountSideModelPicker } from "./side-picker.js";
import { buildTurnTail } from "./turn-tail.js";
import { buildUserMessage } from "./user-message.js";

const FINISHED = new Set(["completed", "failed", "stopped"]);
// From this far above the end, new text still pulls the list down with it.
const PINNED_PX = 40;
const FLASH_MS = 1400;

/** A button with only an icon; `label` is its name. */
function iconButton(name, label, onclick, { title = label, extra = "" } = {}) {
  return el("button", {
    type: "button", class: `chat-quiet-icon ${extra}`.trim(), "aria-label": label, title, onclick,
  }, icon(name));
}

/** An icon button that shows for a moment what it did, and says it through `status` for a screen reader. */
function actionButton(name, label, status, run) {
  let timer = null;
  const button = iconButton(name, label, async () => {
    const { ok, said } = await run();
    button.replaceChildren(icon(ok ? "check" : "close"));
    button.setAttribute("data-done", ok ? "ok" : "failed");
    status.textContent = said;
    clearTimeout(timer);
    timer = setTimeout(() => {
      button.replaceChildren(icon(name));
      button.removeAttribute("data-done");
      status.textContent = "";
    }, FLASH_MS);
    timer.unref?.();
  });
  return button;
}

/**
 * `onSend(text)`, `onStop()`, `onRetry(turnId)`, `onReconnect()`, `onReload()`, `onNew()`, `onDraft(text)`,
 * `onChoose(choice)` (the model of the next question), `onWeb(on)` (whether it may search the web) and `onAdd(text)` (an answer for the main message box).
 */
export function mountSideChatPanel({
  onSend, onStop, onRetry, onReconnect, onReload, onNew, onDraft, onChoose, onWeb, onAdd, confirm = confirmDialog,
}) {
  let state = { key: null, phase: "none", turns: [], running: false };
  let drawnDraft = null;
  let introSignature = null;
  // One view per turn, built once: an opened Thinking row and a focused button stay as they are.
  const views = new Map();

  const newButton = iconButton("plus", t("New side chat"), () => startNew(), {
    title: t("New side chat: delete this one and start again"),
    extra: "chat-sidechat-new",
  });
  const context = t("Follows the main conversation.");
  const head = el("div", { class: "chat-sidechat-head", hidden: true },
    el("span", { class: "chat-sidechat-context", title: context }, context), newButton);

  const intro = el("div", { class: "chat-sidechat-intro" });
  const list = el("div", { class: "chat-sidechat-turns" });
  // As the conversation's own message list: a log that does not read out every piece of text.
  const log = el("div", {
    class: "chat-sidechat-log", role: "log", "aria-live": "off", "aria-label": t("Side chat messages"), tabindex: "0",
  }, intro, list);

  const reasonLine = el("p", { class: "hint chat-sidechat-reason", role: "status", hidden: true });
  const sendError = el("div", { class: "chat-sidechat-error" });
  const note = el("p", { class: "hint chat-sidechat-note", hidden: true });
  const input = el("textarea", {
    class: "input chat-input", rows: 1, placeholder: t("Ask a side question…"), "aria-label": t("Side question"),
  });
  const sendButton = el("button", { type: "button", class: "btn btn-primary chat-sidechat-send" });
  const picker = mountSideModelPicker({ onPick: (choice) => onChoose(choice) });
  const webButton = iconButton("globe", t("Web search"), () => onWeb(!state.web), { extra: "chat-sidechat-web" });
  // Shown while the picked model is not the one that answered so far.
  const switchNote = el("p", { class: "hint chat-sidechat-switch", role: "status", hidden: true });
  // Not a <form>: Enter is handled here, and the composer stays the page's one form.
  const box = el("div", { class: "chat-sidechat-box", hidden: true, "data-unsaved": "own" }, input,
    el("div", { class: "chat-sidechat-controls" }, picker.node, webButton, sendButton));
  const foot = el("div", { class: "chat-sidechat-foot" }, reasonLine, sendError, note, switchNote, box);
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
      title: t("Start a new side chat?"),
      message: t("This side chat's questions and answers are deleted. The main conversation is not changed."),
      confirmLabel: t("New side chat"),
    }))) return;
    // Another conversation was opened while the question was on screen.
    if (state.key !== asked) return;
    onNew();
    openingFocus(input)?.focus();
  }

  // One button, so the focus stays on it when Send turns into Stop.
  let face = null;
  function paintSend() {
    const running = Boolean(state.running);
    if (face !== running) {
      face = running;
      sendButton.replaceChildren(icon(running ? "stop" : "arrow-up"));
      sendButton.setAttribute("aria-label", running ? t("Stop") : t("Send question"));
      sendButton.setAttribute("title", running ? t("Stop") : t("Send question"));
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
    const status = el("span", { class: "sr-only", role: "status" });
    view.actions = el("div", { class: "chat-sidechat-actions", hidden: true },
      actionButton("copy", t("Copy"), status, async () => {
        const ok = await writeClipboard(view.turn.response);
        return { ok, said: ok ? t("Copied") : t("Copy failed") };
      }),
      actionButton("insert", t("Add to message"), status, () => {
        onAdd(view.turn.response);
        return { ok: true, said: t("Added to the message") };
      }),
      status);
    view.node = el("article", { class: "chat-sidechat-turn", "data-focus-key": turn.id },
      buildUserMessage({ text: turn.question }),
      el("div", { class: "chat-msg chat-msg--assistant" }, view.segments.node, view.tailNode, view.actions));
    return view;
  }

  function tailOf(view, turn) {
    const again = (name, label, run) => iconButton(name, label, () => {
      run();
      openingFocus(input)?.focus();
    }, { extra: "chat-sidechat-again" });
    const retry = () => (state.supported ? again("retry", t("Try again"), () => onRetry(turn.id)) : null);
    if (turn.status === "in_progress") return [view.indicator.node];
    if (turn.status === "unsent") return [errorLine(t("Couldn't confirm that this question was sent.")), retry()];
    if (turn.status === "lost") return [errorLine(t("Lost the connection to this answer.")), again("sync", t("Reconnect"), onReconnect)];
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
      button.disabled = button.getAttribute("aria-label") === t("Try again") && Boolean(state.running || state.resetting);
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
      return [el("p", { class: "hint" }, t("Side chat is available after your first message."))];
    }
    const nodes = [];
    if (state.loadError) {
      nodes.push(errorLine(t`Could not load the side chat: ${state.loadError}`),
        iconButton("retry", t("Retry"), () => onReload()));
    } else if (state.phase === "loading") {
      nodes.push(loadingState());
    } else if (state.supported && !state.turns.length) {
      nodes.push(el("p", { class: "hint" }, t("Ask about the current conversation without interrupting it.")),
        el("p", { class: "hint" }, t`${sideTools(state.model, state.choice).files ? t("It can read files but not change them") : t("It cannot read or change files")}, and nothing is added to the main conversation.`));
    }
    return nodes;
  }

  function render() {
    const pinned = log.scrollHeight - log.scrollTop - log.clientHeight < PINNED_PX;
    const count = list.children.length;
    head.hidden = !(state.turns.length || state.sideKey);
    newButton.disabled = Boolean(state.resetting);
    const signature = JSON.stringify([state.phase, state.loadError, state.supported, state.turns.length === 0, sideTools(state.model, state.choice)]);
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
    note.textContent = note.hidden ? "" : t("The first question re-reads this conversation, so it uses more in long conversations.");
    picker.update({
      model: state.supported ? state.model : null, choice: state.choice ?? null, disabled: Boolean(state.resetting),
    });
    webButton.hidden = !(state.supported && sideTools(state.model, state.choice).web);
    webButton.setAttribute("aria-pressed", String(Boolean(state.web)));
    webButton.setAttribute("title", state.web ? t("Web search is on") : t("Web search is off"));
    const current = state.model?.current;
    const next = sideSelection(state.model, state.choice);
    // Another connection cannot resume the session either, so it re-reads too.
    const switched = !current || !next ? null : next.model !== current.model ? "model"
      : next.connection && current.connection && next.connection !== current.connection ? "connection" : null;
    const switching = Boolean(state.supported && state.sideKey && switched);
    switchNote.hidden = !switching;
    switchNote.textContent = switching ? t`The next question re-reads the context with this ${switched}, so it uses more.` : "";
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
        picker.close();
      }
      state = next;
      if (next.draftVersion !== drawnDraft) {
        drawnDraft = next.draftVersion;
        input.value = next.draft ?? "";
        fit();
      }
      render();
    },
    summary: () => (state.running ? { parts: [{ text: t("Answering…"), tone: "" }] } : null),
    cleanup() {
      picker.close();
      for (const view of views.values()) view.indicator?.stop();
    },
  };
}
