import { placePathPicker } from "../../components/path-picker.js";
import { icon as svgIcon } from "../../components/icons.js";
import { placeFolderLoader } from "../../components/place-folder-loader.js";
import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { errorLine } from "../../components/states.js";
import { placeBody } from "../library-components/component-model.js";
import {
  HOST, createAndChooseFolder, folderChipLabel, folderDetail, folderMachines, folderMenu, groupWorktrees, looksLikePath, machineOf,
  placeForFolder, placeNameFor, shortenPath,
} from "./selection/folder-model.js";
import { emptyLine, menuGroup, menuRow, searchField } from "./selection-menu.js";
import { chooseFolder, chooseNoFolder, choosePlace, folderLock } from "./selection/selection-model.js";

// The machines stay in view under the recent folders, so only a few recent ones are listed before a search.
const RECENT_LIMIT = 5;
const fill = (slot, node) => slot.replaceChildren(...(node ? [node] : []));
const machineWords = (machine) => machine.id === HOST ? "this machine" : machine.label;
let worktreeListIds = 0;

/**
 * Redraw a list when a late answer arrives, with focus kept on the same button (told by `data-row`). The old rows
 * stay while focus is on something the new ones would not hold.
 */
function redrawKeepingFocus(slot, draw) {
  const focused = document.activeElement;
  if (!slot.contains(focused)) return draw();
  const mark = focused.getAttribute("data-row");
  if (!mark) return;
  const before = [...slot.children];
  draw();
  const next = [...slot.querySelectorAll("button")].find((node) => node.getAttribute("data-row") === mark);
  if (!next) slot.replaceChildren(...before);
  (next ?? focused).focus({ preventScroll: true });
}

function onEnter(input, action) {
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    return action();
  });
}

function newFolderControl(place, current, pick) {
  const input = el("input", { type: "text", class: "input", "aria-label": "New folder name" });
  const status = el("p", { class: "hint", role: "status" });
  const create = el("button", { type: "button", class: "btn btn-sm", onclick: submit }, "Create");
  const fields = el("div", { hidden: true }, el("div", { class: "inline-form" }, input, create), status);
  const toggle = el("button", {
    type: "button", class: "btn btn-sm", "aria-expanded": "false",
    onclick: () => {
      fields.hidden = !fields.hidden;
      toggle.setAttribute("aria-expanded", String(!fields.hidden));
      if (!fields.hidden) input.focus();
    },
  }, "New folder");

  // A created folder is chosen for the chat at once (the popup closes and the chip shows it); a refusal stays here.
  async function submit() {
    if (create.disabled) return;
    create.disabled = input.disabled = true;
    status.textContent = "";
    try {
      await createAndChooseFolder({
        current, name: input.value, choose: pick, create: (path) => api.createPlaceFolder(place, path),
      });
      input.value = "";
      fields.hidden = true;
      toggle.setAttribute("aria-expanded", "false");
    } catch (err) {
      status.textContent = err.message;
    } finally {
      create.disabled = input.disabled = false;
    }
  }

  onEnter(input, submit);
  return el("div", { class: "stack" }, toggle, fields);
}

/**
 * "Open folder…" for a machine without a folder browser: it reveals a path field and opens what is typed with one
 * button, Use inside a place or Add outside every place (`action(path)` says which).
 */
function typedFolderControl(machine, action, onPick) {
  const input = el("input", {
    type: "text", class: "input", "aria-label": `Folder path on ${machineWords(machine)}`, placeholder: "Absolute path",
    autocomplete: "off", spellcheck: "false",
  });
  const status = errorLine();
  const button = el("button", { type: "button", class: "btn btn-sm" }, "Use");
  const sync = () => {
    const typed = input.value.trim();
    const { label, note } = looksLikePath(typed) ? action(typed) : { label: "Use", note: null };
    button.textContent = label;
    if (note) button.setAttribute("title", note);
    else button.removeAttribute("title");
    status.textContent = "";
  };
  const use = async () => {
    if (!looksLikePath(input.value) || button.disabled) return;
    button.disabled = true;
    try {
      await onPick(input.value.trim());
    } catch (error) {
      status.textContent = error.message;
    } finally {
      button.disabled = false;
    }
  };
  button.addEventListener("click", use);
  input.addEventListener("input", sync);
  const fields = el("div", { hidden: true }, el("div", { class: "inline-form" }, input, button), status);
  const toggle = el("button", {
    type: "button", class: "btn btn-sm", "aria-expanded": "false", "data-menu-item": "",
    onclick: () => {
      fields.hidden = !fields.hidden;
      toggle.setAttribute("aria-expanded", String(!fields.hidden));
      if (!fields.hidden) input.focus();
    },
  }, "Open folder…");
  onEnter(input, use);
  return el("div", { class: "path-picker" }, toggle, fields);
}

