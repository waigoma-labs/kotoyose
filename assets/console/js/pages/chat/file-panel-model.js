// Pure state of the File panel of the side pane: which file is open, what its load came to, and what the view shows.
// No DOM here; file-panel.js draws it. A state is
// `{ status, seq, place, path, line, data, message, downloading, downloadError }` and every function returns a new one.
// Each open takes a new `seq`, and a late answer for an older `seq` is dropped.

import { bytesLabel } from "../../core/format.js";
import { languageForPath } from "../../components/syntax-highlight.js";
import { HOST, machineOf } from "./selection/folder-model.js";

export const FILE_STATUS = Object.freeze({ EMPTY: "empty", LOADING: "loading", LOADED: "loaded", ERROR: "error" });

export const EMPTY_TEXT = "Open a file link in a reply to see it here.";
export const NO_PLACE_TEXT = "This chat has no place selected, so the file cannot be read.";
/** A displayed line is cut at this many characters (display only; a minified file would freeze the layout). */
export const MAX_LINE_CHARS = 10000;
export const LINE_CUT_MARKER = "… (line truncated)";

export function initialFileState() {
  return {
    status: FILE_STATUS.EMPTY, seq: 0, place: null, path: null, line: null, data: null, message: null,
    downloading: false, downloadError: null,
  };
}

/** A file was asked for: it replaces whatever was shown, and older answers still on the way no longer count. */
export function beginOpen(state, { place = null, path, line = null }) {
  const next = {
    ...state, seq: state.seq + 1, place, path, line: line ?? null, data: null, message: null,
    downloading: false, downloadError: null,
  };
  return place ? { ...next, status: FILE_STATUS.LOADING } : { ...next, status: FILE_STATUS.ERROR, message: NO_PLACE_TEXT };
}

export function applyLoaded(state, seq, data) {
  if (seq !== state.seq || state.status !== FILE_STATUS.LOADING) return state;
  return { ...state, status: FILE_STATUS.LOADED, data: data ?? {}, message: null };
}

export function applyFailed(state, seq, message) {
  if (seq !== state.seq || state.status !== FILE_STATUS.LOADING) return state;
  return { ...state, status: FILE_STATUS.ERROR, data: null, message: String(message || "Could not read the file.") };
}

/** True only for a known place on the Host: a Child's files cannot be downloaded yet, so an unknown place is not offered. */
export function isHostPlace(places, name) {
  const place = (places ?? []).find((entry) => entry.name === name);
  return Boolean(place) && machineOf(place) === HOST;
}

/** Download is offered once the file has been read (a binary or cut file too), and only for a place on the Host. */
export function canDownload(state, onHost) {
  return onHost === true && state.status === FILE_STATUS.LOADED;
}

export function beginDownload(state) {
  return { ...state, downloading: true, downloadError: null };
}

/** The download was started (`error` null) or refused; an answer for a file closed since is dropped. */
export function endDownload(state, seq, error = null) {
  if (seq !== state.seq || !state.downloading) return state;
  const downloadError = error === null ? null : String(error || "Could not download the file.");
  return { ...state, downloading: false, downloadError };
}

/** The last segment of a path, either separator. */
export function fileName(path) {
  const parts = String(path ?? "").split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(path ?? "");
}

/** What the body shows: "empty" | "loading" | "error" | "binary" | "blank" (a file with no text) | "text". */
export function viewKind(state) {
  if (state.status === FILE_STATUS.LOADED) {
    if (state.data.binary) return "binary";
    return typeof state.data.content === "string" && state.data.content !== "" ? "text" : "blank";
  }
  return state.status;
}

/** The lines of `content`; a final newline does not add an empty last line. */
export function splitLines(content) {
  const text = String(content ?? "").replace(/\r\n?/g, "\n");
  if (text === "") return [];
  const lines = text.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

/** Display form of a line: cut at MAX_LINE_CHARS with a short marker. */
export function clipLine(line) {
  return line.length > MAX_LINE_CHARS ? `${line.slice(0, MAX_LINE_CHARS)}${LINE_CUT_MARKER}` : line;
}

/**
 * The Place a file link is read from: the turn that holds the link wins; else the open conversation's;
 * else the one selected for a new chat; null when none (the panel then shows NO_PLACE_TEXT).
 */
export function resolveFilePlace({ turnPlace = null, conversationPlace = null, selectedPlace = null } = {}) {
  return turnPlace ?? conversationPlace ?? selectedPlace ?? null;
}

/** The 1-based line to bring into view, or null when none was asked for or it is past the end. */
export function targetLine(line, lineCount) {
  return Number.isInteger(line) && line >= 1 && line <= lineCount ? line : null;
}

/** The one-line note under a cut file; null when the whole file is shown. */
export function truncatedNote(data) {
  if (!data?.truncated) return null;
  const shown = new TextEncoder().encode(String(data.content ?? "")).length;
  return `Showing the first ${bytesLabel(shown)} of ${bytesLabel(data.size)}`;
}

/** How a text file can be shown: "code" (numbered lines), or "preview" (rendered) for a Markdown file. */
export const FILE_MODE = Object.freeze({ CODE: "code", PREVIEW: "preview" });

export function hasPreview(path) {
  return languageForPath(path) === "markdown";
}

/** A Markdown file opens rendered; a link to one of its lines opens the numbered text so the line can be shown. */
export function initialMode(path, line) {
  return hasPreview(path) && !Number.isInteger(line) ? FILE_MODE.PREVIEW : FILE_MODE.CODE;
}

export function sizeLabel(data) {
  return Number.isFinite(data?.size) ? bytesLabel(data.size) : "";
}
