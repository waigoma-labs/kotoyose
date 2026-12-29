// File panel of the side pane: one file the owner opened from a `file:` link in a reply, read-only, with line numbers,
// light syntax colours and wrapped long lines. A Markdown file can switch between the rendered view and its text.
// A file that was read can also be downloaded, from the Host or from a Child. A Child too old to send files is told apart
// by the server: pressing Download shows its reason under the header.
// The data comes from the place's file endpoint (see core/api.js); the state rules are in file-panel-model.js.

import { openImageLightbox } from "../../components/image-lightbox.js";
import { api } from "../../core/api.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { icon } from "../../components/icons.js";
import { renderMarkdown } from "../../components/markdown.js";
import { languageForPath, tokenize, tokensByLine } from "../../components/syntax-highlight.js";
import { saveFile } from "./file-download.js";
import {
  EMPTY_TEXT, FILE_MODE, FILE_STATUS, applyFailed, applyLoaded, beginDownload, beginOpen, canDownload, endDownload, fileName, hasPreview,
  initialFileState, initialMode, sizeLabel, splitLines, clipLine, targetLine, truncatedNote, viewKind,
} from "./file-panel-model.js";

/** Height of one unwrapped text line in px (chat-side-pane.css); a wrapped line is a multiple of it. */
export const FILE_LINE_HEIGHT = 18;

const MODE_OPTIONS = [{ value: FILE_MODE.PREVIEW, label: t("Preview"), icon: "eye" }, { value: FILE_MODE.CODE, label: t("Code"), icon: "code" }];
/** What the copy button shows: its resting icon, then how the copy went for a moment. */
const COPY_LOOK = Object.freeze({ idle: ["copy", t("Copy path")], done: ["check", t("Copied")], failed: ["close", t("Copy failed")] });

const BODY_NOTES = Object.freeze({
  loading: t("Loading…"),
  binary: t("Binary file — not shown"),
  blank: t("This file is empty."),
});

/**
 * All of these are injected only by tests: `load(place, path)` resolves with `{ path, size, truncated, binary, content }`,
 * `copy(text)` resolves true when copied, `checkDownload(place, path)` rejects with the server's reason, and
 * `save(place, path)` starts the browser's download.
 */
