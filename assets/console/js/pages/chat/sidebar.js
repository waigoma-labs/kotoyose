import { api } from "../../core/api.js";
import { dot } from "../../components/badge.js";
import { icon } from "../../components/icons.js";
import { el, preservingFocus } from "../../core/dom.js";
import { emptyState, errorLine } from "../../components/states.js";
import { count, timeLabel } from "../../core/format.js";
import { chatHash, enc, replaceChatHash } from "./helpers.js";
import { mergeProvisionalSessions, sidebarLiveStatuses } from "./session-events.js";
import {
  CONSOLE_OWNER, displayTitle, filterSessions, historyRangeText, HISTORY_KIND, labelTitle, shortAge,
} from "./history-model.js";
import {
  loadDefaultAlias, loadHistoryKind, loadHistoryRules, loadSendKey, saveDefaultAlias, saveHistoryKind,
  saveHistoryRules, saveSendKey,
} from "./chat-preferences.js";
import { openChatPreferencesDialog } from "./chat-preferences-dialog.js";
import { createFilterMenu } from "./filter-menu.js";
import { panelBadge } from "./agents-model.js";
import { turnStore, TURN_STATUS_META } from "./turn-store.js";

import { groupSessions, pinnedPositionChanges, projectSelection } from "./projects-model.js";
import { openMoveProjectDialog, openProjectDialog } from "./project-dialog.js";

import { createSidebarDrawer } from "./sidebar-drawer.js";

const SESSION_LIMIT = 50;
const SESSION_PAGE_MAX = 200;
const SEARCH_DEBOUNCE_MS = 200;
// Mine/Automated show a filtered view of the loaded pages; keep paging until it has this many rows.
const AUTO_FILL_ROWS = 10;
const AUTO_FILL_PAGES = 5;
const KIND_LABELS = [
  [HISTORY_KIND.MINE, "Mine"], [HISTORY_KIND.AUTO, "Automated"], [HISTORY_KIND.ALL, "All"],
];
let sidebarQuery = "";
let cachedSessions = [];
let cachedSessionsTotal = 0;
let cachedSidebarQuery = "";
let cachedSidebarScrollTop = 0;
// Test-only: the query and list cache survive remounts on purpose, so tests drop them between cases.
export function _resetForTest() {
  sidebarQuery = "";
  cachedSessions = [];
  cachedSessionsTotal = 0;
  cachedSidebarQuery = "";
  cachedSidebarScrollTop = 0;
}

function chatHref(session) {
  const key = session.conversation_key || "";
  if (!session.provider && !session.runtime_session_id) return chatHash(key);
  return `${chatHash(key)}/${enc(session.provider || "~")}/${enc(session.runtime_session_id || "~")}`;
}

