// 入力欄の選択チップとポップオーバー。
import { folderPicker } from "./folder-picker.js";
import { hasWorktrees, repositoryKey, worktreePicker } from "./worktree-picker.js";
import { modelConnectionMemory, modelEffortMemory, modelGroupMemory } from "./selection/model-efforts.js";
import { emptyLine, menuGroup, menuRow, searchField } from "./selection-menu.js";
import { api } from "../../core/api.js";
import { catalogRefs } from "../../core/model-catalog.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { openingFocus } from "../../core/touch.js";
import { effortLabel } from "../../components/model-label.js";
import {
  AUTO_HINT, AUTO_PRESET, AUTO_UNSUPPORTED, autoSupported, chooseTrainingWorkspace, workspaceOf, clearAlias, allowedPresets, approvalShortLabel, chipLabels, chooseAlias, chooseApproval, chooseModel, chooseModelConnection, chooseModelEffort,
  chooseToolset, COMBOS_GROUP, connectionsAt, effectiveConnection, effortStepsFor, modelGroups, providerLabel, savedGroups,
} from "./selection/selection-model.js";

const HOVER_INTENT_MS = 120;
/** The saved aliases' key in the group memory; not a provider id, so the two never meet. */
const SAVED_GROUP = "@saved";
const TITLES = { folder: "Folder", worktree: "Worktree", toolset: "Toolset", model: "Model", approval: "Approval" };
const FLAT_ALIAS_NOTE = "Changing a part starts from the model only; this alias's own prompts and tools are not carried over.";

const AUTH_LABELS = { subscription: "Subscription", api_key: "API key" };

/**
 * What a model row's side panel offers, one group per setting. Each lists its choices for one model ref at the
 * selected place (none: the setting does not apply there), names the current one and applies a choice as a
 * selection change. Efforts are remembered on every pick; a connection only when chosen here.
 */
const MODEL_SETTINGS = [{
  title: "Effort",
  choices(catalog, ref) {
    const steps = effortStepsFor(catalog, ref);
    return steps.length ? [null, ...steps].map((value) => ({ value, label: value ? effortLabel(value) : "Default" })) : [];
  },
  current: ({ effortOf }, ref) => effortOf(ref),
  choose: (sel, catalog, ref, value, chat) => chooseModelEffort(sel, catalog, ref, value, chat.modelConnections.get(ref)),
}, {
  // Only a real choice is offered: two or more connections that can run the model at the folder's place.
  title: "Connection",
  choices(catalog, ref, place) {
    const offered = connectionsAt(catalog, ref, place);
    return offered.length > 1 ? offered.map(({ name, auth }) => ({
      value: name, label: AUTH_LABELS[auth] ? `${AUTH_LABELS[auth]} · ${name}` : name,
    })) : [];
  },
  current: ({ connectionOf }, ref) => connectionOf(ref),
  choose: (sel, catalog, ref, value, chat) => chooseModelConnection(sel, catalog, ref, value, chat.modelEfforts.get(ref)),
  remember: (chat, ref, value) => chat.modelConnections.remember(ref, value),
}];

