// Imports: the "Collect sessions" section of the host card. It pages through /admin/imports/collect until nothing is left.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { field, selectInput } from "../../components/form.js";
import { COLLECT_RANGES, COLLECT_SOURCES, addPage, MAX_PAGES, collectBody, emptyTotals, leftShrank, errorLine, progressText, summaryText } from "./collect-model.js";
import { failure, rawDetails } from "./result-view.js";

const FOLDERS = t("~/.claude/projects, ~/.codex/sessions, ~/.cursor/chats, ~/.grok/sessions and the Cursor editor's state.vscdb");
const LIMIT_MESSAGE = t`Stopped after ${MAX_PAGES} pages. Run Collect again to continue.`;
const BUSY_MESSAGE = t("Another collection is already running.");

export function hostCollectSection() {
  const source = selectInput("all", COLLECT_SOURCES, { "aria-label": t("Import from") });
  const range = selectInput("all", COLLECT_RANGES.map(({ value, label }) => ({ value, label })), { "aria-label": t("Range") });
  const status = el("p", { class: "collect-status small", role: "status", "aria-live": "polite" });
  const detail = el("div", { class: "result-slot" });
  const button = el("button", { class: "btn btn-primary", type: "button" }, t("Collect"));
  let running = false;
  let stopRequested = false;

  const setRunning = (value) => {
    running = value;
    source.disabled = value;
    range.disabled = value;
    button.textContent = value ? t("Stop") : t("Collect");
    button.disabled = false;
    button.classList.toggle("btn-primary", !value);
  };

  /** Shows the totals, the error list and the last raw page once the loop is over. */
  const finish = (totals, last, { stopped = false, error = null, limited = false } = {}) => {
    const nodes = [];
    const summary = summaryText(totals);
    status.textContent = stopped ? t`Stopped. ${summary}` : summary;
    if (totals.errors.length > 0) {
      nodes.push(el("details", { class: "raw-details" },
        el("summary", { class: "small muted" }, t`Files that could not be read (${totals.errors.length})`),
        el("ul", { class: "collect-errors mono small" }, totals.errors.map((item) => el("li", {}, errorLine(item))))));
    }
    if (totals.scanErrors.length > 0) {
      nodes.push(el("details", { class: "raw-details" },
        el("summary", { class: "small muted" }, t`Folders that could not be scanned (${totals.scanErrors.length})`),
        el("ul", { class: "collect-errors mono small" }, totals.scanErrors.map((item) => el("li", {}, errorLine(item))))));
    }
    if (limited) nodes.push(el("p", { class: "hint" }, LIMIT_MESSAGE));
    if (error) nodes.push(failure(error.status === 409 ? BUSY_MESSAGE : error.message));
    if (last) nodes.push(rawDetails(last));
    if (!error || totals.filesProcessed > 0) nodes.push(el("a", { class: "small", href: "#/executions" }, t("Open Executions")));
    detail.replaceChildren(...nodes);
  };

  async function collect() {
    const body = collectBody(source.value, range.value);
    let totals = emptyTotals();
    let last = null;
    stopRequested = false;
    detail.replaceChildren();
    status.textContent = t("Collecting…");
    setRunning(true);
    // The page can be left while a run is in flight; then nothing may be written to the DOM.
    const gone = () => !root.isConnected;
    let pages = 0;
    let previousLeft = null;
    let limited = false;
    try {
      for (;;) {
        const page = await api.collectHostSessions(body);
        if (gone()) return;
        pages += 1;
        last = page;
        totals = addPage(totals, page);
        status.textContent = progressText(totals);
        // No progress on a page means nothing more can be read; stop rather than loop forever.
        // A page that read nothing, or left as many units as the one before (e.g. units that keep failing), ends the run.
        const shrank = leftShrank(previousLeft, totals.filesLeft);
        previousLeft = totals.filesLeft;
        if (stopRequested || !(totals.filesLeft > 0) || !(Number(page?.files_processed) > 0) || !shrank) break;
        if (pages >= MAX_PAGES) {
          limited = true;
          break;
        }
      }
      finish(totals, last, { stopped: stopRequested && totals.filesLeft > 0, limited: limited && !stopRequested });
    } catch (error) {
      if (gone()) return;
      if (totals.filesProcessed === 0 && totals.imported === 0) {
        status.textContent = "";
        detail.replaceChildren(failure(error.status === 409 ? BUSY_MESSAGE : error.message));
      } else {
        finish(totals, last, { error });
      }
    } finally {
      if (!gone()) setRunning(false);
    }
  }

  button.addEventListener("click", () => {
    if (running) {
      stopRequested = true;
      button.disabled = true;
      status.textContent = t`Stopping after this page… ${status.textContent}`;
      return;
    }
    return collect();
  });

  const root = el("section", { class: "import-section", "aria-label": t("Collect sessions") },
    el("h3", { class: "import-section-title" }, t("Collect sessions")),
    el("div", { class: "collect-controls" },
      field(t("Import from"), source),
      field(t("Range"), range),
      button),
    el("p", { class: "hint" },
      t`Imports every new turn from ${FOLDERS}. Files and editor chats already collected are skipped until they change.`),
    status,
    detail);
  return root;
}