export function mountSidebar(chat) {
  let projects = [];
  let closeDialog;
  let openMenu = null;
  let projectWritePending = false;
  const projectStatus = el("p", { class: "hint chat-project-status", role: "status" });
  const drawer = createSidebarDrawer();

  function updateProject(project) {
    if (!chat.isAlive()) return;
    projects = [...projects.filter(({ name }) => name !== project.name), project];
    chat.renderSessionList();
  }

  function editProject(project, trigger) {
    closeDialog?.();
    closeDialog = openProjectDialog(chat.main, {
      catalog: chat.catalog, project, trigger, onSave: updateProject,
    });
  }

  async function putProject(project, changes) {
    const { name, ...fields } = project;
    const result = await api.putProject(name, { ...fields, ...changes });
    updateProject(result.project);
  }

  async function reorder(pinned, index, direction) {
    const applied = [];
    try {
      for (const { project, position } of pinnedPositionChanges(pinned, index, direction)) {
        await putProject(project, { position });
        applied.push(project);
      }
    } catch (error) {
      const rollbackErrors = [];
      for (const project of applied.reverse()) {
        try { await putProject(project, { position: project.position }); }
        catch (rollbackError) { rollbackErrors.push(rollbackError.message); }
      }
      if (rollbackErrors.length) {
        throw new Error(`${error.message}. Could not restore project order: ${rollbackErrors.join("; ")}`);
      }
      throw error;
    }
  }

  function newProjectChat(project) {
    drawer.close();
    if (location.hash !== chatHash()) replaceChatHash();
    chat.resetToNewChat(projectSelection(project));
  }

  function section(group, pinned, renderSession) {
    const { project, title, subtitle } = group;
    const heading = [title, subtitle].filter(Boolean).join(" · ");
    const index = pinned.indexOf(project);
    const actions = project && el("details", { class: "chat-project-menu" });
    const trigger = actions && el("summary", { "aria-label": `Actions for ${title}`, "data-project": project.name }, "⋯");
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
        action("Edit", () => editProject(project, trigger)),
        action(project.pinned ? "Unpin" : "Pin", () => putProject(project, {
          pinned: !project.pinned,
          ...(!project.pinned && { position: Math.max(-1, ...pinned.map((p) => p.position ?? 0)) + 1 }),
        })),
        action("Move up", () => reorder(pinned, index, -1), index <= 0),
        action("Move down", () => reorder(pinned, index, 1), index < 0 || index >= pinned.length - 1)));
    }
    return el("section", { class: "chat-project-group", "aria-label": heading },
      el("div", { class: "chat-project-head" },
        el("h3", { title: heading }, heading),
        project && el("button", {
          class: "btn btn-sm", type: "button", "aria-label": `New chat in ${title}`,
          onclick: () => newProjectChat(project),
        }, "+"), actions),
      group.sessions.map(renderSession));
  }

  let loadingMore = false;
  // Until the first list response (or failure) lands, an empty list is "not known yet", not "no conversations".
  let listKnown = false;
  let sessionsTotal = 0;
  let sessions = [];
  let agentSummaries = {};
  let sidebarFetchSeq = 0;
  let historyKind = loadHistoryKind();
  let historyRules = loadHistoryRules();
  // Rows loaded with no search typed: the new-chat recents come from here, never from a search result.
  let recentPool = [];
  let autoBudget = 0;
  let autoLoading = false;
  let searchTimer = null;

  function agentBadgesEqual(a, b) {
    const keysA = Object.keys(a || {}).filter((k) => panelBadge(a[k]).count > 0);
    const keysB = Object.keys(b || {}).filter((k) => panelBadge(b[k]).count > 0);
    if (keysA.length !== keysB.length) return false;
    for (const k of keysA) {
      const ba = panelBadge(a[k]);
      const bb = panelBadge(b[k]);
      if (ba.count !== bb.count || ba.tone !== bb.tone) return false;
    }
    return true;
  }

  function setAgentSummaries(nextSummaries = {}) {
    const next = nextSummaries && typeof nextSummaries === "object" ? nextSummaries : {};
    if (agentBadgesEqual(agentSummaries, next)) return;
    agentSummaries = next;
    if (chat.isAlive()) chat.renderSessionList();
  }
  // ── Left sidebar: sessions list ───────────────────────────────────────
  const focusOn = () => Boolean(chat.isFocus?.());
  const newChatBtn = el("button", {
    type: "button", class: "chat-quiet-icon", "aria-label": "New chat", title: "New chat",
  }, icon("compose"));
  const searchInput = el("input", {
    class: "input",
    type: "search",
    value: sidebarQuery,
    placeholder: "Search chats…",
    "aria-label": "Search chats",
  });
  const searchField = el("div", { class: "chat-search-field" },
    el("span", { class: "fx-icon chat-search-icon" }, icon("search")), searchInput);
  // The kind in view stays visible in the placeholder, since the filter itself is behind an icon.
  function syncPlaceholder() {
    searchInput.setAttribute("placeholder", historyKind === HISTORY_KIND.AUTO ? "Search automated"
      : historyKind === HISTORY_KIND.ALL ? "Search all" : focusOn() ? "Search" : "Search chats…");
  }
  syncPlaceholder();
  function setKind(kind) {
    if (kind === historyKind) return;
    historyKind = kind;
    saveHistoryKind(kind);
    for (const menu of filterMenus) menu.sync();
    syncPlaceholder();
    // Filtering is local, so the loaded pages stay. A pending auto-load for the old kind is dropped.
    if (autoLoading) {
      sidebarFetchSeq += 1;
      autoLoading = false;
      loadingMore = false;
    }
    autoBudget = AUTO_FILL_PAGES;
    if (!continueAutoFill()) chat.renderSessionList();
  }
  // One filter per view (title row in the console, search row in the focus view); CSS shows the one in use.
  const filterMenus = ["chat-console-only", "chat-focus-only"].map((className) => createFilterMenu({
    kinds: KIND_LABELS, getKind: () => historyKind, setKind, className,
    chooseRules: (opener) => openPreferences(opener, { section: "history" }),
  }));
  // Under the search while no rules are saved: one dim link row that opens the rules.
  const rulesRow = el("button", {
    type: "button", class: "chat-rules-row", hidden: true,
    onclick: (event) => openPreferences(event?.currentTarget, { section: "history" }),
  }, "Hide automated runs");
  const rangeLine = el("p", { class: "chat-history-range", role: "status", hidden: true });
  const listWrap = el("div", { class: "chat-sidebar-list" });

  listWrap.addEventListener("scroll", () => { cachedSidebarScrollTop = listWrap.scrollTop; });

  chat.renderSessionList = function() {
    const scrollTop = listWrap.scrollTop;
    const displaySessions = filterSessions(
      mergeProvisionalSessions(sessions, turnStore.provisionalSessions(), sidebarQuery), historyKind, historyRules);
    const emptyText = !displaySessions.length && sessions.length
      ? `No conversations of this kind in the ${sessions.length} loaded.`
      : sidebarQuery.trim() ? `No matches for "${sidebarQuery.trim()}".` : "No conversations yet.";
    const showRange = historyKind !== HISTORY_KIND.ALL || sessions.length < sessionsTotal;
    rangeLine.hidden = !showRange;
    // Rewriting identical text would make the status region announce it again.
    const rangeText = !showRange ? "" : autoLoading ? "Loading more…" : historyRangeText({
      kind: historyKind, shown: displaySessions.length, loaded: sessions.length, total: sessionsTotal,
    });
    if (rangeLine.textContent !== rangeText) rangeLine.textContent = rangeText;
    rulesRow.hidden = !needsRulesHint();
    if (!displaySessions.length && !projects.length) {
      listWrap.replaceChildren(...(listKnown ? [emptyState(emptyText)] : []));
      appendLoadMore();
      listWrap.scrollTop = scrollTop;
      chat.onSessionsRendered?.();
      return;
    }
    const liveStatuses = sidebarLiveStatuses(displaySessions, turnStore.statuses(), (key) => turnStore.get(key));
    const focusedProject = document.activeElement?.getAttribute("data-project");
    preservingFocus(listWrap, () => {
      function renderSession(item) {
        const selected = Boolean(chat.conversationKey && item.conversation_key === chat.conversationKey
          && (!chat.sourceRuntimeSessionId || item.runtime_session_id === chat.sourceRuntimeSessionId));
        const liveStatus = liveStatuses.get(item);
        const statusMeta = liveStatus ? TURN_STATUS_META[liveStatus] : null;
        const showStatus = Boolean(statusMeta?.badge);
        const statusDot = showStatus ? dot(statusMeta.tone) : null;
        if (statusDot) statusDot.setAttribute("title", statusMeta.label);
        const statusCue = showStatus && statusMeta.badgeLabel
          ? el("span", { class: `chat-session-status is-${statusMeta.tone}`, "aria-hidden": "true" }, statusMeta.badgeLabel)
          : null;
        const srStatus = showStatus
          ? el("span", { class: "sr-only" }, ` (${statusMeta.label})`)
          : null;
        const agentSummary = item.conversation_key ? agentSummaries[item.conversation_key] : null;
        const agentBadge = agentSummary ? panelBadge(agentSummary) : null;
        const showAgents = Boolean(agentBadge && agentBadge.count > 0);
        const agentCue = showAgents
          ? el("span", {
              class: `chat-session-agents${agentBadge.tone === "attention" ? " is-attention" : ""}`,
              title: agentBadge.tone === "attention"
                ? `${agentBadge.count} background ${agentBadge.count === 1 ? "agent" : "agents"} awaiting approval`
                : `${agentBadge.count} background ${agentBadge.count === 1 ? "agent" : "agents"} running`,
            }, dot(agentBadge.tone === "attention" ? "warning" : "ring-positive"), String(agentBadge.count))
          : null;
        const title = displayTitle(item, historyRules);
        const age = shortAge(item.last_seen_at);
        const link = el("a", {
          class: "chat-session-item",
          href: chatHref(item),
          "aria-current": selected ? "true" : null,
          // The focus view drops the meta line; the model and the full time stay one hover away.
          title: [title, item.model, item.last_seen_at && timeLabel(item.last_seen_at)].filter(Boolean).join(" · "),
        },
        el("div", { class: "chat-session-head" },
          statusDot,
          el("span", { class: item.title ? "chat-session-title" : "chat-session-title mono" }, title),
          agentCue,
          statusCue,
          srStatus,
          age && el("span", { class: "chat-session-age" }, age)),
        el("div", { class: "chat-session-meta small muted" },
          item.model || "—",
          // The registered label already carries the time.
          item.last_seen_at && !(!item.custom_title && labelTitle(item, historyRules))
            ? ` · ${timeLabel(item.last_seen_at)}` : ""));
        link.addEventListener("click", () => {
          cachedSidebarScrollTop = listWrap.scrollTop;
          drawer.close();
        });
        return link;
      }
      const { pinned: pinnedGroups, unpinned } = groupSessions(displaySessions, projects);
      const pinned = pinnedGroups.map(({ project }) => project);
      const renderGroup = (group) => section(group, pinned, renderSession);
      listWrap.replaceChildren(
        ...(pinned.length ? [el("section", { "aria-label": "Pinned" },
          el("h3", { class: "chat-project-pinned" }, "Pinned"), pinnedGroups.map(renderGroup))] : []),
        ...unpinned.map(renderGroup),
      );
    });
    if (focusedProject) {
      Array.from(listWrap.querySelectorAll("summary"))
        .find((node) => node.getAttribute("data-project") === focusedProject)?.focus();
    }
    if (!displaySessions.length && listKnown) listWrap.append(emptyState(emptyText));
    appendLoadMore();
    listWrap.scrollTop = scrollTop;
    chat.onSessionsRendered?.();
  };

  // Without saved rules every automated run lands in Mine, so point at Preferences once owners show up.
  function needsRulesHint() {
    if (historyRules?.autoOwners?.length || historyRules?.autoAliases?.length) return false;
    return sessions.some((item) => Array.isArray(item.owners) && item.owners.some((owner) => owner !== CONSOLE_OWNER));
  }

  // Paging follows the unfiltered pages, so an all-automated first page can still be paged past.
  function appendLoadMore() {
    if (sessions.length >= sessionsTotal) return;
    const remaining = count(sessionsTotal - sessions.length);
    const btn = el("button", { type: "button", class: "btn btn-sm chat-sidebar-more", disabled: loadingMore },
      loadingMore ? "Loading…" : "Show more");
    // The range line is hidden in both views; its text rides on the button.
    if (rangeLine.textContent) btn.setAttribute("title", `${rangeLine.textContent} · ${remaining} more`);
    btn.addEventListener("click", () => chat.loadSessions({ append: true }));
    listWrap.append(el("div", { class: "chat-sidebar-more-row" }, btn));
  }

  // Header title for the focus view: the same name the list row shows for this conversation.
  chat.focusTitle = () => {
    const key = chat.conversationKey;
    const item = sessions.find((row) => row.conversation_key === key);
    return displayTitle({
      ...item, conversation_key: key,
      title: chat.sessionTitle || item?.title, custom_title: chat.sessionCustomTitle || item?.custom_title,
    }, historyRules);
  };

  // Starts the next page while the Mine/Automated view is short of rows. Returns whether a load began.
  function continueAutoFill() {
    if (historyKind === HISTORY_KIND.ALL || autoBudget <= 0 || sessions.length >= sessionsTotal) return false;
    if (filterSessions(sessions, historyKind, historyRules).length >= AUTO_FILL_ROWS) return false;
    autoBudget -= 1;
    autoLoading = true;
    void chat.loadSessions({ append: true, auto: true });
    return true;
  }

  chat.recentSessions = (n) => filterSessions(
    mergeProvisionalSessions(recentPool, turnStore.provisionalSessions(), ""), HISTORY_KIND.MINE, historyRules,
  ).slice(0, n);

  // The server caps one page at 200, so a reload of the loaded set goes in chunks. Null when superseded.
  async function fetchLoaded(wanted, query, seq) {
    const items = [];
    let total = 0;
    while (items.length < wanted) {
      const limit = Math.min(SESSION_PAGE_MAX, wanted - items.length);
      const res = await api.sessions(limit, items.length, { q: query });
      if (seq !== sidebarFetchSeq) return null;
      const page = (res && res.items) || [];
      items.push(...page);
      total = typeof res?.total === "number" ? res.total : items.length;
      if (page.length < limit) break;
    }
    return { items, total };
  }

  chat.loadSessions = async function({ append = false, auto = false } = {}) {
    const seq = ++sidebarFetchSeq;
    const query = sidebarQuery;
    if (!append) {
      autoLoading = false;
      // Only a first render or a changed search earns a fresh budget; plain reloads keep what is spent.
      if (!sessions.length || query !== cachedSidebarQuery) autoBudget = AUTO_FILL_PAGES;
    } else if (!auto) {
      autoLoading = false;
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
        ? await api.sessions(SESSION_LIMIT, sessions.length, { q: query })
        : await fetchLoaded(Math.max(SESSION_LIMIT, cachedSessions.length), query, seq);
      if (!res || !chat.isAlive() || seq !== sidebarFetchSeq) return null;
      const items = (res && res.items) || [];
      sessions = append ? [...sessions, ...items] : items;
      sessionsTotal = typeof res?.total === "number" ? res.total : sessions.length;
      cachedSessions = sessions;
      cachedSessionsTotal = sessionsTotal;
      cachedSidebarQuery = sidebarQuery;
      if (!query.trim()) recentPool = sessions;
      if (reloadSnapshot) {
        turnStore.clearCompletedProvisionals(items, reloadSnapshot);
      }
      return isUnfilteredReload
        ? new Set(items.map((item) => item?.conversation_key).filter(Boolean))
        : null;
    } catch {
      // Keep existing list on transient error.
      return null;
    } finally {
      if (chat.isAlive() && seq === sidebarFetchSeq) {
        loadingMore = false;
        autoLoading = false;
        listKnown = true;
        if (!continueAutoFill()) chat.renderSessionList();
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
    if (location.hash === baseHash) {
      chat.resetToNewChat();
    } else {
      location.hash = baseHash;
    }
  }
  newChatBtn.addEventListener("click", startNewChat);

  const unsubscribeStatuses = turnStore.onStatusChange(() => {
    if (chat.isAlive()) chat.renderSessionList();
  });

  // `opener` is the control that was used; focus returns to it. A drawer control that has gone away with the
  // drawer hands focus to the header's Chats button instead.
  function openPreferences(opener, { section = null } = {}) {
    const inClosedDrawer = Boolean(opener && sidebar.contains?.(opener) && sidebar.getAttribute("data-drawer-open") === null
      && globalThis.matchMedia?.("(max-width: 640px)")?.matches);
    const trigger = inClosedDrawer ? drawer.toggle : opener?.isConnected === false ? null : opener;
    closeDialog?.();
    closeDialog = openChatPreferencesDialog(chat.main, {
      sessions, catalog: chat.catalog, rules: historyRules, sendKey: loadSendKey(),
      defaultAlias: loadDefaultAlias(), trigger: trigger ?? (focusOn() ? gear : preferences), section,
      onSave: ({ rules, sendKey, defaultAlias }) => {
        if (defaultAlias !== undefined) saveDefaultAlias(defaultAlias);
        if (sendKey) {
          saveSendKey(sendKey);
          chat.syncSendKeyHint?.();
        }
        historyRules = rules;
        saveHistoryRules(rules);
        if (chat.isAlive()) {
          autoBudget = AUTO_FILL_PAGES;
          if (!continueAutoFill()) chat.renderSessionList();
          chat.refreshNewChatSelection?.();
        }
      },
    });
  }
  chat.openPreferences = openPreferences;
  const preferences = el("button", {
    class: "chat-quiet-icon chat-preferences-open", type: "button", "aria-label": "Preferences", title: "Preferences",
    onclick: (event) => openPreferences(event?.currentTarget),
  }, icon("gear"));
  // The focus view's gear; "Preferences…" above is the console's.
  const gear = el("button", {
    type: "button", class: "chat-icon-btn chat-sidebar-gear", "aria-label": "Preferences", title: "Preferences",
    onclick: () => {
      const opener = gear;
      drawer.close();
      openPreferences(opener);
    },
  }, icon("gear"));
  // The focus view's Console and Details buttons are added here by the page.
  const topControls = el("div", { class: "chat-sidebar-controls" });
  const topRow = el("div", { class: "chat-sidebar-top" }, topControls, gear);
  const newProject = el("button", {
    class: "chat-quiet-icon", type: "button", disabled: true, "aria-label": "New project", title: "New project",
    onclick: () => editProject(null, newProject),
  }, icon("folder-plus"));
  // Focus-only action rows: separate buttons, so the tab order follows the visual order.
  const focusNewChat = el("button", { type: "button", class: "chat-focus-action", onclick: () => startNewChat() },
    icon("compose"), "New chat");
  const focusNewProject = el("button", {
    type: "button", class: "chat-focus-action", disabled: true, onclick: () => editProject(null, focusNewProject),
  }, icon("folder-plus"), "New project");
  const sidebar = el("aside", { id: "chat-sidebar", class: "card chat-sidebar", "aria-label": "Conversations" },
    el("div", { class: "card-head chat-sidebar-head" },
      topRow,
      el("div", { class: "chat-sidebar-title" }, el("h2", { class: "card-title" }, "Chats"),
        el("div", { class: "chat-title-actions chat-console-only" }, newProject, newChatBtn, filterMenus[0].node, preferences),
        drawer.closeButton),
      el("div", { class: "chat-focus-actions" }, focusNewChat, focusNewProject)),
    el("div", { class: "chat-sidebar-search" },
      el("div", { class: "chat-search-line" }, searchField, filterMenus[1].node), rulesRow),
    projectStatus, listWrap, rangeLine);
  drawer.bind(sidebar, searchInput);

  function restore() {
    if (cachedSessions.length && cachedSidebarQuery === sidebarQuery) {
      sessions = cachedSessions;
      sessionsTotal = cachedSessionsTotal;
      listKnown = true;
      if (!sidebarQuery.trim()) recentPool = sessions;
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
    cachedSidebarScrollTop = listWrap.scrollTop;
    if (searchTimer) clearTimeout(searchTimer);
    unsubscribeStatuses();
    for (const menu of filterMenus) menu.close();
    drawer.cleanup();
    closeDialog?.();
  }
  async function loadProjects() {
    if (!chat.isAlive()) return;
    newProject.disabled = false;
    focusNewProject.disabled = false;
    try {
      const result = await api.projects();
      if (!chat.isAlive()) return;
      projects = result.projects ?? [];
      chat.renderSessionList();
    } catch (err) {
      if (chat.isAlive()) projectStatus.textContent = err.message;
    }
  }

  function moveSession(key) {
    if (!key || chat.loadingSelection) {
      chat.errorArea.replaceChildren(errorLine("Wait for the chat to finish loading before moving it."));
      return;
    }
    closeDialog?.();
    closeDialog = openMoveProjectDialog(chat.main, {
      projects, project: chat.selection.project,
      onMove: async (project) => {
        if (chat.conversationKey !== key) throw new Error("The active chat changed. Reopen Move to project.");
        if (!await chat.moveToProject(project)) throw new Error("The chat changed before the move could be saved.");
        if (chat.isAlive()) {
          sessions = sessions.map((item) => item.conversation_key === key ? { ...item, project } : item);
          cachedSessions = sessions;
          if (!sidebarQuery.trim()) recentPool = sessions;
          chat.renderSessionList();
          void chat.loadSessions();
        }
        return true;
      },
    });
  }

  // Wording that differs between the views (placeholder, footer button) follows the focus switch.
  // At mount only the placeholder follows; the list is rendered when its first response arrives, not before.
  function syncFocus({ render = true } = {}) {
    // The other view's copy of the menu is hidden now: it must not stay open.
    for (const menu of filterMenus) menu.close();
    syncPlaceholder();
    if (render && chat.isAlive()) chat.renderSessionList();
  }

  return { node: sidebar, startNewChat, syncFocus, topControls, closeDrawer: drawer.close, drawerToggle: drawer.toggle, backdrop: drawer.backdrop, loadProjects, moveSession, setAgentSummaries, restore, cleanup };
}
