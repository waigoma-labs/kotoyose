// File panel of the side pane: one file the owner opened from a `file:` link in a reply, read-only, with line numbers.
// The data comes from the place's file endpoint (see core/api.js); the state rules are in file-panel-model.js.

import { api } from "../../core/api.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import {
  EMPTY_TEXT, FILE_STATUS, applyFailed, applyLoaded, beginOpen, fileName, initialFileState, sizeLabel, splitLines, clipLine, targetLine,
  truncatedNote, viewKind,
} from "./file-panel-model.js";

/** Height of one text line in px; the number column, the text and the marked line all use it (chat-side-pane.css). */
export const FILE_LINE_HEIGHT = 18;

const BODY_NOTES = Object.freeze({
  loading: "Loading…",
  binary: "Binary file — not shown",
  blank: "This file is empty.",
});

/**
 * `load(place, path)` resolves with `{ path, size, truncated, binary, content }`; `copy(text)` resolves true when copied.
 * Both are injected only by tests.
 */
export function mountFilePanel({ load = (place, path) => api.placeFile(place, path), copy = writeClipboard } = {}) {
  const node = el("div", { class: "chat-file" });
  let state = initialFileState();
  let scroller = null;
  let pendingReveal = null;
  let copyTimer = null;

  function header() {
    const path = state.data?.path ?? state.path;
    const copyButton = el("button", {
      type: "button", class: "btn btn-sm chat-file-copy", title: "Copy path", "aria-label": "Copy path",
    }, "Copy");
    copyButton.addEventListener("click", async () => {
      const ok = await copy(path);
      copyButton.textContent = ok ? "Copied" : "Failed";
      globalThis.clearTimeout?.(copyTimer);
      copyTimer = globalThis.setTimeout?.(() => { copyButton.textContent = "Copy"; }, 1400);
    });
    const size = state.status === FILE_STATUS.LOADED ? sizeLabel(state.data) : "";
    return el("div", { class: "chat-file-head" },
      el("div", { class: "chat-file-names" },
        el("div", { class: "chat-file-name", title: path }, fileName(path)),
        el("div", { class: "chat-file-path mono", title: path }, path)),
      size ? el("span", { class: "chat-file-size mono" }, size) : null,
      copyButton);
  }

  /** The numbers and the text are two blocks of the same line height, so a marked line is one band across both. */
  function textView(lines) {
    const target = targetLine(state.line, lines.length);
    const band = target ? el("div", {
      class: "chat-file-mark", "aria-hidden": "true", style: `top:${(target - 1) * FILE_LINE_HEIGHT}px`,
    }) : null;
    const view = el("div", { class: "chat-file-scroll", tabindex: "0", role: "region", "aria-label": `Contents of ${fileName(state.path)}` },
      el("div", { class: "chat-file-lines mono", style: `--file-line-h:${FILE_LINE_HEIGHT}px` },
        band,
        el("pre", { class: "chat-file-nos", "aria-hidden": "true" }, lines.map((_, index) => index + 1).join("\n")),
        el("pre", { class: "chat-file-text" }, lines.map(clipLine).join("\n"))));
    scroller = view;
    pendingReveal = target ? () => { view.scrollTop = Math.max(0, (target - 1) * FILE_LINE_HEIGHT - (view.clientHeight || 0) / 2); } : null;
    tryReveal();
    return view;
  }

  /** Scrolls to the target line once the panel is laid out; a hidden panel has no height, so it waits for `shown()`. */
  function tryReveal() {
    if (!pendingReveal || !scroller || !scroller.clientHeight) return;
    const reveal = pendingReveal;
    pendingReveal = null;
    reveal();
  }

  function render() {
    scroller = null;
    pendingReveal = null;
    const kind = viewKind(state);
    if (kind === "empty") {
      node.replaceChildren(el("p", { class: "hint chat-file-empty" }, EMPTY_TEXT));
      return;
    }
    const parts = [header()];
    if (kind === "error") {
      parts.push(el("p", { class: "error chat-file-error", role: "alert" }, state.message));
    } else if (kind === "text") {
      const note = truncatedNote(state.data);
      if (note) parts.push(el("p", { class: "hint chat-file-note" }, note));
      parts.push(textView(splitLines(state.data.content)));
    } else {
      parts.push(el("p", { class: "hint chat-file-note", role: kind === "loading" ? "status" : null }, BODY_NOTES[kind]));
    }
    node.replaceChildren(...parts);
    // The text view gets its height only once it is in the page; a panel that is already showing gets no `shown()`.
    tryReveal();
    globalThis.requestAnimationFrame?.(tryReveal);
  }

  render();

  return {
    node,
    /** Shows `{ place, path, line }`, replacing the file that was open. A late answer for an earlier file is dropped. */
    async open(ref) {
      state = beginOpen(state, ref);
      render();
      if (state.status !== FILE_STATUS.LOADING) return;
      const { seq, place, path } = state;
      try {
        // Read `state` only after the wait: another open may have replaced it meanwhile.
        const data = await load(place, path);
        state = applyLoaded(state, seq, data);
      } catch (error) {
        state = applyFailed(state, seq, error?.message);
      }
      if (state.seq === seq) render();
    },
    /** The File tab became visible: applies a scroll-to-line that could not be done while hidden. */
    shown: () => { tryReveal(); globalThis.requestAnimationFrame?.(tryReveal); },
    /** No count or badge for this panel. */
    summary: () => null,
  };
}