/**
 * The folder popup. A search, the recent folders of every place, then one row per machine (this machine, then each
 * Child). A machine's › panel lists its places and their recent folders and ends with "Open folder…". A folder
 * inside one of the machine's places is used at once ("Use"); one outside every place is added as a new place in
 * the same step ("Add"), named after the folder. A search that reads as an absolute path offers that action on the
 * current place's machine (the Host by default).
 * @param {object} chat the chat page state; `chat.catalog` is reloaded after a place is added
 * @param {object} ui the popup's apply / attachSide / close
 * @param {{ recentFolders?: Map<string, Promise<string[]>>, children?: () => Promise<object[]> }} [cache] requests
 *   kept between openings of the popup
 */
export function folderPicker(chat, ui, { recentFolders = new Map(), children = async () => [] } = {}) {
  const { selection, catalog } = chat;
  const places = catalog.places ?? [];
  const recent = new Map();
  let machines = folderMachines(places);
  let refreshSide = null;
  const choose = (place, path) => ui.apply((sel, all) => chooseFolder(choosePlace(sel, all, place), all, path));
  const isCurrent = (place, path) => selection.place === place && selection.folder === path;
  // The Host's folders are off while the model would not get them (consent first, or never); a Child is not restricted.
  const lockOf = (placeName) => folderLock(selection, catalog, placeName);
  const hostLock = () => {
    for (const place of places) if (machineOf(place) === HOST && lockOf(place.name)) return lockOf(place.name);
    return null;
  };
  const currentMachine = machineOf(places.find(({ name }) => name === selection.place));

  /** The place a folder outside every place would become: named after it, unique among the places. */
  const newPlaceName = (path) => placeNameFor(path, places.map((place) => place.name));

  /** What opening `path` on `machine` does: Use inside a place, Add outside every place (with the new place's name). */
  function folderAction(machine, path) {
    const place = placeForFolder(places, machine, path);
    return place ? { label: "Use", note: `In ${place.name}` } : { label: "Add", note: `New place ${newPlaceName(path)}` };
  }

  /**
   * Use `path` on `machine`: inside one of its places it is selected; outside every place it is added as a new place
   * first (the catalog is reloaded), then selected. A refused place rejects with the server's reason.
   */
  async function openFolder(machine, path) {
    const place = placeForFolder(places, machine, path);
    if (place) return choose(place.name, path);
    const name = newPlaceName(path);
    await api.putPlace(name, placeBody({ on: machine, isolation: "local", cwd: path, roots: [path], description: "" }));
    chat.catalog = await api.componentsCatalog();
    choose(name, path);
  }

  /** The search's row for a typed absolute path: Use or Add it in one step; a refusal shows under the row. */
  function useRow(machine, path) {
    if (!looksLikePath(path)) return null;
    const { label, note } = folderAction(machine, path);
    const status = errorLine();
    const lock = machine === HOST ? hostLock() : null;
    const row = menuRow({
      label: `${label} ${path}`, detail: lock ?? (label === "Add" ? note : null), disabled: Boolean(lock),
      title: `${path} on ${machineWords(machines.find(({ id }) => id === machine) ?? { id: HOST })}`,
      icon: "folder", action: true,
      onSelect: async () => {
        if (row.option.disabled) return;
        row.option.disabled = true;
        status.textContent = "";
        try {
          await openFolder(machine, path);
        } catch (error) {
          status.textContent = error.message;
          row.option.disabled = false;
        }
      },
    });
    return el("div", { class: "chat-folder-use" }, row.node, status);
  }

  /** The recent folders of a machine's places, with the current folder first when no list has it yet. */
  function machineFolders(machine) {
    const entries = machine.places.flatMap((place) => (recent.get(place.name) ?? []).map((path) => ({ place: place.name, path })));
    const here = machine.places.some(({ name }) => name === selection.place);
    if (here && selection.folder && !entries.some(({ place, path }) => isCurrent(place, path))) {
      entries.unshift({ place: selection.place, path: selection.folder });
    }
    return entries;
  }

  // Which repositories the person opened or closed, for as long as the popup is open. A click during a search only
  // lasts until the search text changes, so clearing it brings back what was chosen without one.
  const folds = new Map();
  const searchFolds = new Map();

  /** The place to use a repository in when it was not opened itself: its worktrees' place wins a tie. Null when none holds it. */
  function placeHolding(own, path) {
    const first = places.find(({ name }) => name === own);
    return placeForFolder([first, ...places.filter((place) => place !== first)], machineOf(first), path)?.name ?? null;
  }

  /**
   * One Recent row. A repository with worktrees gets a toggle over them: its name uses the repository's own folder, or
   * opens the worktrees when no place can use that folder. `found` are the worktrees a search matched.
   * @returns {HTMLElement[]} the row, and under a repository its worktree rows
   */
  function recentRow({ key, place, root, main, count, worktrees }, { list, typed, found, detailOf }) {
    const path = main ?? root;
    const label = folderChipLabel(path);
    const holder = main ? place : placeHolding(place, path);
    const lockedIn = lockOf(place) ? place : holder;
    const row = menuRow({
      label, detail: detailOf(lockedIn ?? place, path), title: path, icon: "folder", action: !holder,
      disabled: Boolean(holder && lockOf(lockedIn)), checked: Boolean(holder) && isCurrent(holder, path),
      onSelect: () => holder ? choose(holder, path) : toggle.click(),
    });
    row.option.setAttribute("data-row", JSON.stringify(["name", place, path]));
    if (!worktrees.length) return [row.node];

    const mine = worktrees.find((worktree) => isCurrent(place, worktree.path));
    const state = typed ? searchFolds : folds;
    const stateKey = JSON.stringify([list, key]);
    const open = state.get(stateKey) ?? found.length > 0;
    const id = `chat-worktrees-${++worktreeListIds}`;
    const rows = el("div", { class: "chat-menu-worktree-rows", id, hidden: !open }, (found.length ? found : worktrees).map((worktree) => {
      const child = menuRow({
        label: worktree.name, detail: worktree.inside, title: worktree.path, icon: "folder", disabled: Boolean(lockOf(place)),
        checked: isCurrent(place, worktree.path), onSelect: () => choose(place, worktree.path),
      });
      child.option.setAttribute("data-row", JSON.stringify(["worktree", place, worktree.path]));
      return child.node;
    }));
    const text = mine?.name ?? `${count} ${count === 1 ? "worktree" : "worktrees"}`;
    const toggles = holder ? [] : [row.option];
    const toggle = el("button", {
      type: "button", class: "chat-menu-worktrees", "data-menu-item": "", "data-row": JSON.stringify(["toggle", key]),
      "aria-label": mine ? `${label} worktree: ${text}` : `${label}: ${text}`, "aria-expanded": String(open), "aria-controls": id,
      onclick: () => {
        rows.hidden = !rows.hidden;
        state.set(stateKey, !rows.hidden);
        for (const node of [toggle, ...toggles]) node.setAttribute("aria-expanded", String(!rows.hidden));
      },
    }, svgIcon("branch", { size: 14 }), el("span", {}, text), svgIcon("chevron-right", { size: 12 }));
    for (const node of toggles) {
      node.setAttribute("aria-expanded", String(open));
      node.setAttribute("aria-controls", id);
    }
    // The choice is among the worktrees: the closed row says so, and an open one leaves the mark to the worktree.
    if (mine) row.node.setAttribute("data-current", "");
    row.node.append(toggle);
    return [row.node, rows];
  }

  /**
   * The Recent rows of the popup (`list` "popup", which also searches place names and stops at `limit` rows) and of a
   * machine's panel. A search that matches worktrees opens their repository on just those; one that matches the
   * repository leaves it closed.
   */
  function recentRows(entries, { list, typed, limit, detailOf }) {
    const hit = (...values) => values.some((value) => value?.toLowerCase().includes(typed.toLowerCase()));
    const matched = groupWorktrees(entries).flatMap((group) => {
      const repository = hit(group.root, group.main, list === "popup" ? group.place : null);
      const found = typed ? group.worktrees.filter(({ name, inside, path }) => hit(name, inside) || (!repository && hit(path))) : [];
      return repository || found.length ? [{ group, found }] : [];
    });
    return matched.slice(0, typed ? undefined : limit)
      .flatMap(({ group, found }) => recentRow(group, { list, typed, found, detailOf }));
  }

  /** The browser's one primary action on the current folder: Use or Add, with what it would do as its note. */
  const chooser = (machine) => ({
    chooseLabel: (path) => folderAction(machine, path).label,
    chooseNote: (path) => folderAction(machine, path).note,
  });

  function openFolderControl(machine, onPick) {
    const words = machineWords(machine);
    if (machine.id === HOST) {
      return placePathPicker({
        recover: null, buttonLabel: "Open folder…", startLabel: "Home",
        title: `Folders on ${words}`, browseWhere: words, ...chooser(HOST), onChoose: onPick,
        folderActions: (path) => {
          const place = placeForFolder(places, HOST, path);
          return place && folderMenu({ place }).canBrowse ? newFolderControl(place.name, path, onPick) : null;
        },
      });
    }
    const browsable = machine.places.filter((place) => folderMenu({ place }).canBrowse);
    const place = browsable.find(({ name }) => name === selection.place) ?? browsable[0];
    if (!place) return typedFolderControl(machine, (path) => folderAction(machine.id, path), onPick);
    return placePathPicker({
      recover: null, buttonLabel: "Open folder…",
      loader: placeFolderLoader(place.name), title: `Folders on ${words}`, browseWhere: words,
      ...chooser(machine.id), onChoose: onPick,
      folderActions: (path) => newFolderControl(place.name, path, onPick),
    });
  }

  function machinePanel(machine) {
    const words = machineWords(machine);
    const pick = (path) => openFolder(machine.id, path);
    const own = searchField(`Search ${words}`, (typed) => {
      if (!looksLikePath(typed)) return;
      render();
      useSlot.querySelector("button")?.click();
    });
    const useSlot = el("div");
    const items = el("div", { class: "chat-menu-list", role: "radiogroup", "aria-label": `Folders on ${words}` });
    const render = () => {
      const typed = own.input.value.trim();
      const matches = (...values) => values.some((value) => value?.toLowerCase().includes(typed.toLowerCase()));
      const placeRows = machine.places.filter((place) => matches(place.name, place.cwd, ...(place.roots ?? []))).map((place) => {
        const root = place.roots?.[0] ?? place.cwd ?? null;
        return menuRow({
          label: place.name, detail: root && shortenPath(root, 30), title: root, icon: "place",
          checked: selection.place === place.name && !selection.folder && !selection.noFolder, onSelect: () => choose(place.name, null),
        }).node;
      });
      const folderRows = recentRows(machineFolders(machine), {
        list: machine.id, typed,
        detailOf: (place, path) => folderDetail(machine.places.find(({ name }) => name === place), path),
      });
      fill(useSlot, useRow(machine.id, typed));
      const groups = [useSlot.children.length ? useSlot : null, menuGroup("Places", placeRows), menuGroup("Recent", folderRows)].filter(Boolean);
      items.replaceChildren(...(groups.length ? groups : [emptyLine(typed ? "No matches" : "No folders opened here yet")]));
    };
    own.input.addEventListener("input", () => {
      searchFolds.clear();
      render();
    });
    render();
    refreshSide = (name) => {
      if (machine.places.some((place) => place.name === name)) redrawKeepingFocus(items, render);
    };
    const opener = openFolderControl(machine, pick);
    const toggle = opener.querySelector("button");
    toggle?.setAttribute("data-menu-item", "");
    // "Open folder…" turns the panel into the folder browser; "‹ Places" (or opening it again) turns it back.
    const view = el("div", { class: "chat-folder-panel" });
    const back = el("button", {
      type: "button", class: "chat-folder-back", "data-menu-item": "", "aria-label": `Back to the places on ${words}`,
      onclick: () => {
        if (toggle?.getAttribute("aria-expanded") === "true") toggle.click();
        else browsing(false);
        own.input.focus();
      },
    }, "‹ Places");
    const browsing = (on) => {
      if (on) view.setAttribute("data-browsing", "");
      else view.removeAttribute("data-browsing");
      back.hidden = !on;
      own.node.hidden = items.hidden = on;
    };
    browsing(false);
    toggle?.addEventListener("click", () => browsing(toggle.getAttribute("aria-expanded") === "true"));
    view.append(back, own.node, items, opener);
    return { label: `Folders on ${words}`, initialFocus: own.input, content: view };
  }

  const search = searchField("Search folders", (typed) => {
    if (!looksLikePath(typed)) return;
    render();
    useSlot.querySelector("button")?.click();
  });
  const query = () => search.input.value.trim();
  const matches = (...values) => values.some((value) => value?.toLowerCase().includes(query().toLowerCase()));
  const useSlot = el("div");
  const recentSlot = el("div");
  const machinesSlot = el("div", { class: "chat-folder-machines" });

  function renderRecent() {
    const current = selection.place;
    const entries = [...recent].sort(([a], [b]) => (b === current) - (a === current))
      .flatMap(([place, paths]) => paths.map((path) => ({ place, path })));
    fill(recentSlot, menuGroup("Recent", recentRows(entries, {
      list: "popup", typed: query(), limit: RECENT_LIMIT,
      detailOf: (place) => lockOf(place) ?? (places.length > 1 ? place : null),
    })));
  }

  function machineRow(machine) {
    const here = machine.places.find(({ name }) => name === selection.place);
    // An offline Child cannot list or open folders: its row says so and opens nothing.
    if (!machine.online) {
      return menuRow({
        label: machine.label, detail: "offline", icon: "machine", action: true, disabled: true,
        title: `${machine.label} is offline`,
      }).node;
    }
    let open = null;
    const lock = machine.id === HOST ? hostLock() : null;
    if (lock) {
      return menuRow({
        label: machine.label, detail: lock, icon: "machine", action: true, disabled: true,
        title: "The machine Kotoyose runs on",
      }).node;
    }
    const row = menuRow({
      label: machine.label, detail: here?.name, icon: "machine", action: true,
      title: machine.id === HOST ? "The machine Kotoyose runs on" : `Child ${machine.label}`,
      onSelect: () => open?.(),
    });
    if (here) row.option.setAttribute("data-current", "");
    open = ui.attachSide(row, () => machinePanel(machine), `Folders on ${machineWords(machine)}`);
    return row.node;
  }

  function renderMachines() {
    fill(machinesSlot, menuGroup("Workspaces", machines
      .filter((machine) => !query() || matches(machine.label, ...machine.places.map(({ name }) => name)))
      .map(machineRow)));
  }

  // "No folder": nothing is sent as the working folder for this conversation.
  const noFolderSlot = el("div");
  function renderNoFolder() {
    const shown = !query() || "no folder".includes(query().toLowerCase());
    fill(noFolderSlot, shown ? menuRow({
      label: "No folder", detail: "Run without a folder", checked: selection.noFolder === true,
      onSelect: () => ui.apply((sel) => chooseNoFolder(sel)),
    }).node : null);
  }

  function render() {
    // Typing again drops a refusal for the earlier path.
    renderNoFolder();
    fill(useSlot, useRow(currentMachine, query()));
    renderRecent();
    renderMachines();
  }
  search.input.addEventListener("input", () => {
    searchFolds.clear();
    render();
  });
  render();
  void children().then((list) => {
    machines = folderMachines(places, list);
    // A rebuilt row would orphan an open side panel or the focused row; the next opening shows the Children.
    if (!machinesSlot.contains(document.activeElement) && !hasOpenRow(machinesSlot)) renderMachines();
  });
  for (const place of places) {
    if (!recentFolders.has(place.name)) {
      recentFolders.set(place.name, api.recentFolders(place.name)
        .then(({ folders: paths }) => folderMenu({ recent: paths }).recent)
        .catch(() => { recentFolders.delete(place.name); return []; }));
    }
    recentFolders.get(place.name).then((paths) => {
      recent.set(place.name, paths);
      // Keep focus (and an open side panel) while requests complete.
      redrawKeepingFocus(recentSlot, renderRecent);
      refreshSide?.(place.name);
    });
  }
  return {
    initialFocus: search.input, placement: "roomiest",
    // Only the recent folders scroll; the machines stay under them like a footer.
    content: [search.node, el("div", { class: "chat-menu-list", role: "radiogroup", "aria-label": "Folders" }, noFolderSlot, useSlot, recentSlot), machinesSlot],
  };
}

function hasOpenRow(slot) {
  return [...slot.querySelectorAll("div")].some((node) => node.getAttribute("data-open") != null);
}
