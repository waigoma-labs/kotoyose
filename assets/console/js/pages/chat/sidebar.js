import { api } from "../../core/api.js";
import { dot } from "../../components/badge.js";
import { icon } from "../../components/icons.js";
import { el, preservingFocus } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { emptyState, errorLine } from "../../components/states.js";
import { count, timeLabel } from "../../core/format.js";
import { chatHash, enc, replaceChatHash } from "./helpers.js";
import { mergeProvisionalSessions, sidebarLiveStatuses } from "./session-events.js";
import {
  CONSOLE_OWNER, displayTitle, filterSessions, historyRangeText, HISTORY_KIND, HISTORY_SOURCE, shortAge,
  SOURCE_LABELS, sourceBadge,
} from "./history-model.js";
import {
  loadCollapsedProjects, loadDefaultAlias, loadHistoryKind, loadHistoryRules, loadHistorySource, loadSendKey, saveDefaultAlias,
  saveCollapsedProjects, saveHistoryKind, saveHistoryRules, saveHistorySource, saveSendKey,
} from "./chat-preferences.js";
import { openChatPreferencesDialog } from "./chat-preferences-dialog.js";
import { createFilterMenu } from "./filter-menu.js";
import { panelBadge } from "./agents-model.js";
import { conversationMarks, rowState } from "./conversation-marks.js";
import { turnStore } from "./turn-store.js";

import {
  applyOrder, collapseKey, groupSessions, PROJECT_SESSIONS_SHOWN, PROJECT_SESSIONS_STEP, projectSelection, reorderNames,
  shownSessionCount, withProjectRows,
} from "./projects-model.js";
import { createProjectDrag } from "./project-drag.js";
import { openSessionContextMenu } from "./session-context-menu.js";
import { absoluteChatUrl, sessionMenuGroups } from "./session-context-menu-model.js";
import { forkConversation } from "./rewind.js";
import { confirmDialog } from "../../components/confirm.js";
import { promptDialog } from "../../components/prompt-dialog.js";
import { writeClipboard } from "../../core/clipboard.js";
import { openMoveProjectDialog, openProjectDialog } from "./project-dialog.js";

import { createSidebarDrawer } from "./sidebar-drawer.js";
import { draftKey, setActiveDraftKey } from "./draft-store.js";

const SESSION_LIMIT = 50;
// The newest chats of each project come with the first page, so that a burst of other chats cannot empty the projects.
const PER_PROJECT = 50;
const SESSION_PAGE_MAX = 200;
const SEARCH_DEBOUNCE_MS = 200;
const KIND_LABELS = [
  [HISTORY_KIND.MINE, t("Mine")], [HISTORY_KIND.AUTO, t("Automated")], [HISTORY_KIND.ALL, t("All")],
];
const SOURCE_CHOICES = [
  [HISTORY_SOURCE.ALL, t("All")],
  ...[HISTORY_SOURCE.KOTOYOSE, HISTORY_SOURCE.CLAUDE, HISTORY_SOURCE.CODEX, HISTORY_SOURCE.CURSOR, HISTORY_SOURCE.GROK]
    .map((source) => [source, SOURCE_LABELS[source]]),
];
let sidebarQuery = "";
let cachedSessions = [];
let cachedSessionsTotal = 0;
let cachedProjectRows = [];
// Query, kind, source and rules the cached list was loaded with: the server filters, so all four decide reuse.
let cachedSidebarKey = "";
let cachedSidebarScrollTop = 0;
// The project list survives remounts too: opening another chat redraws the page, and starting from an empty list
// would draw every row ungrouped until the projects arrived again (the list visibly jumps on each click).
let cachedProjects = [];
// The marks of background agents and commands survive remounts for the same reason: they come from a poll that starts
// only after the conversation has loaded, and a chat with work under way must not look idle until then.
let cachedAgentSummaries = {};
// Whether the projects ever loaded in this page session: New project then starts enabled instead of blinking from dim.
let projectsLoaded = false;
// How many extra chats each project shows after Show more (by collapse key); kept across redraws, not reloads.
const projectExtraShown = new Map();
// Test-only: the query and list cache survive remounts on purpose, so tests drop them between cases.
export function _resetForTest() {
  sidebarQuery = "";
  cachedSessions = [];
  cachedSessionsTotal = 0;
  cachedProjectRows = [];
  cachedSidebarKey = "";
  cachedSidebarScrollTop = 0;
  cachedProjects = [];
  cachedAgentSummaries = {};
  projectsLoaded = false;
}

/** The last known background work of a conversation (null: none, or not asked yet). */
export const lastAgentSummary = (key) => (key ? cachedAgentSummaries[key] ?? null : null);

function chatHref(session) {
  const key = session.conversation_key || "";
  if (!session.provider && !session.runtime_session_id) return chatHash(key);
  return `${chatHash(key)}/${enc(session.provider || "~")}/${enc(session.runtime_session_id || "~")}`;
}

/**
 * 行の左の字下げに出す印。turn の状態 (`turn` は印を出す状態の定義、無ければ null) と、裏で動く子とコマンドの数を 1 つにまとめる。
 * 出すものが無ければ null。意味は title と読み上げ用の文 (`text`) に残す (色だけに頼らない)。
 */