function modelPicker(chat, ui) {
  const { selection, catalog, tags } = chat;
  const effortOf = (ref) => {
    const effort = ref === selection.model ? selection.effort : chat.modelEfforts.get(ref);
    return effortStepsFor(catalog, ref).includes(effort) ? effort : null;
  };
  const connectionOf = (ref) => effectiveConnection({
    mode: "compose", model: ref, place: selection.place,
    connection: ref === selection.model ? selection.connection : chat.modelConnections.get(ref),
  }, catalog)?.name ?? null;
  const search = searchField("Search models");
  const list = el("div", { class: "chat-menu-list chat-model-list", role: "radiogroup", "aria-label": "Models" });
  // Picking a model (or a model's effort) here is what counts as using that effort.
  const pick = (choose) => ui.apply((sel, all) => {
    const next = choose(sel, all);
    if (next.model && effortStepsFor(all, next.model).length) chat.modelEfforts.remember(next.model, next.effort);
    return next;
  });

  const settingsPanel = (ref, label) => () => ({
    label: `${label} settings`,
    content: el("div", { class: "chat-menu-list" }, MODEL_SETTINGS.map((setting) => {
      const current = setting.current({ effortOf, connectionOf }, ref);
      return menuGroup(setting.title, setting.choices(catalog, ref, selection.place).map(({ value, label: choice }) => menuRow({
        label: choice, title: choice, checked: value === current,
        onSelect: () => {
          setting.remember?.(chat, ref, value);
          pick((sel, all) => setting.choose(sel, all, ref, value, chat));
        },
      }).node), { radio: true });
    })),
  });

  function modelRow({ name, label, disabled, reason }) {
    const effort = effortOf(name);
    const row = menuRow({
      label, detail: reason ?? (effort && effortLabel(effort)), title: reason ?? name, disabled,
      checked: selection.mode !== "alias" && selection.model === name,
      onSelect: () => pick((sel, all) => chooseModel(sel, all, name, chat.modelEfforts.get(name), chat.modelConnections.get(name))),
    });
    if (!disabled && MODEL_SETTINGS.some((setting) => setting.choices(catalog, name, selection.place).length)) {
      ui.attachSide(row, settingsPanel(name, label), `${label} settings`);
    }
    return row.node;
  }

  // Per provider, what the person chose by hand while this menu is open (it is gone when the menu closes).
  const olderChoice = new Map();
  const olderOpen = (provider, older, query) => query !== ""
    || (olderChoice.get(provider) ?? older.some(({ name }) => selection.mode !== "alias" && selection.model === name));
  function olderToggle(provider, open) {
    return el("button", {
      type: "button", class: "chat-menu-older", "data-menu-item": "", "data-older": provider,
      "aria-expanded": String(open),
      onclick: () => {
        const query = search.input.value.trim().toLowerCase();
        // 検索中は一致が見えるよう常に開いている。そのときの操作は選択として覚えない。
        if (query === "") olderChoice.set(provider, !olderOpen(provider, olderRows(provider), query));
        render();
        // The rows are rebuilt: keep the keyboard on the toggle that was used.
        Array.from(list.querySelectorAll("button")).find((node) => node.getAttribute("data-older") === provider)?.focus();
      },
    }, el("span", { class: "chat-menu-older-label" }, "Older"), icon("chevron-right", { size: 12 }));
  }
  // The older models of a provider that match nothing in particular: only their selection matters for the default.
  const olderRows = (provider) => (modelGroups(catalog, selection.place).find((group) => group.provider === provider)?.models ?? [])
    .filter((item) => item.older);

  const isCurrent = ({ name }) => selection.mode !== "alias" && selection.model === name;
  /**
   * One foldable group: a toggle with the number of rows, and the rows one step in while it is open. A search opens
   * every group with a match; otherwise the person's last choice counts, then `openByDefault`. A closed group that
   * holds the current choice names it, so the choice is never out of sight.
   */
  function foldingGroup({ id, title, count, rows, openByDefault, current }, query) {
    if (!count) return null;
    const saved = chat.modelGroups.get(id);
    const open = query !== "" || (saved ? saved === "open" : openByDefault);
    const toggle = el("button", {
      type: "button", class: "chat-selection-group chat-menu-fold", "data-menu-item": "", "data-group": id,
      "aria-expanded": String(open),
      onclick: () => {
        // As with Older: a search keeps every group open, and a click during it is not remembered.
        if (search.input.value.trim() === "") chat.modelGroups.remember(id, open ? "closed" : "open");
        render();
        Array.from(list.querySelectorAll("button")).find((node) => node.getAttribute("data-group") === id)?.focus();
      },
    }, icon("chevron-right", { size: 12 }), el("span", { class: "chat-menu-fold-label" }, title),
    !open && current ? el("span", { class: "chat-menu-fold-current" }, current) : null,
    el("span", { class: "chat-menu-fold-count" }, String(count)));
    return el("div", { class: "chat-menu-group" }, toggle,
      open ? el("div", { class: "chat-menu-items" }, rows().filter(Boolean)) : null);
  }

  function render() {
    const query = search.input.value.trim().toLowerCase();
    const matches = (...values) => values.some((value) => value?.toLowerCase().includes(query));
    const providers = modelGroups(catalog, selection.place);
    const models = providers.map(({ provider, models: items }) => {
      const shown = items.filter(({ name, label }) => matches(name, label, provider));
      const latest = shown.filter((item) => !item.older);
      const older = shown.filter((item) => item.older);
      // Older models of a family sit behind a small toggle under the current ones (closed unless a search, or the
      // chosen model, needs them). A family with only older models shows them plainly.
      const rows = () => {
        if (!latest.length) return older.map(modelRow);
        const open = olderOpen(provider, older, query);
        return [
          ...latest.map(modelRow),
          older.length ? olderToggle(provider, open) : null,
          // Indented under the toggle so they read as part of this provider, not a group of their own.
          open && older.length ? el("div", { class: "chat-menu-older-rows" }, older.map(modelRow)) : null,
        ];
      };
      const current = items.find(isCurrent)?.label;
      return foldingGroup({
        id: provider, title: providerLabel(provider), count: shown.length, rows, current,
        // Combos, like Saved, are the person's own short list: only the providers' catalogs start closed.
        openByDefault: Boolean(current) || providers.length === 1 || provider === COMBOS_GROUP,
      }, query);
    });
    const tagged = savedGroups(catalog, tags);
    const aliasRows = (items, tag) => items.filter(({ name }) => matches(name, tag)).map(({ name }) => menuRow({
      label: name, checked: selection.mode === "alias" && selection.alias === name,
      onSelect: () => ui.apply(chooseAlias, name),
    }).node);
    // Sub headings only say something when there is more than one tag.
    const saved = tagged.length === 1 ? aliasRows(tagged[0].items, tagged[0].tag)
      : tagged.map(({ tag, items }) => menuGroup(tag, aliasRows(items, tag), { sub: true }));
    const savedGroup = foldingGroup({
      id: SAVED_GROUP, title: "Saved", rows: () => saved, openByDefault: true,
      count: tagged.reduce((sum, { tag, items }) => sum + items.filter(({ name }) => matches(name, tag)).length, 0),
      current: selection.mode === "alias" ? selection.alias : null,
    }, query);
    const groups = [...models, savedGroup].filter(Boolean);
    list.replaceChildren(...(groups.length ? groups : [emptyLine("No matches")]));
  }
  search.input.addEventListener("input", render);
  render();
  const flatAlias = selection.mode === "alias" && catalog.aliases?.some(({ name, form }) => name === selection.alias && form === "flat");
  /** Brings the chosen model (or alias) to the middle of the list, so it is in sight without scrolling. */
  const reveal = () => {
    const row = Array.from(list.querySelectorAll("button")).find((node) => node.getAttribute("aria-checked") === "true");
    if (!row?.getBoundingClientRect || !list.getBoundingClientRect) return;
    const rowBox = row.getBoundingClientRect();
    const listBox = list.getBoundingClientRect();
    list.scrollTop += rowBox.top - listBox.top - (list.clientHeight - rowBox.height) / 2;
  };
  return { initialFocus: search.input, reveal, content: [
    search.node,
    flatAlias && el("p", { class: "chat-menu-note", title: FLAT_ALIAS_NOTE }, "Editing drops this alias's prompts and tools."),
    list,
    el("a", { class: "chat-menu-footer", href: "#/models", "data-menu-item": "", onclick: () => ui.close() }, "Manage models"),
  ] };
}

