// Imports: bring past Claude Code / Codex / Cursor / Grok sessions into the session history, from this host or a connected child.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { listRow } from "../../components/list.js";
import { pageHeader } from "../../components/page.js";
import { emptyState, errorState, loadingState } from "../../components/states.js";
import { MAX_PAGES, childHasMore, childLeft } from "./collect-model.js";
import { hostCollectSection } from "./host-collect.js";
import { hostPathImportSection } from "./host-path-import.js";
import { failure, resultSummary, turns } from "./result-view.js";

function hostImportCard() {
  return card({ title: "This host", body: el("div", { class: "import-sections" }, hostCollectSection(), hostPathImportSection()) });
}

/** The child's row and, under it, the result of its last collection. A child reads a bounded number of files per call, so Collect repeats until it reports nothing left. */
function childRows(child) {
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
    collect.textContent = "Stop";
    result.replaceChildren();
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
        const more = childHasMore(previous, page);
        previous = childLeft(page);
        if (stopRequested || !more || pages >= MAX_PAGES) break;
      }
      const left = childLeft(last);
      result.replaceChildren(resultSummary({ ...last, imported, batches }, (body) =>
        `Imported ${turns(body.imported)}${body.batches ? ` in ${body.batches} ${body.batches === 1 ? "batch" : "batches"}` : ""}.${left > 0 ? ` ${left.toLocaleString("en-US")} left; run Collect again to continue.` : ""}`));
    } catch (error) {
      if (!result.isConnected) return;
      const summary = imported > 0 ? `Imported ${turns(imported)} before the error. ` : "";
      result.replaceChildren(failure(`${summary}${error.message}`));
    } finally {
      running = false;
      collect.textContent = "Collect";
      collect.disabled = false;
    }
  } }, "Collect");
  return [listRow({ title: child.name, titleMono: true, sub: "Collects the sessions recorded on this child.", meta: collect }), result];
}

async function childrenCard(slot, main) {
  slot.replaceChildren(card({ title: "Connected children", flush: true, body: loadingState() }));
  try {
    const { children = [] } = await api.children();
    if (!main.isConnected) return;
    const connected = children.filter((child) => child.connected);
    slot.replaceChildren(card({
      title: "Connected children",
      count: connected.length,
      flush: true,
      body: connected.length === 0
        ? emptyState("No child is connected right now.", el("a", { class: "btn btn-sm", href: "#/children" }, "Open Children"))
        : el("div", { class: "rows" }, connected.flatMap(childRows)),
    }));
  } catch (error) {
    if (!main.isConnected) return;
    const retry = el("button", { class: "btn btn-sm", type: "button", onclick: () => childrenCard(slot, main) }, "Retry");
    slot.replaceChildren(card({ title: "Connected children", flush: true, body: errorState(error.message, retry) }));
  }
}

export async function renderImports(main) {
  const childrenSlot = el("div", { class: "page-stack imports-children" });
  main.append(
    pageHeader({
      title: "Imports",
      subtitle: "Bring past Claude Code, Codex, Cursor and Grok sessions into the session history shown in Executions.",
    }),
    hostImportCard(),
    childrenSlot,
  );
  await childrenCard(childrenSlot, main);
}
