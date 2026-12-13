// Changes panel of the side pane: every file the tools changed in this conversation, with its diffs on demand.
// Read-only; the data is the Trajectory's own events (see changes-model.js).

import { renderDiff } from "../../components/diff-view.js";
import { el, preservingFocus } from "../../core/dom.js";
import { count } from "../../core/format.js";
import { changesSignature, collectChanges } from "./changes-model.js";
import { splitDisplayPath } from "./tool-event.js";

const EMPTY_TEXT = "No file changes in this chat yet.";

function statParts({ additions, deletions }) {
  return [{ text: `+${count(additions)}`, tone: "add" }, { text: `−${count(deletions)}`, tone: "remove" }];
}

function stats(totals) {
  return el("span", { class: "chat-change-stats mono" },
    statParts(totals).map((part) => el("span", { class: `is-${part.tone}` }, part.text)));
}

export function mountChangesPanel() {
  const node = el("div", { class: "chat-changes" });
  const expanded = new Set();
  let changes = { files: [], additions: 0, deletions: 0 };
  let signature = null;

  function fileRow(file) {
    const isOpen = expanded.has(file.path);
    const { dir, name } = splitDisplayPath(file.path);
    const diffs = el("div", { class: "chat-change-diffs", hidden: !isOpen },
      isOpen ? file.diffs.map((diff) => renderDiff(diff)) : null);
    const row = el("button", {
      type: "button", class: "chat-change-row", title: file.path, "aria-expanded": String(isOpen),
      onclick: () => {
        const next = !expanded.has(file.path);
        if (next) expanded.add(file.path);
        else expanded.delete(file.path);
        row.setAttribute("aria-expanded", String(next));
        diffs.hidden = !next;
        // Diffs are built when first shown, so a long conversation does not draw every patch up front.
        if (next && diffs.children.length === 0) diffs.append(...file.diffs.map((diff) => renderDiff(diff)));
      },
    },
    el("span", { class: "chat-change-path mono" },
      // The directory gives way first (ellipsis at its start) so the file name always stays readable.
      dir ? el("span", { class: "chat-change-dir" }, `${dir}‎`) : null,
      el("span", { class: "chat-change-name" }, name)),
    stats(file));
    return el("li", { class: "chat-change-file" }, row, diffs);
  }

  function render() {
    if (changes.files.length === 0) {
      node.replaceChildren(el("p", { class: "hint chat-changes-empty" }, EMPTY_TEXT));
      return;
    }
    const files = changes.files.length;
    preservingFocus(node, () => node.replaceChildren(
      el("div", { class: "chat-changes-total" },
        el("span", { class: "chat-changes-total-label" }, `${count(files)} ${files === 1 ? "file" : "files"} changed`),
        stats(changes)),
      el("ul", { class: "chat-changes-list" }, changes.files.map(fileRow))));
  }

  render();

  return {
    node,
    /** `turnSummaries` as the session metrics give them; redraws only when the file list actually changed. */
    update(turnSummaries) {
      const next = collectChanges(turnSummaries);
      const nextSignature = changesSignature(next);
      changes = next;
      if (nextSignature === signature) return;
      signature = nextSignature;
      for (const path of [...expanded]) if (!next.files.some((file) => file.path === path)) expanded.delete(path);
      render();
    },
    reset() {
      expanded.clear();
      changes = { files: [], additions: 0, deletions: 0 };
      signature = null;
      render();
    },
    summary() {
      return changes.files.length === 0 ? null : { parts: statParts(changes) };
    },
    count: () => changes.files.length,
  };
}
