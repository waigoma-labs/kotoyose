import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { newFolderPath } from "../../core/folder-path.js";
import { t } from "../../core/i18n.js";
import { recentFoldersOf, redrawKeepingFocus, useFolder } from "./folder-picker.js";
import {
  comparable, folderChipLabel, placeHolding, sameFolder, worktreeChoices, worktreeContainers, worktreeOf,
} from "./selection/folder-model.js";
import { emptyLine, menuRow, searchField } from "./selection-menu.js";
import { chipLabels, folderLock } from "./selection/selection-model.js";

/** How a repository's folder in a place is remembered as having worktrees. */
export const repositoryKey = (place, folder) => JSON.stringify([place, comparable(folder)]);

/**
 * Whether the repository at `folder` has a worktree: among the place's recent folders, or as a folder in one of its
 * worktree directories. A request that fails counts as none.
 * @param {Map<string, Promise<string[]>>} recentFolders the popups' cache; read, never filled
 * @returns {Promise<boolean>}
 */
export async function hasWorktrees(recentFolders, place, folder) {
  // Filling the cache this early would fix what the popups' first opening lists.
  const recent = await (recentFolders.get(place) ?? recentFoldersOf(new Map(), place));
  if (worktreeChoices({ root: folder, recent }).length) return true;
  const found = await Promise.all(worktreeContainers(folder).map((container) => api.placeFolders(place, container)
    .then(({ directories = [] } = {}) => directories.length > 0, () => false)));
  return found.includes(true);
}

/**
 * The worktree popup, for a working folder that is a repository with worktrees or is inside one of them: a search, the
 * repository's own folder (when a place can use it) and its worktrees. These are the place's recent ones and the
 * folders found in the repository's worktree directories; a directory that cannot be listed adds nothing and reports
 * nothing. A recent worktree that its directory no longer holds is left out. A row shows the branch a listing reports for its worktree, and the search matches it too.
 * @param {object} chat the chat page state
 * @param {object} ui the popup's apply / close
 * @param {{ recentFolders?: Map<string, Promise<string[]>>, repositories?: Map<string, boolean> }} [cache] kept between
 *   openings of the popups; `repositories` says by `repositoryKey` which folders have worktrees
 */
export function worktreePicker(chat, ui, { recentFolders = new Map(), repositories = new Map() } = {}) {
  const { selection, catalog } = chat;
  const places = catalog.places ?? [];
  const current = chipLabels(selection, catalog).folder;
  const worktree = worktreeOf(current);
  const root = worktree?.root ?? current;
  let recent = [];
  const listed = [];
  /** The worktree directories read in full, each with the folders in it: a used folder missing there was removed. */
  const contents = new Map();
  const removed = (path) => {
    const dir = comparable(worktreeOf(path)?.dir);
    const found = contents.get(dir.slice(0, dir.lastIndexOf("/")));
    return Boolean(found) && !found.has(dir);
  };
  const branches = new Map();

  const search = searchField(t("Search worktrees"));
  const list = el("div", { class: "chat-menu-list", role: "radiogroup", "aria-label": t("Worktrees") });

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
    const rootUsed = recent.some((path) => sameFolder(path, root));
    const holder = rootUsed || !worktree ? selection.place : placeHolding(places, selection.place, root);
    const repository = folderChipLabel(root);
    if (holder && matches(repository)) {
      rows.push(folderRow({
        label: repository, detail: t("Repository"), path: root, place: holder, checked: !worktree,
        onSelect: () => {
          if (!worktree) return ui.close();
          // Known to have worktrees, so the chip stays (with the focus) without asking again.
          repositories.set(repositoryKey(holder, root), true);
          return useFolder(ui, holder, root);
        },
      }));
    }
    // Where the agent works comes first: it is the likeliest choice.
    const used = [chat.workingWorktree, ...recent].filter((path) => path && !removed(path));
    for (const { name, path, branch } of worktreeChoices({ root, recent: used, listed, current, branches })) {
      if (!matches(name) && !(branch && matches(branch))) continue;
      const here = Boolean(worktree) && sameFolder(path, worktree.dir);
      rows.push(folderRow({
        label: name, detail: sameFolder(path, chat.workingWorktree) ? t("Agent is working here") : branch, path, place: selection.place, checked: here,
        // The current worktree keeps the folder as it is, which may be a subfolder of it.
        onSelect: () => here ? ui.close() : useFolder(ui, selection.place, path),
      }));
    }
    list.replaceChildren(...(rows.length ? rows : [emptyLine(t("No matches"))]));
  }

  search.input.addEventListener("input", render);
  render();
  void recentFoldersOf(recentFolders, selection.place).then((paths) => {
    recent = paths;
    redrawKeepingFocus(list, render);
  });
  for (const container of worktreeContainers(root)) {
    void api.placeFolders(selection.place, container).then(({ directories = [], truncated = false } = {}) => {
      if (!truncated) {
        contents.set(comparable(container), new Set(directories.map(({ name }) => comparable(newFolderPath(container, name)))));
      }
      // Joined to the root as written: the server answers with resolved paths, which may spell it another way.
      for (const { name, git_branch: branch } of directories) {
        const path = newFolderPath(container, name);
        listed.push(path);
        if (branch) branches.set(comparable(path), branch);
      }
      redrawKeepingFocus(list, render);
    }, () => {});
  }
  return { initialFocus: search.input, placement: "roomiest", content: [search.node, list] };
}