export function mountFilePanel({
  load = (place, path) => api.placeFile(place, path), copy = writeClipboard,
  checkDownload = (place, path) => api.checkPlaceFileDownload(place, path), save = saveFile,
} = {}) {
  const node = el("div", { class: "chat-file" });
  let state = initialFileState();
  let mode = FILE_MODE.CODE;
  let scroller = null;
  let pendingReveal = null;
  let copyTimer = null;
  let downloadButton = null;
  let downloadNote = null;

  /** Updates the button and its note in place: redrawing the panel would lose the scroll position. */
  function syncDownload() {
    if (downloadButton) downloadButton.disabled = state.downloading;
    if (!downloadNote) return;
    downloadNote.textContent = state.downloadError ?? "";
    downloadNote.hidden = !state.downloadError;
  }

  async function download() {
    if (state.downloading) return;
    state = beginDownload(state);
    syncDownload();
    const { seq, place } = state;
    const path = state.data.path ?? state.path;
    let failure = null;
    try {
      await checkDownload(place, path);
      save(place, path);
    } catch (error) {
      failure = error?.message ?? "";
    }
    state = endDownload(state, seq, failure);
    syncDownload();
  }

  function header() {
    const path = state.data?.path ?? state.path;
    const copyButton = el("button", { type: "button", class: "btn btn-icon chat-file-btn chat-file-copy", "aria-label": t("Copy path") });
    const showCopy = (look) => {
      const [name, title] = COPY_LOOK[look];
      copyButton.title = title;
      copyButton.setAttribute("data-copy", look);
      copyButton.replaceChildren(icon(name, { size: 16 }));
    };
    showCopy("idle");
    copyButton.addEventListener("click", async () => {
      showCopy((await copy(path)) ? "done" : "failed");
      globalThis.clearTimeout?.(copyTimer);
      copyTimer = globalThis.setTimeout?.(() => showCopy("idle"), 1400);
    });
    const size = state.status === FILE_STATUS.LOADED ? sizeLabel(state.data) : "";
    const toggle = viewKind(state) === "text" && hasPreview(state.path)
      ? el("div", { class: "chat-file-modes", role: "group", "aria-label": t("View") }, MODE_OPTIONS.map((option) => {
        const button = el("button", {
          type: "button", class: "btn btn-icon chat-file-btn", title: option.label, "aria-label": option.label,
          "aria-pressed": String(option.value === mode),
        }, icon(option.icon, { size: 16 }));
        button.addEventListener("click", () => {
          if (mode === option.value) return;
          mode = option.value;
          render();
        });
        return button;
      }))
      : null;
    if (canDownload(state)) {
      downloadButton = el("button", { type: "button", class: "btn btn-icon chat-file-btn chat-file-download", title: t("Download"), "aria-label": t("Download") },
        icon("download", { size: 16 }));
      downloadButton.addEventListener("click", download);
      downloadNote = el("p", { class: "error chat-file-error", role: "alert" });
    }
    return el("div", { class: "chat-file-head" },
      el("div", { class: "chat-file-names" },
        el("div", { class: "chat-file-name", title: path }, fileName(path)),
        el("div", { class: "chat-file-path mono", title: path }, path)),
      size ? el("span", { class: "chat-file-size mono" }, size) : null,
      toggle,
      downloadButton,
      copyButton);
  }

  function scrollArea(className, ...children) {
    return el("div", { class: className, tabindex: "0", role: "region", "aria-label": t`Contents of ${fileName(state.path)}` }, ...children);
  }

  /** One row per line (number + coloured text), so a long line wraps under its own number and a marked line is its row. */
  function textView(lines) {
    const target = targetLine(state.line, lines.length);
    const tokenLines = tokensByLine(tokenize(lines.join("\n"), languageForPath(state.path)));
    let marked = null;
    const rows = lines.map((_, index) => {
      const number = index + 1;
      const row = el("div", { class: number === target ? "chat-file-row is-marked" : "chat-file-row", "data-line": String(number) },
        el("span", { class: "chat-file-no", "aria-hidden": "true" }, String(number)),
        el("span", { class: "chat-file-code" }, (tokenLines[index] ?? []).map(({ type, text }) => (type ? el("span", { class: `tok-${type}` }, text) : text))));
      if (number === target) marked = row;
      return row;
    });
    const digits = String(lines.length).length;
    const view = scrollArea("chat-file-scroll",
      el("div", { class: "chat-file-lines mono", style: `--file-line-h:${FILE_LINE_HEIGHT}px;--file-no-w:${Math.max(digits, 3)}ch` }, rows));
    scroller = view;
    pendingReveal = marked ? () => {
      const top = Number(marked.offsetTop) || 0;
      const height = Number(marked.offsetHeight) || FILE_LINE_HEIGHT;
      view.scrollTop = Math.max(0, top - ((view.clientHeight || 0) - height) / 2);
    } : null;
    tryReveal();
    return view;
  }

  function previewView(content) {
    return scrollArea("chat-file-scroll chat-file-preview", renderMarkdown(content));
  }

  function imageView() {
    const image = el("img", { class: "chat-file-image", src: api.placeFileImageUrl(state.place, state.path), alt: fileName(state.path) });
    const open = el("button", {
      type: "button", class: "chat-file-image-open", "aria-label": t`Enlarge ${image.getAttribute("alt")}`,
      onclick: () => openImageLightbox(image.getAttribute("src"), image.getAttribute("alt")),
    }, image);
    const view = scrollArea("chat-file-scroll chat-file-preview", open);
    image.addEventListener("error", () => view.replaceChildren(el("p", { class: "hint chat-file-note" }, BODY_NOTES.binary)));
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
    downloadButton = null;
    downloadNote = null;
    const kind = viewKind(state);
    if (kind === "empty") {
      node.replaceChildren(el("p", { class: "hint chat-file-empty" }, EMPTY_TEXT));
      return;
    }
    const parts = [header()];
    if (downloadNote) parts.push(downloadNote);
    syncDownload();
    if (kind === "error") {
      parts.push(el("p", { class: "error chat-file-error", role: "alert" }, state.message));
    } else if (kind === "image") {
      parts.push(imageView());
    } else if (kind === "text") {
      const note = truncatedNote(state.data);
      if (note) parts.push(el("p", { class: "hint chat-file-note" }, note));
      parts.push(mode === FILE_MODE.PREVIEW ? previewView(state.data.content) : textView(splitLines(state.data.content).map(clipLine)));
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
      mode = initialMode(state.path, state.line);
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
