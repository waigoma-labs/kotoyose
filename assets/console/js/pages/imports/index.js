// Imports: bring past Claude Code / Codex / Cursor / Grok sessions into the session history, from this host or a connected child.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { card } from "../../components/card.js";
import { listRow } from "../../components/list.js";
import { pageHeader } from "../../components/page.js";
import { emptyState, errorState, loadingState } from "../../components/states.js";
import { MAX_PAGES, childHasMore, childLeft, childProgressText } from "./collect-model.js";
import { hostCollectSection } from "./host-collect.js";
import { hostPathImportSection } from "./host-path-import.js";
import { failure, resultSummary, turns } from "./result-view.js";

function hostImportCard() {
  return card({ title: t("This host"), body: el("div", { class: "import-sections" }, hostCollectSection(), hostPathImportSection()) });
}

/** The child's row and, under it, the result of its last collection. A child reads a bounded number of files per call, so Collect repeats until it reports nothing left. */
function childRows(child) {
  const live = el("p", { class: "row-detail small muted", role: "status", "aria-live": "polite", hidden: true });
  const result = el("div", { class: "row-detail" });
  let running = false;
  let stopRequested = false;
  const collect = el("button", { class: "btn btn-sm", type: "button", onclick: async () => {
    if (running) {
      stopRequested = true;
      collect.disabled = true;
      return;
    }
    running = true;
    stopRequested = false;
    collect.textContent = t("Stop");
    result.replaceChildren();
    live.textContent = t("Collecting…");
    live.hidden = false;
    let imported = 0;
    let batches = 0;
    let pages = 0;
    let previous = null;
    let last = null;
    try {
      for (;;) {
        const page = await api.collectChildSessions(child.name, {});
        if (!result.isConnected) return;
        pages += 1;
        last = page;
        imported += Number(page?.imported) || 0;
        batches += Number(page?.batches) || 0;
        const left = childLeft(page);
        const more = childHasMore(previous, page);
        previous = left;
        live.textContent = childProgressText({ imported, pages, left });
        if (stopRequested || !more || pages >= MAX_PAGES) break;
      }
      const remaining = childLeft(last);
      result.replaceChildren(resultSummary({ ...last, imported, batches }, (body) =>
        t`Imported ${turns(body.imported)}${body.batches ? t` in ${body.batches} ${body.batches === 1 ? "batch" : "batches"}` : ""}.${remaining > 0 ? t` ${remaining.toLocaleString("en-US")} left; run Collect again to continue.` : ""}`));
    } catch (error) {
      if (!result.isConnected) return;
      const summary = imported > 0 ? t`Imported ${turns(imported)} before the error. ` : "";
      result.replaceChildren(failure(`${summary}${error.message}`));
    } finally {
      running = false;
      collect.textContent = t("Collect");
      collect.disabled = false;
      if (result.isConnected) { live.textContent = ""; live.hidden = true; }
    }
  } }, t("Collect"));
  return [listRow({ title: child.name, titleMono: true, sub: t("Collects the sessions recorded on this child."), meta: collect }), live, result];
}

async function childrenCard(slot, main) {
  slot.replaceChildren(card({ title: t("Connected children"), flush: true, body: loadingState() }));
  try {
    const { children = [] } = await api.children();
    if (!main.isConnected) return;
    const connected = children.filter((child) => child.connected);
    slot.replaceChildren(card({
      title: t("Connected children"),
      count: connected.length,
      flush: true,
      body: connected.length === 0
        ? emptyState(t("No child is connected right now."), el("a", { class: "btn btn-sm", href: "#/children" }, t("Open Children")))
        : el("div", { class: "rows" }, connected.flatMap(childRows)),
    }));
  } catch (error) {
    if (!main.isConnected) return;
    const retry = el("button", { class: "btn btn-sm", type: "button", onclick: () => childrenCard(slot, main) }, t("Retry"));
    slot.replaceChildren(card({ title: t("Connected children"), flush: true, body: errorState(error.message, retry) }));
  }
}

export async function renderImports(main) {
  const childrenSlot = el("div", { class: "page-stack imports-children" });
  main.append(
    pageHeader({
      title: t("Imports"),
      subtitle: t("Bring past Claude Code, Codex, Cursor and Grok sessions into the session history shown in Executions."),
    }),
    hostImportCard(),
    childrenSlot,
  );
  await childrenCard(childrenSlot, main);
}