function radioPicker(title, rows) {
  return { content: el("div", { class: "chat-menu-list", role: "radiogroup", "aria-label": title }, rows.map((row) => row.node)) };
}

const PICKERS = {
  model: modelPicker,
  toolset({ catalog, selection }, ui) {
    return radioPicker(TITLES.toolset, [
      menuRow({ label: "No toolset", checked: !selection.toolset, onSelect: () => ui.apply(chooseToolset, null) }),
      ...(catalog.toolsets ?? []).map(({ name, description }) => menuRow({
        label: name, title: description, checked: selection.toolset === name, onSelect: () => ui.apply(chooseToolset, name),
      }))]);
  },
  folder: folderPicker,
  worktree: worktreePicker,
  approval({ catalog, selection }, ui) {
    return radioPicker(TITLES.approval, allowedPresets(catalog).map(({ id, label }) => {
      // Auto is listed for every target; it is only chosen where the provider has its own auto mode.
      const auto = id === AUTO_PRESET;
      const unsupported = auto && !autoSupported(selection, catalog);
      return menuRow({
        label, checked: selection.approval === id, disabled: unsupported,
        detail: auto ? (unsupported ? AUTO_UNSUPPORTED : AUTO_HINT) : null, title: auto ? (unsupported ? AUTO_UNSUPPORTED : AUTO_HINT) : null,
        onSelect: () => ui.apply(chooseApproval, id),
      });
    }));
  },
};

