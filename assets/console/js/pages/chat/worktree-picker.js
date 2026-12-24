import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { recentFoldersOf, redrawKeepingFocus, useFolder } from "./folder-picker.js";
import {
  comparable, folderChipLabel, newFolderPath, placeHolding, sameFolder, worktreeChoices, worktreeContainers, worktreeOf,
} from "./selection/folder-model.js";
import { emptyLine, menuRow, searchField } from "./selection-menu.js";
import { chipLabels, folderLock } from "./selection/selection-model.js";

/**
 * The worktree popup, for a working folder inside a git worktree: a search, the repository's own folder (when a place
 * can use it) and its worktrees. These are the place's recent ones and the folders found in the repository's worktree
 * directories; a directory that cannot be listed adds nothing and reports nothing.
 * @param {object} chat the chat page state
 * @param {object} ui the popup's apply / close
 * @param {{ recentFolders?: Map<string, Promise<string[]>> }} [cache] requests kept between openings of the popups
 */
export function worktreePicker(chat, ui, { recentFolders = new Map() } = {}) {
  const { selection, catalog } = chat;
  const places = catalog.places ?? [];
  const current = chipLabels(selection, catalog).folder;
  const { root, dir } = worktreeOf(current);
  let recent = [];
  const listed = [];

  const search = searchField("Search worktrees");
  const list = el("div", { class: "chat-menu-list", role: "radiogroup", "aria-label": "Worktrees" });

  function folderRow({ label, detail, path, place, checked = false, onSelect }) {
    const lock = folderLock(selection, catalog, place);
    const row = menuRow({
      label, detail: lock ?? detail, title: path, icon: "folder", checked, disabled: Boolean(lock), onSelect,
    });
    // The same folder may be spelled another way once a late answer is in: the mark does not change with it.
    row.option.setAttribute("data-row", comparable(path));
    return row.node;
  }

  function render() {
    const query = search.input.value.trim().toLowerCase();
    const matches = (name) => name.toLowerCase().includes(query);
    const rows = [];
    // A recent folder of this place is known to work in it; otherwise a place has to hold the repository.
    const used = recent.some((path) => sameFolder(path, root));
    const holder = used ? selection.place : placeHolding(places, selection.place, root);
    const repository = folderChipLabel(root);
    if (holder && matches(repository)) {
      rows.push(folderRow({
        label: repository, detail: "Repository", path: root, place: holder, onSelect: () => useFolder(ui, holder, root),
      }));
    }
    for (const { name, path } of worktreeChoices({ root, recent, listed, current })) {
      if (!matches(name)) continue;
      const here = sameFolder(path, dir);
      rows.push(folderRow({
        label: name, path, place: selection.place, checked: here,
        // The current worktree keeps the folder as it is, which may be a subfolder of it.
        onSelect: () => here ? ui.close() : useFolder(ui, selection.place, path),
      }));
    }
    list.replaceChildren(...(rows.length ? rows : [emptyLine("No matches")]));
  }

  search.input.addEventListener("input", render);
  render();
  void recentFoldersOf(recentFolders, selection.place).then((paths) => {
    recent = paths;
    redrawKeepingFocus(list, render);
  });
  for (const container of worktreeContainers(root)) {
    void api.placeFolders(selection.place, container).then(({ directories = [] } = {}) => {
      // Joined to the root as written: the server answers with resolved paths, which may spell it another way.
      listed.push(...directories.map(({ name }) => newFolderPath(container, name)));
      redrawKeepingFocus(list, render);
    }, () => {});
  }
  return { initialFocus: search.input, placement: "roomiest", content: [search.node, list] };
}