function sessionMark(turn, agentSummary) {
  const agents = agentSummary ? panelBadge(agentSummary) : null;
  const count = agents?.count ?? 0;
  if (!turn && !count) return null;
  const waiting = count > 0 && agents.tone === "attention";
  const tone = waiting || turn?.tone === "warning" ? "warning" : turn?.tone ?? "ring-positive";
  const parts = [
    turn?.label,
    agents?.agents ? t`${agents.agents} background ${agents.agents === 1 ? "agent" : "agents"} ${waiting ? t("awaiting approval") : t("running")}` : null,
    agents?.commands ? t`${agents.commands} background ${agents.commands === 1 ? "command" : "commands"} running` : null,
  ].filter(Boolean);
  const node = el("span", {
    class: `chat-session-mark${tone === "warning" ? " is-warning" : ""}`, title: parts.join(" · "), "aria-hidden": "true",
  }, dot(tone), count ? el("span", { class: "chat-session-count" }, count > 9 ? "9+" : String(count)) : null);
  return { node, text: parts.join(", ") };
}

export function mountSidebar(chat) {
  let projects = cachedProjects;
  let closeDialog;
  let openMenu = null;
  let projectWritePending = false;
  const projectStatus = el("p", { class: "hint chat-project-status", role: "status" });
  const drawer = createSidebarDrawer();

  function updateProject(project) {
    if (!chat.isAlive()) return;
    projects = cachedProjects = [...projects.filter(({ name }) => name !== project.name), project];
    chat.renderSessionList();
  }

  function editProject(project, trigger, onSaved) {
    closeDialog?.();
    closeDialog = openProjectDialog(chat.main, {
      catalog: chat.catalog, projects, project, trigger, onSave: (saved) => { updateProject(saved); onSaved?.(saved); },
    });
  }

  async function putProject(project, changes) {
    const { name, ...fields } = project;
    const result = await api.putProject(name, { ...fields, ...changes });
    updateProject(result.project);
  }

  // 並びを楽観反映して保存する。失敗したら元に戻して投げ直す。
  async function saveOrder(names) {
    const before = projects;
    projects = cachedProjects = applyOrder(projects, names);
    if (chat.isAlive()) chat.renderSessionList();
    try {
      const result = await api.reorderProjects(names);
      if (result?.projects) projects = cachedProjects = result.projects;
    } catch (error) {
      // 失敗時は、その間の他の変更を巻き戻さないようサーバーの現状を取り直す (取れなければ保存しておいた元の並び)。
      try {
        const fresh = await api.projects();
        projects = cachedProjects = fresh?.projects ?? before;
      } catch {
        projects = cachedProjects = before;
      }
      throw error;
    } finally {
      if (chat.isAlive()) chat.renderSessionList();
    }
  }

  // ドラッグの結果。書き込み中の落とし込みは無視し、失敗は projectStatus に出す。
  async function dropOrder(names) {
    if (projectWritePending) return;
    projectWritePending = true;
    projectStatus.textContent = "";
    try { await saveOrder(names); }
    catch (err) { if (chat.isAlive()) projectStatus.textContent = err.message; }
    finally { projectWritePending = false; }
  }

  function newProjectChat(project) {
    drawer.close();
    if (location.hash !== chatHash()) replaceChatHash();
    chat.resetToNewChat(projectSelection(project));
  }

  // 折りたたみはブラウザごとに保存する (プロジェクト名、"No project" は予約トークン)。
  const collapsed = loadCollapsedProjects();
  let sectionIds = 0;

  function section(group, scope, renderSession) {
    const { project, title, subtitle } = group;
    const { pinned, names, id: sectionId } = scope;
    const heading = [title, subtitle].filter(Boolean).join(" · ");
    const index = project ? names.indexOf(project.name) : -1;
    const actions = project && el("details", { class: "chat-project-menu" });
    const trigger = actions && el("summary", { "aria-label": t`Actions for ${title}`, "data-project": project.name }, "⋯");
    if (actions) {
      const action = (label, run, disabled = false) => el("button", {
        class: "chat-selection-option", type: "button", disabled,
        onclick: async () => {
          if (projectWritePending) return;
          projectWritePending = true;
          actions.open = false;
          trigger.focus();
          projectStatus.textContent = "";
          try { await run(); }
          catch (err) { projectStatus.textContent = err.message; }
          finally { projectWritePending = false; }
        },
      }, label);
      trigger.addEventListener("click", () => {
        if (openMenu !== actions) {
          if (openMenu) openMenu.open = false;
          openMenu = actions;
        }
      });
      actions.addEventListener("keydown", (event) => {
        if (event.key !== "Escape" || !actions.open) return;
        event.preventDefault();
        actions.open = false;
        trigger.focus();
      });
      actions.append(trigger, el("div", { class: "chat-project-menu-items" },
        action(t("Edit"), () => editProject(project, trigger)),
        action(project.pinned ? t("Unpin") : t("Pin"), () => putProject(project, {
          pinned: !project.pinned,
          ...(!project.pinned && { position: Math.max(-1, ...pinned.map((p) => p.position ?? 0)) + 1 }),
        })),
        action(t("Move up"), () => saveOrder(reorderNames(names, index, index - 1)), index <= 0),
        action(t("Move down"), () => saveOrder(reorderNames(names, index, index + 1)), index < 0 || index >= names.length - 1)));
    }
    const key = collapseKey(project);
    const listId = `chat-project-sessions-${++sectionIds}`;
    // Five chats per project at first; Show more adds a step (the open chat is always in view). No project is not
    // cut: it already pages with the list's own Show more, and two of them in a row would be confusing.
    const extra = projectExtraShown.get(key) ?? 0;
    const count = project
      ? shownSessionCount(group.sessions.length, extra, group.sessions.findIndex((item) => isOpenRow(item)))
      : group.sessions.length;
    const hiddenCount = group.sessions.length - count;
    const more = hiddenCount > 0 && el("button", {
      type: "button", class: "chat-project-more",
      onclick: () => {
        projectExtraShown.set(key, count - PROJECT_SESSIONS_SHOWN + PROJECT_SESSIONS_STEP);
        chat.renderSessionList();
      },
    }, t`Show more (${hiddenCount})`);
    const sessionList = el("div", { class: "chat-project-sessions", id: listId, hidden: collapsed.has(key) },
      group.sessions.slice(0, count).map(renderSession), more);
    const groupNode = el("section", {
      class: "chat-project-group", "aria-label": heading,
      "data-project-group": project?.name, "data-drag-section": project ? sectionId : null,
    });
    // 開閉はその場で切り替える (一覧を作り直さない)。
    const toggle = el("button", {
      class: "chat-project-toggle", type: "button", "aria-expanded": String(!collapsed.has(key)), "aria-controls": listId,
      onclick: () => {
        const open = toggle.getAttribute("aria-expanded") !== "true";
        if (open) collapsed.delete(key);
        else collapsed.add(key);
        saveCollapsedProjects(collapsed);
        toggle.setAttribute("aria-expanded", String(open));
        sessionList.hidden = !open;
      },
    },
    el("span", { class: "chat-project-chevron" }, icon("chevron-right", { size: 14 })),
    project && el("span", { class: "chat-project-folder" }, icon("folder", { size: 14 })),
    el("span", { class: "chat-project-name" }, title));
    groupNode.append(
      // One line: the place and folder are in the hover title, not a second line.
      el("div", { class: "chat-project-head", title: subtitle || null },
        el("h3", { class: "chat-project-title" }, toggle),
        el("div", { class: "chat-project-tools" },
          project && el("button", {
            class: "chat-project-add", type: "button", "aria-label": t`New chat in ${title}`,
            onclick: () => newProjectChat(project),
          }, "+"), actions)),
      sessionList);
    return groupNode;
  }

  let loadingMore = false;
  // Until the first list response (or failure) lands, an empty list is "not known yet", not "no conversations".
  let listKnown = false;
  let sessionsTotal = 0;
  let sessions = [];
  // Chats in a project that may lie beyond the loaded page; `sessions` alone decides paging and the range.
  let projectRows = [];
  const listedRows = () => withProjectRows(sessions, projectRows);
  let agentSummaries = cachedAgentSummaries;
  let sidebarFetchSeq = 0;
  let historyKind = loadHistoryKind();
  let historySource = loadHistorySource();
  let historyRules = loadHistoryRules();
  // True while a first-page load for a changed filter is pending: the list shows a loading state, not the old view.
  let reloading = false;
  // The kind/source/rules the rows in `sessions` were loaded for (the search text may differ without a swap).
  let loadedView = "";
  let resetScroll = false;
  // A reload for a changed view failed: say so instead of showing the old view's rows under the new filter.
  let loadFailed = false;
  let preferencesSeq = 0;
  let searchTimer = null;

  function agentBadgesEqual(a, b) {
    const keysA = Object.keys(a || {}).filter((k) => panelBadge(a[k]).count > 0);
    const keysB = Object.keys(b || {}).filter((k) => panelBadge(b[k]).count > 0);
    if (keysA.length !== keysB.length) return false;
    for (const k of keysA) {
      const ba = panelBadge(a[k]);
      const bb = panelBadge(b[k]);
      if (ba.agents !== bb.agents || ba.commands !== bb.commands || ba.tone !== bb.tone) return false;
    }
    return true;
  }

  function setAgentSummaries(nextSummaries = {}) {
    const next = nextSummaries && typeof nextSummaries === "object" ? nextSummaries : {};
    cachedAgentSummaries = next;
    if (agentBadgesEqual(agentSummaries, next)) return;
    agentSummaries = next;
    if (chat.isAlive()) chat.renderSessionList();
  }
  // ── Left sidebar: sessions list ───────────────────────────────────────
  const searchInput = el("input", {
    class: "input",
    type: "search",
    value: sidebarQuery,
    placeholder: t("Search chats…"),
    "aria-label": t("Search chats"),
  });
  const searchField = el("div", { class: "chat-search-field" },
    el("span", { class: "chat-search-icon" }, icon("search")), searchInput);
  // The kind in view stays visible in the placeholder, since the filter itself is behind an icon.
  function syncPlaceholder() {
    searchInput.setAttribute("placeholder", historyKind === HISTORY_KIND.AUTO ? t("Search automated")
      : historyKind === HISTORY_KIND.ALL ? t("Search all") : t("Search"));
  }
  syncPlaceholder();
  function setKind(kind) {
    if (kind === historyKind) return;
    historyKind = kind;
    saveHistoryKind(kind);
    applyFilter();
  }
  function setSource(source) {
    if (source === historySource) return;
    historySource = source;
    saveHistorySource(source);
    applyFilter();
  }
  // The server filters, so a changed kind or source restarts from the first page (loadSessions drops any
  // response still in flight for the old one).
  function applyFilter() {
    filterMenu.sync();
    syncPlaceholder();
    void chat.loadSessions({ append: false });
  }
  // What the list request carries; rules only matter for Mine/Automated, so All never reloads on a rules change.
  function listOptions() {
    const split = historyKind === HISTORY_KIND.MINE || historyKind === HISTORY_KIND.AUTO;
    return {
      q: sidebarQuery, kind: historyKind, source: historySource,
      autoOwners: split ? historyRules?.autoOwners ?? [] : [],
      autoAliases: split ? historyRules?.autoAliases ?? [] : [],
    };
  }
  const listKey = () => JSON.stringify(listOptions());
  const filterMenu = createFilterMenu({
    kinds: KIND_LABELS, getKind: () => historyKind, setKind,
    sources: SOURCE_CHOICES, getSource: () => historySource, setSource,
    chooseRules: (opener) => openPreferences(opener, { section: "history" }),
  });
  // Under the search while no rules are saved: one dim link row that opens the rules.
  const rulesRow = el("button", {
    type: "button", class: "chat-rules-row", hidden: true,
    onclick: (event) => openPreferences(event?.currentTarget, { section: "history" }),
  }, t("Hide automated runs"));
  const rangeLine = el("p", { class: "chat-history-range", role: "status", hidden: true });
  const listWrap = el("div", { class: "chat-sidebar-list" });

  listWrap.addEventListener("scroll", () => { cachedSidebarScrollTop = listWrap.scrollTop; });

  // ドラッグ中に再描画すると持っているグループが消えるので、終わるまで待つ。
  let renderDeferred = false;
  const projectDrag = createProjectDrag(listWrap, {
    canStart: () => !projectWritePending,
    onReorder: (_section, names) => void dropOrder(names),
    onEnd: () => {
      if (!renderDeferred) return;
      renderDeferred = false;
      if (chat.isAlive()) chat.renderSessionList();
    },
  });

  /** True once the list is read and nothing is in it, whatever the filter. */
  chat.hasNoConversations = () => listKnown && !reloading && !loadFailed && !sessions.length && !sidebarQuery.trim()
    && historyKind !== HISTORY_KIND.AUTO && historySource === HISTORY_SOURCE.ALL && !hasRules()
    && !turnStore.provisionalSessions().length;

  chat.renderSessionList = function() {
    if (projectDrag.active()) {
      renderDeferred = true;
      return;
    }
    const scrollTop = listWrap.scrollTop;
    // Server rows are shown as returned (so total and Show more stay true); only unsaved ones need the local filter.
    const displaySessions = mergeProvisionalSessions(listedRows(), turnStore.provisionalSessions(), sidebarQuery)
      .filter((item) => !item.provisional || filterSessions([item], historyKind, historyRules, historySource).length);
    // Mine without saved rules hides only tool-started imports, so an empty list there still means "none yet".
    const filtered = historyKind === HISTORY_KIND.AUTO || historySource !== HISTORY_SOURCE.ALL
      || (historyKind === HISTORY_KIND.MINE && hasRules());
    const emptyText = sidebarQuery.trim() ? t`No matches for "${sidebarQuery.trim()}".`
      : filtered ? t("No conversations of this kind.") : t("No conversations yet.");
    // A reload for a changed view must not show the old view's rows, empty text, range or Show more.
    if (reloading && listKnown) {
      rangeLine.hidden = true;
      rangeLine.textContent = "";
      listWrap.replaceChildren(el("p", { class: "hint chat-sidebar-loading", role: "status" }, t("Loading…")));
      chat.onSessionsRendered?.();
      return;
    }
    const emptyNode = () => loadFailed ? errorLine(t("Couldn't load conversations.")) : emptyState(emptyText);
    const rangeText = historyRangeText({ loaded: sessions.length, total: sessionsTotal });
    rangeLine.hidden = !rangeText;
    // Rewriting identical text would make the status region announce it again.
    if (rangeLine.textContent !== rangeText) rangeLine.textContent = rangeText;
    rulesRow.hidden = !needsRulesHint();
    if (!displaySessions.length && !projects.length) {
      listWrap.replaceChildren(...(listKnown ? [emptyNode()] : []));
      appendLoadMore();
      listWrap.scrollTop = scrollTop;
      chat.onSessionsRendered?.();
      return;
    }
    const liveStatuses = sidebarLiveStatuses(displaySessions, turnStore.statuses(), (key) => turnStore.get(key));
    const focusedProject = document.activeElement?.getAttribute("data-project");
    preservingFocus(listWrap, () => {
      function renderSession(item) {
        const selected = isOpenRow(item);
        const key = item.conversation_key;
        const { meta, running } = rowState(liveStatuses.get(item), conversationMarks.get(key), {
          record: turnStore.get(key), inView: Boolean(key) && turnStore.visibleConversation() === key,
        });
        const agentSummary = item.conversation_key ? agentSummaries[item.conversation_key] : null;
        const mark = sessionMark(meta, agentSummary);
        const title = displayTitle(item, historyRules);
        const age = shortAge(item.last_seen_at);
        const origin = sourceBadge(item);
        const link = el("a", {
          class: "chat-session-item",
          href: chatHref(item),
          "aria-current": selected ? "true" : null,
          // One line per chat: the model and the full time are one hover away.
          title: [title, item.model, item.last_seen_at && timeLabel(item.last_seen_at)].filter(Boolean).join(" · "),
        },
        el("div", { class: "chat-session-head" },
          mark?.node,
          el("span", { class: item.title ? "chat-session-title" : "chat-session-title mono" }, title),
          origin && el("span", { class: "chat-session-source", title: origin.title }, origin.label),
          mark && el("span", { class: "sr-only" }, ` (${mark.text})`),
          age && el("span", { class: "chat-session-age" }, age)));
        if (item.conversation_key) {
          link.addEventListener("contextmenu", (event) => {
            event.preventDefault();
            openSessionContextMenu(event, link, {
              groups: sessionMenuGroups({
                running, projects, project: item.project, canCreateProject: Boolean(chat.catalog),
              }),
              onAction: (entry) => void runMenuAction(entry, item, link),
            });
          });
        }
        link.addEventListener("click", () => {
          cachedSidebarScrollTop = listWrap.scrollTop;
          drawer.close();
        });
        return link;
      }
      const { pinned: pinnedGroups, unpinned } = groupSessions(displaySessions, projects);
      const pinned = pinnedGroups.map(({ project }) => project);
      // 並べ替えと Move up/down は同じセクションの中だけ。"No project" は含めない。
      const pinnedScope = { id: "pinned", pinned, names: pinned.map(({ name }) => name) };
      const othersScope = { id: "others", pinned, names: unpinned.flatMap(({ project }) => project ? [project.name] : []) };
      listWrap.replaceChildren(
        ...(pinned.length ? [el("section", { "aria-label": t("Pinned") },
          el("h3", { class: "chat-project-pinned" }, t("Pinned")), pinnedGroups.map((g) => section(g, pinnedScope, renderSession)))] : []),
        ...unpinned.map((g) => section(g, othersScope, renderSession)),
      );
    });
    if (focusedProject) {
      Array.from(listWrap.querySelectorAll("summary"))
        .find((node) => node.getAttribute("data-project") === focusedProject)?.focus();
    }
    if (!displaySessions.length && listKnown) listWrap.append(emptyNode());
    appendLoadMore();
    listWrap.scrollTop = scrollTop;
    chat.onSessionsRendered?.();
  };

  // Without saved rules every automated run lands in Mine, so point at Preferences once owners show up.
  function hasRules() {
    return Boolean(historyRules?.autoOwners?.length || historyRules?.autoAliases?.length);
  }
  function needsRulesHint() {
    if (hasRules()) return false;
    return sessions.some((item) => Array.isArray(item.owners) && item.owners.some((owner) => owner !== CONSOLE_OWNER));
  }

  function appendLoadMore() {
    if (sessions.length >= sessionsTotal || reloading) return;
    const remaining = count(sessionsTotal - sessions.length);
    const btn = el("button", { type: "button", class: "btn btn-sm chat-sidebar-more", disabled: loadingMore },
      loadingMore ? t("Loading…") : t("Show more"));
    // The range line is hidden in both views; its text rides on the button.
    if (rangeLine.textContent) btn.setAttribute("title", t`${rangeLine.textContent} · ${remaining} more`);
    btn.addEventListener("click", () => chat.loadSessions({ append: true }));
    listWrap.append(el("div", { class: "chat-sidebar-more-row" }, btn));
  }

  // Header title for the focus view: the same name the list row shows for this conversation.
  chat.focusTitle = () => {
    const key = chat.conversationKey;
    const item = listedRows().find((row) => row.conversation_key === key);
    return displayTitle({
      ...item, conversation_key: key,
      title: chat.sessionTitle || item?.title, custom_title: chat.sessionCustomTitle || item?.custom_title,
      auto_title: chat.sessionAutoTitle || item?.auto_title,
    }, historyRules);
  };

  // The server caps one page at 200, so a reload of the loaded set goes in chunks. Null when superseded.
  async function fetchLoaded(wanted, options, seq) {
    const items = [];
    let total = 0;
    let inProjects = [];
    while (items.length < wanted) {
      const limit = Math.min(SESSION_PAGE_MAX, wanted - items.length);
      const first = items.length === 0;
      const res = await api.sessions(limit, items.length, first ? { ...options, perProject: PER_PROJECT } : options);
      if (seq !== sidebarFetchSeq) return null;
      const page = (res && res.items) || [];
      items.push(...page);
      if (first) inProjects = res?.project_items ?? [];
      total = typeof res?.total === "number" ? res.total : items.length;
      if (page.length < limit) break;
    }
    return { items, total, project_items: inProjects };
  }

  chat.loadSessions = async function({ append = false } = {}) {
    const seq = ++sidebarFetchSeq;
    const options = listOptions();
    const key = JSON.stringify(options);
    // A changed filter starts over; only an unchanged one may re-fetch as many rows as are already loaded.
    const sameView = key === cachedSidebarKey;
    // Paging a list that was loaded for another query/kind/source/rules would mix two views: start over instead.
    if (append && !sameView) append = false;
    // A changed kind, source or rules (not just the search) swaps the whole view, so the old rows go away.
    const viewChanged = JSON.stringify({ ...options, q: "" }) !== loadedView;
    if (viewChanged) {
      loadFailed = false;
      reloading = true;
      resetScroll = true;
      loadingMore = false;
      if (listKnown) chat.renderSessionList();
    }
    const isUnfilteredReload = !append && !sidebarQuery.trim();
    const reloadSnapshot = isUnfilteredReload
      ? turnStore.captureReloadSnapshot()
      : null;
    if (append) {
      loadingMore = true;
      chat.renderSessionList();
    }
    try {
      const res = append
        ? await api.sessions(SESSION_LIMIT, sessions.length, options)
        : await fetchLoaded(sameView ? Math.max(SESSION_LIMIT, cachedSessions.length) : SESSION_LIMIT, options, seq);
      if (!res || !chat.isAlive() || seq !== sidebarFetchSeq) return null;
      const items = (res && res.items) || [];
      loadFailed = false;
      sessions = append ? [...sessions, ...items] : items;
      sessionsTotal = typeof res?.total === "number" ? res.total : sessions.length;
      if (!append) projectRows = res.project_items;
      turnStore.noteTitles(append ? items : listedRows());
      cachedSessions = sessions;
      cachedSessionsTotal = sessionsTotal;
      cachedProjectRows = projectRows;
      cachedSidebarKey = key;
      loadedView = JSON.stringify({ ...options, q: "" });
      if (reloadSnapshot) {
        turnStore.clearCompletedProvisionals(items, reloadSnapshot);
      }
      return isUnfilteredReload
        ? new Set(items.map((item) => item?.conversation_key).filter(Boolean))
        : null;
    } catch {
      // A transient error keeps the list, unless it belongs to another view than the one being asked for.
      if (viewChanged && seq === sidebarFetchSeq) {
        sessions = [];
        projectRows = [];
        sessionsTotal = 0;
        loadFailed = true;
      }
      return null;
    } finally {
      if (chat.isAlive() && seq === sidebarFetchSeq) {
        loadingMore = false;
        reloading = false;
        listKnown = true;
        chat.renderSessionList();
        if (resetScroll) {
          resetScroll = false;
          listWrap.scrollTop = 0;
          cachedSidebarScrollTop = 0;
        }
      }
    }
  };

  searchInput.addEventListener("input", () => {
    sidebarQuery = searchInput.value;
    if (searchTimer) clearTimeout(searchTimer);
    searchTimer = setTimeout(() => chat.loadSessions({ append: false }), SEARCH_DEBOUNCE_MS);
  });

  function startNewChat() {
    drawer.close();
    const baseHash = chatHash();
    // 画面を作り直す経路でも、無印の下書きへ戻る。
    setActiveDraftKey(draftKey(null));
    if (location.hash === baseHash) {
      chat.resetToNewChat();
    } else {
      location.hash = baseHash;
    }
  }

  const redrawMarks = () => {
    if (chat.isAlive()) chat.renderSessionList();
  };
  const unsubscribeStatuses = turnStore.onStatusChange(redrawMarks);
  const unsubscribeMarks = conversationMarks.onChange(redrawMarks);

  // `opener` is the control that was used; focus returns to it. A drawer control that has gone away with the
  // drawer hands focus to the header's Chats button instead.
  function openPreferences(opener, { section = null } = {}) {
    const inClosedDrawer = Boolean(opener && sidebar.contains?.(opener) && sidebar.getAttribute("data-drawer-open") === null
      && globalThis.matchMedia?.("(max-width: 640px)")?.matches);
    const trigger = inClosedDrawer ? drawer.toggle : opener?.isConnected === false ? null : opener;
    // The sheet opens at once on the loaded rows' counts; the whole-history counts replace them when they arrive.
    const seq = ++preferencesSeq;
    closeDialog?.();
    const handle = openChatPreferencesDialog(chat.main, {
      sessions, catalog: chat.catalog, rules: historyRules, sendKey: loadSendKey(),
      defaultAlias: loadDefaultAlias(), trigger: trigger ?? gear, section,
      // Save / Cancel / Esc close the sheet itself; forget it so late facets never target a detached dialog.
      onClose: () => { if (closeDialog === handle) closeDialog = null; },
      onSave: ({ rules, sendKey, defaultAlias }) => {
        if (defaultAlias !== undefined) saveDefaultAlias(defaultAlias);
        if (sendKey) {
          saveSendKey(sendKey);
          chat.syncSendKeyHint?.();
        }
        historyRules = rules;
        saveHistoryRules(rules);
        if (chat.isAlive()) {
          // Only a change to what the server is asked (Mine/Automated rules) reloads; e.g. label fields just redraw.
          if (listKey() === cachedSidebarKey) chat.renderSessionList();
          else void chat.loadSessions({ append: false });
          chat.refreshNewChatSelection?.();
        }
      },
    });
    closeDialog = handle;
    // Late counts are dropped if another sheet or a newer preferences call took over meanwhile.
    api.sessionFacets().then((facets) => {
      if (seq === preferencesSeq && closeDialog === handle && chat.isAlive()) handle.setFacets?.(facets);
    }).catch(() => {});
  }
  chat.openPreferences = openPreferences;
  // Top row, the same in both views: the view switch on the left, then the gear
  // and, in the narrow drawer, the close button. The page appends its controls to `topControls`.
  const gear = el("button", {
    type: "button", class: "chat-quiet-icon chat-sidebar-gear", "aria-label": t("Preferences"), title: t("Preferences"),
    onclick: () => {
      const opener = gear;
      drawer.close();
      return openPreferences(opener);
    },
  }, icon("gear"));
  const topControls = el("div", { class: "chat-sidebar-controls" });
  const topRow = el("div", { class: "chat-sidebar-top" }, topControls, el("div", { class: "chat-sidebar-end" }, gear, drawer.closeButton));
  // Separate action rows (not one split control), so the tab order follows the visual order.
  const newChatRow = el("button", { type: "button", class: "chat-focus-action", onclick: () => startNewChat() },
    icon("compose"), t("New chat"));
  const newProjectRow = el("button", {
    type: "button", class: "chat-focus-action", disabled: !projectsLoaded,
    // The dialog needs the catalog; on a redraw the button is enabled a moment before it arrives.
    onclick: () => { if (chat.catalog) editProject(null, newProjectRow); },
  }, icon("folder-plus"), t("New project"));
  const sidebar = el("aside", { id: "chat-sidebar", class: "card chat-sidebar", "aria-label": t("Conversations") },
    el("div", { class: "card-head chat-sidebar-head" },
      el("h2", { class: "sr-only" }, t("Chats")),
      topRow,
      el("div", { class: "chat-focus-actions" }, newChatRow, newProjectRow)),
    el("div", { class: "chat-sidebar-search" },
      el("div", { class: "chat-search-line" }, searchField, filterMenu.node), rulesRow),
    projectStatus, listWrap, rangeLine);
  drawer.bind(sidebar, searchInput);

  function restore() {
    if (cachedSessions.length && cachedSidebarKey === listKey()) {
      sessions = cachedSessions;
      sessionsTotal = cachedSessionsTotal;
      projectRows = cachedProjectRows;
      loadedView = JSON.stringify({ ...listOptions(), q: "" });
      listKnown = true;
      const scrollTop = cachedSidebarScrollTop;
      chat.renderSessionList();
      listWrap.scrollTop = scrollTop;
      if (typeof globalThis.requestAnimationFrame === "function") {
        globalThis.requestAnimationFrame(() => {
          if (chat.isAlive()) listWrap.scrollTop = cachedSidebarScrollTop;
        });
      }
    }

  }
  function cleanup() {
    clearTimeout(flashTimer);
    cachedSidebarScrollTop = listWrap.scrollTop;
    if (searchTimer) clearTimeout(searchTimer);
    unsubscribeStatuses();
    unsubscribeMarks();
    projectDrag.destroy();
    filterMenu.close();
    drawer.cleanup();
    closeDialog?.();
  }
  async function loadProjects() {
    if (!chat.isAlive()) return;
    newProjectRow.disabled = false;
    try {
      const result = await api.projects();
      if (!chat.isAlive()) return;
      projects = cachedProjects = result.projects ?? [];
      projectsLoaded = true;
      chat.renderSessionList();
    } catch (err) {
      if (chat.isAlive()) projectStatus.textContent = err.message;
    }
  }

  let flashTimer = null;
  /** A short confirmation (or failure) under the list, cleared again after a moment. */
  function flash(text) {
    clearTimeout(flashTimer);
    projectStatus.textContent = "";
    projectStatus.textContent = text;
    flashTimer = setTimeout(() => { projectStatus.textContent = ""; }, 3000);
  }

  async function copy(text, done) {
    flash(await writeClipboard(text) ? done : t("Could not copy to the clipboard."));
  }

  // The row of the conversation that is open (same key, and the same runtime session when one was opened).
  function isOpenRow(item) {
    return Boolean(chat.conversationKey && item.conversation_key === chat.conversationKey
      && (!chat.sourceRuntimeSessionId || item.runtime_session_id === chat.sourceRuntimeSessionId));
  }

  async function renameListed(item) {
    const key = item.conversation_key;
    if (isOpenRow(item)) {
      // On a phone the header form sits behind the drawer.
      drawer.close();
      return chat.renameConversation?.();
    }
    const typed = await promptDialog({
      title: t("Rename conversation"), label: t("Chat title"), value: item.custom_title || item.title || "",
    });
    if (typed === null || !chat.isAlive()) return;
    try {
      await api.setSessionTitle(key, typed || null);
      if (chat.isAlive()) void chat.loadSessions();
    } catch (err) {
      if (chat.isAlive()) flash(err.message);
    }
  }

  async function deleteListed(item) {
    const key = item.conversation_key;
    if (isOpenRow(item)) return chat.deleteConversation?.();
    if (!await confirmDialog({ title: t("Delete this conversation?"), confirmLabel: t("Confirm delete") })) return;
    try {
      await api.deleteSession(key);
      turnStore.forget(key);
      if (chat.isAlive()) void chat.loadSessions();
    } catch (err) {
      if (chat.isAlive()) flash(err.message);
    }
  }

  // The open conversation forks in place; another one is opened with `?fork=1` and forks once its turns have loaded.
  async function forkListed(item) {
    if (isOpenRow(item)) {
      // Older turns not loaded yet are read first. `null`: that failed and the page's error area says why (the drawer
      // closes so it is seen); `undefined`: a read for Fork or Rewind is under way already, so this press is ignored.
      const forked = await forkConversation(chat);
      if (forked) {
        drawer.close();
        openingFocus(chat.textarea)?.focus();
      }
      else if (forked === null) drawer.close();
      else if (forked === false) flash(t("This conversation cannot be forked right now."));
      return;
    }
    drawer.close();
    location.hash = `${chatHref(item)}?fork=1`;
  }

  function runMenuAction(entry, item, link) {
    const href = chatHref(item);
    switch (entry.id) {
      case "open-tab": return void window.open(absoluteChatUrl(href, location.href), "_blank", "noopener");
      case "copy-link": return copy(absoluteChatUrl(href, location.href), t("Link copied."));
      case "copy-id": return copy(item.conversation_key, t("Conversation ID copied."));
      case "rename": return renameListed(item);
      case "move": return moveListed(item, entry.project);
      case "new-project": return void editProject(null, link, (created) => void moveListed(item, created.name));
      case "fork": return void forkListed(item);
      case "delete": return deleteListed(item);
      default: return undefined;
    }
  }

  // Shows a saved move at once; the reload that follows brings the server's order.
  function noteProject(key, project) {
    const move = (row) => row.conversation_key === key ? { ...row, project } : row;
    sessions = sessions.map(move);
    projectRows = projectRows.map(move);
    cachedSessions = sessions;
    cachedProjectRows = projectRows;
  }

  // Moves any listed conversation: the active one through the composer selection, others by a settings patch.
  async function moveListed(item, project) {
    const key = item.conversation_key;
    if (!key || projectWritePending) return;
    projectWritePending = true;
    projectStatus.textContent = "";
    try {
      if (key === chat.conversationKey) {
        if (chat.loadingSelection) throw new Error(t("Wait for the chat to finish loading before moving it."));
        if (!await chat.moveToProject(project)) throw new Error(t("The chat changed before the move could be saved."));
      } else {
        await api.putSessionSettings({ conversation_key: key, project });
      }
      if (!chat.isAlive()) return;
      noteProject(key, project);
      chat.renderSessionList();
      void chat.loadSessions();
    } catch (err) {
      if (chat.isAlive()) projectStatus.textContent = err.message;
    } finally {
      projectWritePending = false;
    }
  }

  function moveSession(key) {
    if (!key || chat.loadingSelection) {
      chat.errorArea.replaceChildren(errorLine(t("Wait for the chat to finish loading before moving it.")));
      return;
    }
    closeDialog?.();
    closeDialog = openMoveProjectDialog(chat.main, {
      projects, project: chat.selection.project,
      onMove: async (project) => {
        if (chat.conversationKey !== key) throw new Error(t("The active chat changed. Reopen Move to project."));
        if (!await chat.moveToProject(project)) throw new Error(t("The chat changed before the move could be saved."));
        if (chat.isAlive()) {
          noteProject(key, project);
          chat.renderSessionList();
          void chat.loadSessions();
        }
        return true;
      },
    });
  }

  // A view switch closes an open filter menu and redraws the list. At mount the list is rendered when its first
  // response arrives, not before.
  function syncFocus({ render = true } = {}) {
    filterMenu.close();
    syncPlaceholder();
    if (render && chat.isAlive()) chat.renderSessionList();
  }

  return { node: sidebar, startNewChat, syncFocus, topControls, closeDrawer: drawer.close, openDrawer: drawer.open, isDrawerOpen: drawer.isOpen, dragDrawer: drawer.drag, resumeDrawer: drawer.resume, drawerToggle: drawer.toggle, backdrop: drawer.backdrop, loadProjects, moveSession, setAgentSummaries, restore, cleanup };
}