/** Whether `node` or an ancestor below `pane` is hidden. */
function hiddenIn(node, pane) {
  for (let at = node; at && at !== pane; at = at.parentElement) if (at.hidden) return true;
  return false;
}

const menuItems = (pane) => [...pane.querySelectorAll("button"), ...pane.querySelectorAll("a")]
  .filter((node) => node.getAttribute("data-menu-item") != null && !node.disabled && !hiddenIn(node, pane));

/** Leading icon of each chip; the model chip has none. */
const CHIP_ICONS = { folder: "folder", worktree: "branch", toolset: "wrench", approval: "shield" };

/**
 * The composer's selection controls. `top` (folder, alias, toolset) sits above the text and `row` (+, model, approval,
 * context ring, Send) below it; both views share this layout and only spacing differs (chat.css).
 * @param {object} chat the chat page state
 * @param {(selection: object) => unknown} onChange applies a new selection
 * @param {{ attach: Node, send: Node, meter: Node, onPopup?: (open: boolean) => void }} parts the + button, the Send
 *   button and the context ring; `onPopup` hears when a popup opens and closes
 */
export function mountSelectionRow(chat, onChange, { attach, send, meter, onPopup = () => {} }) {
  const row = el("div", { class: "chat-selection-row" });
  const top = el("div", { class: "chat-selection-top" });
  const aliasTag = el("span", { class: "chip chat-alias-tag", hidden: true });
  const aliasLabel = el("span", { class: "chat-alias-name" });
  aliasTag.append(icon("person", { size: 14 }), aliasLabel, el("button", {
    type: "button", class: "chat-attach-remove", "aria-label": "Remove alias", title: "Remove alias",
    onclick: () => onChange(clearAlias(chat.selection)),
  }, "×"));
  chat.modelEfforts = modelEffortMemory();
  chat.modelConnections = modelConnectionMemory();
  chat.modelGroups = modelGroupMemory();
  // Each place's recent folders are kept between openings of the folder popup; the Children are asked again on
  // each opening, since they connect and drop at any time.
  const folderCache = {
    recentFolders: new Map(),
    repositories: new Map(),
    children: () => api.children().then(({ children } = {}) => children ?? [], () => []),
  };
  const chips = {};
  const slots = {};
  let active = null;
  let sideIds = 0;
  let pruned = false;
  /** The `repositoryKey` of the current folder when it is outside every worktree; a late answer is for this one only. */
  let shownRepository = null;

  function isSheet(panel) {
    return globalThis.getComputedStyle?.(panel)?.getPropertyValue("--chat-popup-sheet").trim() === "1";
  }

  function onPageScroll() {
    // The chip may already be off screen: return focus without scrolling the page back to it.
    if (active && !isSheet(active.panel)) dismiss()?.focus({ preventScroll: true });
  }

  function onResize() {
    if (!active) return;
    positionPopup();
    // A side panel may move the popup left again to keep its room on the right.
    active.syncSide();
  }

  function positionPopup() {
    const { panel, slot } = active;
    // CSS owns the mobile breakpoint and switches the popup to a fixed bottom sheet.
    if (isSheet(panel)) {
      panel.style.removeProperty("left");
      return;
    }
    const anchor = slot.getBoundingClientRect?.();
    if (!anchor) return;
    const stage = row.closest(".chat-stage")?.getBoundingClientRect() ?? { left: 0, right: innerWidth, top: 0, bottom: innerHeight };
    const viewport = document.documentElement;
    const leftBound = Math.max(0, stage.left) + 8;
    const rightBound = Math.min(viewport.clientWidth, stage.right) - 8;
    const above = anchor.top - Math.max(0, stage.top) - 8;
    const below = Math.min(viewport.clientHeight, stage.bottom) - anchor.bottom - 8;
    panel.style.setProperty("--chat-popup-width", `${Math.max(0, rightBound - leftBound)}px`);
    panel.style.maxHeight = "";
    const { width, height } = panel.getBoundingClientRect();
    const openBelow = (active.placement === "roomiest" || height > above) && below > above;
    const availableHeight = openBelow ? below : above;
    panel.style.maxHeight = `min(var(--chat-popup-max), ${Math.max(0, availableHeight)}px)`;
    panel.style.top = openBelow ? `${anchor.bottom + 8}px` : "auto";
    panel.style.bottom = openBelow ? "auto" : `${viewport.clientHeight - anchor.top + 8}px`;
    const preferredLeft = anchor.left + width > rightBound ? anchor.right - width : anchor.left;
    panel.style.left = `${Math.max(leftBound, Math.min(preferredLeft, rightBound - width))}px`;
  }

  function onOutsidePointer(event) {
    if (!active.slot.contains(event.target)) dismiss();
  }

  function dismiss() {
    if (!active) return null;
    const { chip, panel } = active;
    active.closeSide();
    active = null;
    document.removeEventListener("pointerdown", onOutsidePointer, true);
    globalThis.removeEventListener?.("resize", onResize);
    globalThis.removeEventListener?.("scroll", onPageScroll);
    panel.remove();
    chip.setAttribute("aria-expanded", "false");
    onPopup(false);
    return chip;
  }

  function close() {
    dismiss()?.focus();
  }

  /**
   * The popup's optional side panel: on the popup's right on wide screens (the popup moves left when the window has
   * no room there, as Cursor's do), or in place of its list (with a Back button) in the bottom sheet. Rows opt in with `attachSide`; → opens it, ← and Escape close it.
   * Once open beside the popup it follows the pointer: another row with a panel switches it, a row without one
   * closes it, and leaving popup and panel closes it shortly after unless focus is inside the panel.
   */
  function sidePanels(panel, main) {
    // Rows are rebuilt as the search changes; openers of dropped rows go with them.
    const openers = new WeakMap();
    const previews = new WeakMap();
    let side = null;
    let leaveTimer = null;
    let intentTimer = null;
    const cancelLeave = () => {
      clearTimeout(leaveTimer);
      leaveTimer = null;
    };
    const cancelIntent = () => {
      clearTimeout(intentTimer);
      intentTimer = null;
    };

    function place() {
      if (!side || panel.getAttribute("data-drilled") != null) return;
      let box = panel.getBoundingClientRect?.();
      const anchor = side.row.node.getBoundingClientRect?.();
      if (!box || !anchor) return;
      const viewport = document.documentElement;
      const [minX, maxX, minY] = [8, viewport.clientWidth - 8, 8];
      // The panel never reaches below the popup, so it leaves the composer (and Send / Stop) uncovered.
      const maxY = Math.min(viewport.clientHeight - 8, box.bottom);
      const node = side.node;
      node.style.maxHeight = `${Math.max(0, Math.min(420, maxY - minY))}px`;
      const { width, height } = node.getBoundingClientRect();
      // Always on the right: a popup too close to the window's edge moves left to make room (and stays there).
      const shift = Math.min(box.right + 4 + width - maxX, box.left - minX);
      if (shift > 0) {
        panel.style.left = `${box.left - shift}px`;
        box = { left: box.left - shift, right: box.right - shift };
      }
      node.style.left = `${Math.max(minX, Math.min(box.right + 4, maxX - width))}px`;
      node.style.top = `${Math.max(minY, Math.min(anchor.top - 5, maxY - height))}px`;
    }

    function closeSide(returnFocus = false) {
      cancelLeave();
      cancelIntent();
      if (!side) return;
      const { node, row: owner, observer } = side;
      side = null;
      observer?.disconnect();
      node.remove();
      panel.removeAttribute("data-drilled");
      owner.node.removeAttribute("data-open");
      owner.more.setAttribute("aria-expanded", "false");
      owner.option.setAttribute("aria-expanded", "false");
      owner.option.removeAttribute("aria-controls");
      if (returnFocus) owner.option.focus();
    }

    /** After a resize: a panel opened beside the popup cannot follow it into the bottom sheet (or back). */
    function syncSide() {
      if (!side) return;
      if (side.drill === isSheet(panel)) {
        place();
        return;
      }
      closeSide(side.node.contains(document.activeElement));
    }

    function openSide(owner, build, focus) {
      if (side?.row !== owner) {
        closeSide();
        const drill = isSheet(panel);
        const { label, content, initialFocus } = build();
        const node = el("div", {
          class: "chat-selection-side", id: `chat-selection-side-${++sideIds}`, role: "group", "aria-label": label, tabindex: "-1",
        },
          drill && el("div", { class: "chat-selection-back" },
            el("button", { type: "button", onclick: () => closeSide(true) }, "‹ Back"),
            el("span", { "aria-hidden": "true" }, owner.option.children[0]?.textContent)),
          content);
        // Opening the folder browser grows the panel: keep it inside the window.
        const observer = typeof globalThis.ResizeObserver === "function" && !drill ? new globalThis.ResizeObserver(() => place()) : null;
        side = { node, row: owner, initialFocus, observer, drill };
        panel.append(node);
        observer?.observe(node);
        if (drill) panel.setAttribute("data-drilled", "");
        owner.node.setAttribute("data-open", "");
        owner.more.setAttribute("aria-expanded", "true");
        owner.option.setAttribute("aria-expanded", "true");
        owner.option.setAttribute("aria-controls", node.getAttribute("id"));
        place();
        if (drill) focus = true;
      }
      if (!focus) return;
      const first = side.initialFocus ? openingFocus(side.initialFocus, side.node)
        : menuItems(side.node).find((item) => item.getAttribute("aria-checked") === "true") ?? menuItems(side.node)[0] ?? side.node;
      first.focus();
    }

    function attachSide(owner, build, label) {
      const more = el("button", {
        type: "button", class: "chat-menu-more", tabindex: "-1", "aria-label": label, title: label, "aria-expanded": "false",
      }, "›");
      owner.option.setAttribute("aria-keyshortcuts", "ArrowRight");
      owner.option.setAttribute("aria-expanded", "false");
      const open = (focus) => openSide(owner, build, focus);
      more.addEventListener("click", () => open(true));
      // Hover and focus preview the panel beside the popup; the bottom sheet only drills in on a tap.
      more.addEventListener("pointerenter", () => { if (!isSheet(panel)) open(false); });
      more.addEventListener("focus", () => { if (!isSheet(panel)) open(false); });
      owner.more = more;
      owner.node.append(more);
      openers.set(owner.option, () => open(true));
      previews.set(owner.node, () => open(false));
      return () => open(true);
    }

    /** The menu row, toggle or footer link under the pointer, or null over a heading, the search or a gap. */
    function hoveredRow(target) {
      for (let node = target; node && node !== main; node = node.parentElement) {
        const names = String(node.className ?? "").split(" ");
        // A toggle rebuilds the rows, so a panel opened from one of them has to close first.
        if (["chat-menu-row", "chat-menu-footer", "chat-menu-fold", "chat-menu-older"].some((name) => names.includes(name))) return node;
      }
      return null;
    }

    // Resting on a row with a panel opens it after a short pause; once one is open, the pointer moves it at once.
    main.addEventListener("pointerover", (event) => {
      if (side?.drill || isSheet(panel)) return;
      const hovered = hoveredRow(event.target);
      if (hovered === side?.row.node) return;
      cancelIntent();
      const preview = hovered && previews.get(hovered);
      if (side) {
        if (!hovered) return;
        if (preview) preview();
        else closeSide();
      } else if (preview) {
        intentTimer = setTimeout(() => {
          intentTimer = null;
          if (panel.isConnected) preview();
        }, HOVER_INTENT_MS);
      }
    });
    panel.addEventListener("pointerenter", cancelLeave);
    panel.addEventListener("pointerleave", () => {
      cancelIntent();
      if (!side || side.drill) return;
      cancelLeave();
      leaveTimer = setTimeout(() => {
        leaveTimer = null;
        if (side && !side.node.contains(document.activeElement)) closeSide();
      }, 200);
    });

    // Typing in the list's search rebuilds its rows, so a panel opened from one of them closes.
    main.addEventListener("input", () => closeSide());
    panel.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation?.();
        if (side) closeSide(true);
        else close();
      }
    }, true);
    panel.addEventListener("keydown", (event) => {
      const inSide = Boolean(side?.node.contains(event.target));
      const typing = event.target?.tagName === "INPUT";
      if (event.key === "ArrowRight" && !typing && openers.has(event.target)) {
        event.preventDefault();
        openers.get(event.target)();
        return;
      }
      if (event.key === "ArrowLeft" && inSide && !typing) {
        event.preventDefault();
        closeSide(true);
        return;
      }
      if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
      const items = menuItems(inSide ? side.node : main);
      if (!items.length) return;
      event.preventDefault();
      const current = items.indexOf(document.activeElement);
      const forward = event.key === "ArrowDown";
      const index = current < 0 ? (forward ? 0 : items.length - 1) : current + (forward ? 1 : -1);
      items[(index + items.length) % items.length].focus();
    });
    return { attachSide, closeSide, syncSide };
  }

  function toggle(key, chip, slot) {
    const wasOpen = active?.chip === chip;
    close();
    if (wasOpen) return;

    const apply = (choose, value) => {
      const next = choose(chat.selection, chat.catalog, value);
      close();
      return onChange(next);
    };
    const main = el("div", { class: "chat-selection-main" });
    const panel = el("div", { class: `chat-selection-popup chat-selection-popup--${key}`, role: "dialog", "aria-label": TITLES[key], tabindex: "-1" }, main);
    const { attachSide, closeSide, syncSide } = sidePanels(panel, main);
    const { initialFocus, placement, content, reveal } = PICKERS[key](chat, { apply, attachSide, closeSide, close }, folderCache);
    main.append(...[content].flat().filter(Boolean));
    panel.addEventListener("focusout", (event) => {
      if (active?.panel === panel && event.relatedTarget && !slot.contains(event.relatedTarget)) dismiss();
    });
    slot.append(panel);
    active = { placement, chip, panel, slot, closeSide, syncSide };
    positionPopup();
    reveal?.();
    document.addEventListener("pointerdown", onOutsidePointer, true);
    globalThis.addEventListener?.("resize", onResize);
    globalThis.addEventListener?.("scroll", onPageScroll);
    chip.setAttribute("aria-expanded", "true");
    onPopup(true);
    const enabled = menuItems(main);
    const first = initialFocus ? openingFocus(initialFocus, panel)
      : enabled.find((item) => item.getAttribute("aria-checked") === "true") ?? enabled[0] ?? panel;
    first.focus();
  }

  for (const key of Object.keys(TITLES)) {
    const picker = PICKERS[key];
    const chip = el("button", {
      class: "chat-selection-chip", type: "button", "data-selection": key,
      "aria-haspopup": picker ? "dialog" : null, "aria-expanded": picker ? "false" : null,
      disabled: !picker,
    });
    const slot = el("div", { class: "chat-selection-slot" }, chip);
    if (picker) {
      chip.addEventListener("click", () => toggle(key, chip, slot));
      chip.addEventListener("keydown", (event) => {
        if (event.key === "Escape" && active?.chip === chip) {
          event.preventDefault();
          close();
        }
      });
    }
    chips[key] = chip;
    slots[key] = slot;
  }
  // The strip above the text never wraps (it scrolls sideways when full); Send closes the row below it.
  top.append(slots.folder, slots.worktree, aliasTag, slots.toolset);
  row.append(attach, slots.model, slots.approval, meter, send);
  chat.closeSelectionPopup = close;
  chat.syncSelectionRow = () => {
    close();
    // Once the catalog is in, forget efforts and connections of models it no longer lists.
    if (!pruned && !chat.loadingSelection && chat.catalog.models?.length) {
      pruned = true;
      // Models the CLI no longer offers keep their remembered effort and connection: a saved chat may still use them.
      const refs = catalogRefs(chat.catalog);
      chat.modelEfforts.prune(refs);
      chat.modelConnections.prune(refs);
    }
    const { alias, mode } = chat.selection;
    aliasTag.hidden = !alias;
    aliasLabel.textContent = alias ? alias + (mode === "compose" ? " (changed)" : "") : "";
    chips.approval.classList.toggle("chat-approval-full", chat.selection.approval === "full");
    const labels = chipLabels(chat.selection, chat.catalog);
    const use = workspaceOf(chat.selection, chat.catalog);
    // What the folder means for the chosen model (note, and the consent for one that may train) shows in the strip above the composer.
    chat.sendNotice.setFolder({
      consentable: use.consentable, consent: use.consent, note: use.note,
      onChange: (checked) => onChange(chooseTrainingWorkspace(chat.selection, chat.catalog, checked)),
    });
    if (chat.defaultAliasProblem) labels.model = "Choose model";
    chat.syncHeaderModel?.();
    const noPlace = !chat.selection.place;
    const folderText = labels.folderChip;
    const repository = chat.selection.place && !labels.worktree && labels.folder !== "No folder"
      ? repositoryKey(chat.selection.place, labels.folder) : null;
    const settled = chat.loadingSelection ? null : repository;
    const arrived = settled !== shownRepository;
    shownRepository = settled;
    if (settled && arrived) findWorktrees(settled, chat.selection.place, labels.folder);
    const worktreeShown = Boolean(labels.worktree) || folderCache.repositories.get(repository) === true;
    // Hiding the focused chip would drop the focus to the page: it moves to a chip that stays.
    const focusLeaves = !worktreeShown && document.activeElement === chips.worktree;
    slots.worktree.hidden = !worktreeShown;
    for (const [key, chip] of Object.entries(chips)) {
      // A folder the model would not get cannot be chosen on the Host: the chip says No folder and waits for the consent.
      const folderChoice = key === "folder" || key === "worktree";
      const locked = folderChoice ? use.locked : null;
      chip.disabled = Boolean(chat.loadingSelection || !PICKERS[key] || locked);
      // Outside every worktree the worktree chip names the choice it offers.
      const noWorktree = key === "worktree" && !labels.worktree;
      const label = key === "folder" ? folderText : noWorktree ? "Worktrees" : labels[key];
      const billing = key === "model" ? labels.billing : null;
      const short = key === "approval" ? approvalShortLabel(chat.selection.approval ?? chat.catalog?.default_preset, label) : null;
      chip.replaceChildren(...[
        CHIP_ICONS[key] && icon(CHIP_ICONS[key], { size: 14 }),
        el("span", { class: `chat-chip-label${short ? " chat-chip-full" : ""}` }, label),
        // A phone shows this one-word form instead (chat.css); it inherits the chip's font size.
        short && el("span", { class: "chat-chip-label chat-chip-short", "aria-hidden": "true" }, short),
        billing && el("span", { class: "chat-chip-note" }, `· ${billing}`),
        key === "model" && labels.modelWarning && el("span", { class: "chat-chip-note" }, "· not offered"),
        icon("chevron-down", { size: 14 }),
      ].filter(Boolean));
      const full = noWorktree ? "none" : billing ? `${labels[key]} · ${billing}` : labels[key];
      chip.setAttribute("aria-label", `${TITLES[key]}: ${key === "folder" ? (noPlace ? "none" : `${labels.folder} · ${labels.place}`) : full}`);
      const warning = key === "model" ? labels.modelWarning : null;
      const hint = noWorktree ? "Choose a git worktree of this repository"
        : key === "worktree" ? `Git worktree: ${labels.folder}`
        : key === "folder" && noPlace ? "Choose a folder to work in" : warning ? `${full} · ${warning}` : full;
      chip.setAttribute("title", locked ?? hint);
      chip.classList.toggle("is-not-offered", Boolean(warning));
      // An alias fixes the model, toolset and approval: those chips step back while it holds.
      chip.classList.toggle("is-from-alias", mode === "alias" && !folderChoice);
    }
    if (focusLeaves) [chips.folder, chips.model].find((chip) => !chip.disabled)?.focus();
    syncOverflow();
  };
  /**
   * Asks each time a folder comes up until worktrees are found: one may be added meanwhile, or its Child come back.
   * A late answer only reveals the chip, leaving popups and focus as they are.
   */
  function findWorktrees(repository, place, folder) {
    if (folderCache.repositories.get(repository)) return;
    void hasWorktrees(folderCache.recentFolders, place, folder).then((found) => {
      if (!found) return;
      folderCache.repositories.set(repository, true);
      if (shownRepository !== repository) return;
      slots.worktree.hidden = false;
      syncOverflow();
      // The toolset chip moved aside: its open popup follows it.
      if (active?.slot === slots.toolset) onResize();
    });
  }
  // The strip fades at its right edge only while chips wait off screen.
  function syncOverflow() {
    const more = top.scrollWidth > top.clientWidth + 1 && top.scrollLeft + top.clientWidth < top.scrollWidth - 1;
    if (more) top.setAttribute("data-overflow", "");
    else top.removeAttribute("data-overflow");
  }
  top.addEventListener("scroll", syncOverflow);
  if (typeof ResizeObserver === "function") new ResizeObserver(syncOverflow).observe(top);
  return { top, row };
}
