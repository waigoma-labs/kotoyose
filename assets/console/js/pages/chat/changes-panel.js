// Changes panel of the side pane: every file the tools changed in this conversation, with its diffs on demand.
// Read-only; the data is the Trajectory's own events (see changes-model.js).

import { renderDiff } from "../../components/diff-view.js";
import { el } from "../../core/dom.js";
import { count } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { changesSignature, collectChanges } from "./changes-model.js";
import { splitDisplayPath } from "./tool-event.js";
import { OLDER_NOT_LOADED } from "./history-paging.js";

const EMPTY_TEXT = t("No file changes in this chat yet.");

function statParts({ additions, deletions }) {
  return [{ text: `+${count(additions)}`, tone: "add" }, { text: `−${count(deletions)}`, tone: "remove" }];
}

export function mountChangesPanel() {
  const node = el("div", { class: "chat-changes" });
  const emptyNote = el("p", { class: "hint chat-changes-empty" }, EMPTY_TEXT);
  const totalLabel = el("span", { class: "chat-changes-total-label" });
  const totalStats = el("span", { class: "chat-change-stats mono" });
  const total = el("div", { class: "chat-changes-total" }, totalLabel, totalStats);
  const list = el("ul", { class: "chat-changes-list" });
  // Changes are read from the turns loaded: older ones that are not leave this note.
  const olderNote = el("p", { class: "hint chat-changes-older" }, OLDER_NOT_LOADED);
  // One entry per path, kept across updates: the rows and the diffs drawn under them are reused, so a live turn does not
  // redraw an open patch or take the focus off the row being read.
  const items = new Map();
  const expanded = new Set();
  let changes = { files: [], additions: 0, deletions: 0 };
  let signature = null;
  let olderNotLoaded = false;

  const setStats = (target, totals) => target.replaceChildren(
    ...statParts(totals).map((part) => el("span", { class: `is-${part.tone}` }, part.text)));

  // Diffs are built when first shown, so a long conversation does not draw every patch up front.
  function fillDiffs(item) {
    const { diffs } = item.file;
    // Redrawn when the very diffs differ (not merely their number): a replaced diff must not stay on screen stale.
    if (!expanded.has(item.path) || (item.drawn.length === diffs.length && diffs.every((diff, i) => diff === item.drawn[i]))) return;
    item.diffs.replaceChildren(...diffs.map((diff) => renderDiff(diff)));
    item.drawn = diffs.slice();
  }

  function buildItem(file) {
    const { dir, name } = splitDisplayPath(file.path);
    const stat = el("span", { class: "chat-change-stats mono" });
    const diffs = el("div", { class: "chat-change-diffs", hidden: true });
    const row = el("button", {
      type: "button", class: "chat-change-row", title: file.path, "data-path": file.path, "aria-expanded": "false",
      onclick: () => {
        const next = !expanded.has(file.path);
        if (next) expanded.add(file.path);
        else expanded.delete(file.path);
        row.setAttribute("aria-expanded", String(next));
        diffs.hidden = !next;
        fillDiffs(item);
      },
    },
    el("span", { class: "chat-change-path mono" },
      // The directory gives way first (ellipsis at its start) so the file name always stays readable.
      dir ? el("span", { class: "chat-change-dir" }, `${dir}‎`) : null,
      el("span", { class: "chat-change-name" }, name)),
    stat);
    const item = { path: file.path, file, row, stat, diffs, drawn: [], signature: null, li: el("li", { class: "chat-change-file" }, row, diffs) };
    return item;
  }

  function syncItem(item, file) {
    item.file = file;
    const next = `${file.additions}/${file.deletions}`;
    if (next !== item.signature) {
      item.signature = next;
      setStats(item.stat, file);
    }
    const isOpen = expanded.has(file.path);
    item.row.setAttribute("aria-expanded", String(isOpen));
    item.diffs.hidden = !isOpen;
    fillDiffs(item);
  }

  function render() {
    const files = changes.files.length;
    if (files === 0) {
      items.clear();
      node.replaceChildren(...(olderNotLoaded ? [olderNote] : []), emptyNote);
      return;
    }
    totalLabel.textContent = t`${count(files)} ${files === 1 ? "file" : "files"} changed`;
    setStats(totalStats, changes);
    for (const path of items.keys()) if (!changes.files.some((file) => file.path === path)) items.delete(path);
    const ordered = changes.files.map((file) => {
      const item = items.get(file.path) ?? buildItem(file);
      items.set(file.path, item);
      syncItem(item, file);
      return item.li;
    });
    // Moving a focused node drops its focus, so the row that had it is focused again by its path.
    const focused = [...items.values()].find((item) => item.row === document.activeElement);
    list.replaceChildren(...ordered);
    node.replaceChildren(...(olderNotLoaded ? [olderNote] : []), total, list);
    focused?.row.focus({ preventScroll: true });
  }

  render();

  return {
    node,
    /**
     * `turnSummaries` as the session metrics give them; redraws only when the file list (or the older-turns note)
     * actually changed.
     */
    update(turnSummaries, { olderNotLoaded: older = false } = {}) {
      const next = collectChanges(turnSummaries);
      const nextSignature = `${older}|${changesSignature(next)}`;
      if (nextSignature === signature) return;
      olderNotLoaded = older;
      changes = next;
      signature = nextSignature;
      for (const path of [...expanded]) if (!next.files.some((file) => file.path === path)) expanded.delete(path);
      render();
    },
    reset() {
      expanded.clear();
      items.clear();
      changes = { files: [], additions: 0, deletions: 0 };
      signature = null;
      olderNotLoaded = false;
      render();
    },
    summary() {
      return changes.files.length === 0 ? null : { parts: statParts(changes), count: changes.files.length };
    },
  };
}
