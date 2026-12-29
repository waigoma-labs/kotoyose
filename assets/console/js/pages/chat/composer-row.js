// 入力欄の選択チップとポップオーバー。
import { folderPicker } from "./folder-picker.js";
import { hasWorktrees, repositoryKey, worktreePicker } from "./worktree-picker.js";
import { modelConnectionMemory, modelEffortMemory, modelGroupMemory } from "./selection/model-efforts.js";
import { menuFooter, menuGroup, menuRow } from "./selection-menu.js";
import { modelMenu } from "./model-menu.js";
import { workingWorktree } from "./worktree-activity.js";
import { mountQuotaMeter } from "./quota-meter.js";
import { worktreeOf } from "./selection/folder-model.js";
import { selectionPopups } from "./selection-popup.js";
import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { catalogRefs } from "../../core/model-catalog.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { effortLabel } from "../../components/model-label.js";
import {
  AUTO_HINT, AUTO_PRESET, AUTO_UNSUPPORTED, autoSupported, chooseTrainingWorkspace, workspaceOf, clearAlias, allowedPresets, approvalShortLabel, chipLabels, chooseAlias, chooseApproval, chooseModel, chooseModelConnection, chooseModelEffort,
  chooseToolset, connectionsAt, effectiveConnection, effortStepsFor, modelGroups, savedGroups,
} from "./selection/selection-model.js";

/** The saved aliases' key in the group memory; not a provider id, so the two never meet. */
const SAVED_GROUP = "@saved";
const TITLES = { folder: t("Folder"), worktree: t("Worktree"), toolset: t("Toolset"), model: t("Model"), approval: t("Approval") };
const FLAT_ALIAS_NOTE = t("Changing a part starts from the model only; this alias's own prompts and tools are not carried over.");

function modelPicker(chat, ui) {
  const { selection, catalog } = chat;
  const effortOf = (ref) => {
    const effort = ref === selection.model ? selection.effort : chat.modelEfforts.get(ref);
    return effortStepsFor(catalog, ref).includes(effort) ? effort : null;
  };
  const connectionOf = (ref) => effectiveConnection({
    mode: "compose", model: ref, place: selection.place,
    connection: ref === selection.model ? selection.connection : chat.modelConnections.get(ref),
  }, catalog)?.name ?? null;
  // Picking a model (or a model's effort) here is what counts as using that effort.
  const pick = (choose) => ui.apply((sel, all) => {
    const next = choose(sel, all);
    if (next.model && effortStepsFor(all, next.model).length) chat.modelEfforts.remember(next.model, next.effort);
    return next;
  });

  const settings = (ref) => {
    const steps = effortStepsFor(catalog, ref);
    return {
      efforts: steps.length ? [null, ...steps] : [],
      effort: effortOf(ref),
      // Efforts are remembered on every pick; a connection only when chosen here.
      onEffort: (value) => pick((sel, all) => chooseModelEffort(sel, all, ref, value, chat.modelConnections.get(ref))),
      connections: connectionsAt(catalog, ref, selection.place),
      connection: connectionOf(ref),
      onConnection: (value) => {
        chat.modelConnections.remember(ref, value);
        pick((sel, all) => chooseModelConnection(sel, all, ref, value, chat.modelEfforts.get(ref)));
      },
    };
  };

  /** The saved aliases, folded like a provider and grouped by their tags. */
  function savedGroup(matches, group) {
    const tagged = savedGroups(catalog, chat.tags);
    const aliasRows = (items, tag) => items.filter(({ name }) => matches(name, tag)).map(({ name }) => menuRow({
      label: name, checked: selection.mode === "alias" && selection.alias === name,
      onSelect: () => ui.apply(chooseAlias, name),
    }).node);
    // Sub headings only say something when there is more than one tag.
    const saved = tagged.length === 1 ? aliasRows(tagged[0].items, tagged[0].tag)
      : tagged.map(({ tag, items }) => menuGroup(tag, aliasRows(items, tag), { sub: true }));
    return [group({
      id: SAVED_GROUP, title: t("Saved"), rows: () => saved, openByDefault: true,
      count: tagged.reduce((sum, { tag, items }) => sum + items.filter(({ name }) => matches(name, tag)).length, 0),
      current: selection.mode === "alias" ? selection.alias : null,
    })];
  }
  const flatAlias = selection.mode === "alias" && catalog.aliases?.some(({ name, form }) => name === selection.alias && form === "flat");
  return modelMenu(ui, {
    groups: () => modelGroups(catalog, selection.place),
    memory: chat.modelGroups,
    isCurrent: ({ name }) => selection.mode !== "alias" && selection.model === name,
    describe: ({ name, reason }) => {
      const effort = effortOf(name);
      return { detail: reason ?? (effort && effortLabel(effort)), title: reason ?? name };
    },
    settings,
    onSelect: (name) => pick((sel, all) => chooseModel(sel, all, name, chat.modelEfforts.get(name), chat.modelConnections.get(name))),
    trailing: savedGroup,
    above: flatAlias && el("p", { class: "chat-menu-note", title: FLAT_ALIAS_NOTE }, t("Editing drops this alias's prompts and tools.")),
  });
}

