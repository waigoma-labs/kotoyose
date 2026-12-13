// Imports: bring past Claude Code / Codex / Cursor / Grok sessions into the session history, from this host or a connected child.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { listRow } from "../../components/list.js";
import { pageHeader } from "../../components/page.js";
import { emptyState, errorState, loadingState } from "../../components/states.js";
import { hostCollectSection } from "./host-collect.js";
import { hostPathImportSection } from "./host-path-import.js";
import { failure, resultSummary, turns } from "./result-view.js";

function hostImportCard() {
  return card({ title: "This host", body: el("div", { class: "import-sections" }, hostCollectSection(), hostPathImportSection()) });
}

/** The child's row and, under it, the result of its last collection. */
function childRows(child) {
  const result = el("div", { class: "row-detail" });
  const collect = el("button", { class: "btn btn-sm", type: "button", onclick: async () => {
    if (collect.disabled) return;
    collect.disabled = true;
    result.replaceChildren();
    try {
      const data = await api.collectChildSessions(child.name, {});
      const batches = Number(data?.batches) || 0;
      result.replaceChildren(resultSummary(data, (body) =>
        `Imported ${turns(body?.imported)}${batches ? ` in ${batches} ${batches === 1 ? "batch" : "batches"}` : ""}.`));
    } catch (error) {
      result.replaceChildren(failure(error.message));
    } finally {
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