function radioPicker(title, rows) {
  return { content: el("div", { class: "chat-menu-list", role: "radiogroup", "aria-label": title }, rows.map((row) => row.node)) };
}

const PICKERS = {
  model: modelPicker,
  toolset({ catalog, selection }, ui) {
    const { content } = radioPicker(TITLES.toolset, [
      menuRow({ label: t("No toolset"), checked: !selection.toolset, onSelect: () => ui.apply(chooseToolset, null) }),
      ...(catalog.toolsets ?? []).map(({ name, description }) => menuRow({
        label: name, title: description, checked: selection.toolset === name, onSelect: () => ui.apply(chooseToolset, name),
      }))]);
    return { content: [
      catalog.toolsets?.length ? null : el("p", { class: "chat-menu-note" }, t("A toolset gives the agent your prompts, skills and MCP tools.")),
      content,
      menuFooter({ label: t("+ New toolset"), href: "#/toolsets/new", onSelect: () => ui.close() }),
    ] };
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

/** Leading icon of each chip; the model chip has none. */
const CHIP_ICONS = { folder: "folder", worktree: "branch", toolset: "wrench", approval: "shield" };

/**
 * The composer's selection controls. `top` (folder, alias, toolset) sits above the text and `row` (+, model, quota, approval,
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
    type: "button", class: "chat-attach-remove", "aria-label": t("Remove alias"), title: t("Remove alias"),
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
  let pruned = false;
  const popups = selectionPopups({ onToggle: onPopup, bounds: () => row.closest(".chat-stage") });
  /** The `repositoryKey` of the current folder when it is outside every worktree; a late answer is for this one only. */
  let shownRepository = null;
  let turnSummaries = [];
  /** The worktree the agent works in while the conversation's folder is outside every worktree: `{ name, dir }` or null. */
  const workingIn = (labels) => chat.selection.place && !labels.worktree && labels.folder !== t("No folder")
    ? worktreeOf(workingWorktree(turnSummaries, labels.folder)) : null;

  const apply = (choose, value) => {
    const next = choose(chat.selection, chat.catalog, value);
    popups.close();
    return onChange(next);
  };

  for (const key of Object.keys(TITLES)) {
    const picker = PICKERS[key];
    const chip = el("button", {
      class: "chat-selection-chip", type: "button", "data-selection": key,
      "aria-haspopup": picker ? "dialog" : null, "aria-expanded": picker ? "false" : null,
      disabled: !picker,
    });
    const slot = el("div", { class: "chat-selection-slot" }, chip);
    if (picker) {
      popups.bind(chip, slot, () => ({ name: key, label: TITLES[key], build: (ui) => picker(chat, { ...ui, apply }, folderCache) }));
    }
    chips[key] = chip;
    slots[key] = slot;
  }
  // The strip above the text never wraps (it scrolls sideways when full); Send closes the row below it.
  top.append(slots.folder, slots.worktree, aliasTag, slots.toolset);
  const quota = mountQuotaMeter(chat, popups);
  chat.syncQuota = quota.sync;
  row.append(attach, slots.model, quota.node, slots.approval, meter, send);
  chat.closeSelectionPopup = popups.close;
  /** Called on every change of the turns: only another worktree redraws the chips, and an open popup waits for its end. */
  chat.syncWorkingWorktree = (summaries) => {
    turnSummaries = summaries ?? [];
    if (popups.openSlot()) return;
    const working = workingIn(chipLabels(chat.selection, chat.catalog))?.dir ?? null;
    if (working !== chat.workingWorktree) chat.syncSelectionRow();
  };
  chat.syncSelectionRow = () => {
    popups.close();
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
    aliasLabel.textContent = alias ? alias + (mode === "compose" ? t(" (changed)") : "") : "";
    chips.approval.classList.toggle("chat-approval-full", chat.selection.approval === "full");
    const labels = chipLabels(chat.selection, chat.catalog);
    const use = workspaceOf(chat.selection, chat.catalog);
    // What the folder means for the chosen model (note, and the consent for one that may train) shows in the strip above the composer.
    chat.sendNotice.setFolder({
      consentable: use.consentable, consent: use.consent, note: use.note,
      onChange: (checked) => onChange(chooseTrainingWorkspace(chat.selection, chat.catalog, checked)),
    });
    if (chat.defaultAliasProblem) labels.model = t("Choose model");
    chat.syncHeaderModel?.();
    const noPlace = !chat.selection.place;
    const folderText = labels.folderChip;
    const repository = chat.selection.place && !labels.worktree && labels.folder !== t("No folder")
      ? repositoryKey(chat.selection.place, labels.folder) : null;
    const settled = chat.loadingSelection ? null : repository;
    const arrived = settled !== shownRepository;
    shownRepository = settled;
    if (settled && arrived) findWorktrees(settled, chat.selection.place, labels.folder);
    const working = workingIn(labels);
    chat.workingWorktree = working?.dir ?? null;
    const worktreeShown = Boolean(labels.worktree || working) || folderCache.repositories.get(repository) === true;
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
      const label = key === "folder" ? folderText : noWorktree ? working?.name ?? t("Worktrees") : labels[key];
      const billing = key === "model" ? labels.billing : null;
      const short = key === "approval" ? approvalShortLabel(chat.selection.approval ?? chat.catalog?.default_preset, label) : null;
      chip.replaceChildren(...[
        CHIP_ICONS[key] && icon(CHIP_ICONS[key], { size: 14 }),
        el("span", { class: `chat-chip-label${short ? " chat-chip-full" : ""}` }, label),
        // A phone shows this one-word form instead (chat.css); it inherits the chip's font size.
        short && el("span", { class: "chat-chip-label chat-chip-short", "aria-hidden": "true" }, short),
        billing && el("span", { class: "chat-chip-note" }, `· ${billing}`),
        key === "model" && labels.modelWarning && el("span", { class: "chat-chip-note" }, t("· not offered")),
        icon("chevron-down", { size: 14 }),
      ].filter(Boolean));
      const full = noWorktree ? working ? t`agent works in ${working.name}` : t("none") : billing ? `${labels[key]} · ${billing}` : labels[key];
      chip.setAttribute("aria-label", `${TITLES[key]}: ${key === "folder" ? (noPlace ? t("none") : `${labels.folder} · ${labels.place}`) : full}`);
      const warning = key === "model" ? labels.modelWarning : null;
      const hint = noWorktree && working
        ? t`The agent is working in ${working.dir}. The next message still starts in ${labels.folder}; choose the worktree to start there.`
        : noWorktree ? t("Choose a git worktree of this repository")
        : key === "worktree" ? t`Git worktree: ${labels.folder}`
        : key === "folder" && noPlace ? t("Choose a folder to work in") : warning ? `${full} · ${warning}` : full;
      chip.setAttribute("title", locked ?? hint);
      chip.classList.toggle("is-not-offered", Boolean(warning));
      if (key === "worktree") chip.classList.toggle("is-working-in", Boolean(working));
      // An alias fixes the model, toolset and approval: those chips step back while it holds.
      chip.classList.toggle("is-from-alias", mode === "alias" && !folderChoice);
    }
    quota.sync();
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
      if (popups.openSlot() === slots.toolset) popups.reposition();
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
  return { top, row, teardown: quota.teardown };
}
