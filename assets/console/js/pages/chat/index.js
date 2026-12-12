// Thin composition root for the Console Chat page.
// Session turn assembly, bounded event caching, and metric aggregation live in ./session-events.js.

import { stripNotices } from "./agent-notice.js";
import { legacyHandoff } from "./handoff-divider-model.js";
import { api } from "../../core/api.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { errorLine, loadingState } from "../../components/states.js";
import { mountAgentsPanel } from "./agents-panel.js";
import { createAgentsSync } from "./agents-sync.js";
import { mountContextPanel } from "./context-panel.js";
import { applyStoredFocusMode, setFocusMode, trackScrollbarWidth } from "./focus-mode.js";
import { parseRoute, preferredModel } from "./helpers.js";
import { mountSidebar } from "./sidebar.js";
import { mountComposer } from "./composer.js";
import { mountConversation } from "./conversation.js";
import { createSessionEventsStore } from "./session-events.js";
import { mountStatusBar } from "./status-bar.js";
import { mountStream } from "./stream.js";
import { mountTabs } from "./tabs.js";
import { mountTrajectory } from "./trajectory.js";
import { createViewSwitch } from "./view-switch.js";
import { isInProgressInteraction, partitionHistoryTurns } from "./turn-status.js";
import { initialSelection, requestFields, storedConnection } from "./selection/selection-model.js";
import { turnStore } from "./turn-store.js";

const TABLIST_ID = "chat-details-tabs";

export async function renderChat(main, { config, rest }) {
  const chat = { main, config, rest };
  main.classList.add("main--wide", "main--chat");
  const initialRoute = parseRoute(rest);

  let disposed = false;
  let lastEventsError = null;
  let reloadSeq = 0;
  let initialLoadInFlight = null;
  const knownTurnIds = new Set();

  chat.conversationKey = initialRoute.conversationKey;
  chat.sourceProvider = initialRoute.provider;
  chat.sourceRuntimeSessionId = initialRoute.runtimeSessionId;
  chat.sessionTitle = null;
  chat.sessionCustomTitle = null;
  chat.turns = [];
  chat.sessionLastModel = null;
  chat.attachments = [];
  chat.isAlive = () => !disposed && main.isConnected;
  chat.sessionEvents = createSessionEventsStore();

  const selectionData = Promise.allSettled([api.componentsCatalog(), api.tags()]);
  // カタログの取得中も既存の会話とサイドバーを表示する。
  chat.catalog = {
    aliases: Object.keys(config?.aliases ?? {}).sort().map((name) => ({ name })),
  };
  chat.initialSelection = (settings, turns) => initialSelection({
    catalog: chat.catalog, sessionSettings: settings, turns, preferred: preferredModel(),
    rememberedConnection: (ref) => chat.modelConnections?.get(ref) ?? null,
  });
  chat.selection = chat.initialSelection();
  chat.loadingSelection = true;
  chat.requestModel = () => requestFields(chat.selection).model;

  const sidebar = mountSidebar(chat);
  mountComposer(chat);
  mountConversation(chat);
  chat.registerMoveToProject(sidebar.moveSession);
  mountStream(chat);

  const trajectory = mountTrajectory();
  const contextPanel = mountContextPanel();
  const statusBar = mountStatusBar();
  let agentsSync = null;
  const agentsPanel = mountAgentsPanel({
    onCancelAgent: async (taskId) => {
      await api.cancelAgent(taskId);
      agentsSync?.refreshNow();
    },
    onDecideApproval: async (requestId, decision) => {
      await api.decideChatApproval(requestId, decision);
      agentsSync?.refreshNow();
    },
  });

  let tabs;
  chat.refreshInsights = () => {
    if (!chat.isAlive() && main.children.length === 0) return;
    const metrics = chat.sessionEvents.getMetrics(chat.conversationKey);
    statusBar.update(metrics);
    chat.updateContextMeter?.(metrics.context);
    if (tabs?.activeTab() === "trajectory") trajectory.update(metrics.turnSummaries);
    if (tabs?.activeTab() === "context") contextPanel.update(metrics);
    if (metrics.eventsError !== lastEventsError) {
      lastEventsError = metrics.eventsError;
      if (lastEventsError) {
        chat.errorArea.replaceChildren(errorLine(`Could not load turn events: ${lastEventsError}`));
      } else {
        chat.errorArea.replaceChildren();
      }
    }
  };

  const unsubscribeSessionEvents = chat.sessionEvents.subscribe(() => {
    if (!chat.isAlive()) return;
    chat.hydrateHistoricalTurns?.();
    chat.refreshInsights();
  });

  tabs = mountTabs(chat, {
    panels: {
      chat: chat.messagesEl,
      trajectory: trajectory.node,
      context: contextPanel.node,
    },
    onChange(tabId) {
      chat.refreshInsights();
      if (tabId === "chat") {
        chat.scrollToBottomIfPinned?.();
      } else if (tabId === "trajectory" || tabId === "context") {
        void chat.sessionEvents.ensureAllEvents();
      }
    },
  });

  chat.resetPanels = () => {
    lastEventsError = null;
    reloadSeq += 1;
    knownTurnIds.clear();
    chat.sessionEvents.reset();
    trajectory.reset();
    tabs.reset();
    agentsPanel.reset(null);
    chat.updateConversationAgents?.(null);
    chat.refreshInsights();
  };

  // Focus view: only an attribute on <html> changes, so the composer and the running stream stay mounted.
  let focusOn = applyStoredFocusMode();
  function toggleFocus() {
    focusOn = !focusOn;
    setFocusMode(focusOn);
    syncFocusToggle();
    chat.placeHeaderMenu();
    sidebar.syncFocus();
    syncTabLock();
    chat.syncTitle();
  }
  chat.isFocus = () => focusOn;
  // Two copies of one switch: the focus view's sits in the sidebar's top row, the console's in the header.
  // CSS shows the one that belongs to the current view; both follow `focusOn`.
  const viewSwitches = [];
  function makeViewSwitch(className) {
    const made = createViewSwitch({
      className,
      isFocus: () => focusOn,
      choose: (focus) => {
        if (focus === focusOn) return;
        sidebar.closeDrawer();
        toggleFocus();
        // The control that was used is hidden now; hand focus to its twin in the new view.
        const twin = viewSwitches.find((other) => other !== made);
        // On a phone the focus view's switch is inside the closed drawer: its toggle takes the focus instead.
        if (twin.node.offsetParent === null && sidebar.drawerToggle.offsetParent !== null) sidebar.drawerToggle.focus();
        else twin.focusCurrent();
      },
    });
    viewSwitches.push(made);
    return made;
  }
  const sidebarSwitch = makeViewSwitch();
  const headerSwitch = makeViewSwitch("chat-focus-toggle");
  const focusToggle = headerSwitch.node;
  function syncFocusToggle() {
    for (const made of viewSwitches) made.sync();
  }
  syncFocusToggle();

  // Narrow focus view only (chat-focus.css): the sidebar's "+ New chat" is behind the drawer there.
  const newChatButton = el("button", {
    type: "button", class: "chat-icon-btn chat-focus-new", "aria-label": "New chat", title: "New chat",
    onclick: () => sidebar.startNewChat(),
  }, icon("compose"));

  const detailsToggle = el("button", {
    type: "button", class: "chat-icon-btn chat-details-toggle", "aria-expanded": "false", "aria-controls": TABLIST_ID,
    "aria-label": "Details", title: "Details", hidden: true,
    onclick: () => {
      sidebar.closeDrawer();
      setDetails(stage.getAttribute("data-details") === null);
    },
  }, icon("panel-right"));
  sidebar.topControls.append(sidebarSwitch.node, detailsToggle);
  // With focus on and Details closed the tab list is hidden, so the Chat panel must be the visible one.
  // The saved per-conversation tab is not touched; it comes back when Details opens or focus ends.
  function syncTabLock() {
    tabs.setLockedToChat(focusOn && stage.getAttribute("data-details") === null);
    scrollbar.measure(); // the gutter is measured while the Chat panel is visible
  }
  // On a narrow focus view the header has no room for these, so the ... menu offers them.
  chat.menuExtras = () => {
    if (!focusOn || !globalThis.matchMedia?.("(max-width: 640px)")?.matches) return [];
    const open = stage.getAttribute("data-details") !== null;
    return [
      ...(chat.conversationKey ? [{ label: open ? "Hide details" : "Show details", action: () => setDetails(!open) }] : []),
      { label: "Console view", action: toggleFocus },
    ];
  };
  // The composer's context ring: Details opens first in the focus view, where the tab list is otherwise hidden.
  chat.openContext = () => {
    if (focusOn) setDetails(true);
    tabs.select("context");
  };
  function setDetails(open) {
    if (open) stage.setAttribute("data-details", "");
    else stage.removeAttribute("data-details");
    detailsToggle.setAttribute("aria-expanded", String(open));
    syncTabLock();
  }

  tabs.tablist.setAttribute("id", TABLIST_ID);
  const headerMain = el("div", { class: "chat-header-main" }, chat.titleWrap, chat.headerModel);
  const headerRight = el("div", { class: "chat-header-right" },
    chat.execLink, agentsPanel.toggle, chat.headerMenu, focusToggle);
  // The console keeps the ... menu on the right; the focus view puts it right after the title. Moving the node
  // (not reordering it with CSS) keeps the tab order the same as the visual order.
  chat.placeHeaderMenu = () => {
    (focusOn ? newChatButton : focusToggle).before(chat.headerMenu);
  };
  const stage = el("section", { class: "card chat-stage", "aria-label": "Active conversation" },
    el("header", { class: "card-head chat-header" },
      el("div", { class: "chat-header-left" }, sidebar.drawerToggle,
        headerMain, newChatButton, chat.settingsMeta),
      headerRight),
    tabs.tablist,
    chat.handoffBanner,
    chat.errorArea,
    tabs.panelsWrap,
    chat.composerForm,
    chat.recentsEl,
    statusBar.node);
  // A new chat (no conversation yet) is a different page in the focus view: the desk sits up and recents follow.
  // Only this attribute changes when the first message goes out, so the textarea is never rebuilt.
  chat.syncStageMode = () => {
    if (!chat.conversationKey && !chat.rewindDraft) stage.setAttribute("data-new", "");
    else stage.removeAttribute("data-new");
    detailsToggle.hidden = !chat.conversationKey;
    // With no conversation the Details button is hidden, so it must not leave the panel stuck open.
    if (!chat.conversationKey && stage.getAttribute("data-details") !== null) setDetails(false);
    chat.renderRecents();
  };

  const layout = el("div", { class: "chat-layout" },
    sidebar.backdrop,
    sidebar.node,
    stage,
    agentsPanel.backdrop,
    agentsPanel.node);
  agentsPanel.bindLayout(layout);
  chat.placeHeaderMenu();
  const scrollbar = trackScrollbarWidth(chat.messagesEl, stage);
  main.replaceChildren(layout);
  scrollbar.measure();
  turnStore.setOpenConversation(chat.conversationKey);
  tabs.restore(chat.conversationKey);
  syncTabLock();
  chat.syncSelectionRow();
  chat.updateHeader();
  chat.syncSendButton();
  chat.refreshInsights();

  sidebar.syncFocus({ render: false });
  sidebar.restore();
  const sessionsPromise = chat.loadSessions();
  const activeTurnsPromise = turnStore.syncActiveTurns();
  const catalogReady = selectionData.then(([catalogResult, tagsResult]) => {
    if (!chat.isAlive()) return;
    if (catalogResult.status === "fulfilled") chat.catalog = catalogResult.value;
    else chat.errorArea.append(errorLine(`Could not load selection catalog: ${catalogResult.reason.message}`));
    chat.tags = tagsResult.status === "fulfilled" ? tagsResult.value : null;
    if (initialRoute.conversationKey) return;
    chat.selection = chat.newChatSelection();
    chat.loadingSelection = false;
    chat.syncSelectionRow();
    chat.renderAttachments();
    chat.renderWelcome();
    chat.syncSendButton();
  });

  async function reloadConversation({ initial = false } = {}) {
    const key = chat.conversationKey;
    if (!key || !chat.isAlive()) return false;
    const seq = ++reloadSeq;
    if (initial) {
      chat.messagesEl.replaceChildren(loadingState("Loading conversation…"));
    }
    try {
      const [detail] = await Promise.all([
        api.sessionDetail(key, {
          provider: chat.sourceProvider, runtimeSessionId: chat.sourceRuntimeSessionId,
        }),
        catalogReady,
      ]);
      if (!chat.isAlive() || chat.conversationKey !== key || seq !== reloadSeq) return false;
      const rawTurns = (detail && detail.turns) || [];
      chat.handoff = detail?.handoff;
      chat.rewindContext = detail?.rewind_context ?? [];
      if (!chat.handoff && rawTurns.length) {
        const first = rawTurns[0];
        const legacy = legacyHandoff(first.prompt, first.model);
        if (legacy) {
          chat.handoff = legacy.record;
          rawTurns[0] = { ...first, prompt: legacy.prompt };
        }
      }
      chat.showDelegatedFrom(rawTurns.map((turn) => turn.metadata?.parent_conversation_key)
        .find((parentKey) => typeof parentKey === "string" && parentKey));
      // リロード直後など turnStore がまだ空で進行中ターンを含む場合、syncActiveTurns 完了を待ってから照合する。
      if (initial && !turnStore.get(key) && rawTurns.some(isInProgressInteraction)) {
        await activeTurnsPromise;
        if (!chat.isAlive() || chat.conversationKey !== key || seq !== reloadSeq) return false;
      }
      const liveRecord = turnStore.get(key);
      const { historicalTurns, ownedTurns } = partitionHistoryTurns(rawTurns, liveRecord);
      const ownedPrompt = ownedTurns.map((t) => stripNotices(t.prompt)).find(Boolean);
      if (ownedPrompt) {
        turnStore.hydratePrompt(key, ownedPrompt);
      }
      if (liveRecord) {
        const firstOwned = ownedTurns[0];
        if (firstOwned?.metadata?.turn_origin && !liveRecord.turnOrigin) {
          liveRecord.turnOrigin = firstOwned.metadata.turn_origin;
        }
        if (Array.isArray(firstOwned?.metadata?.wake_notices) && !liveRecord.wakeNotices) {
          liveRecord.wakeNotices = firstOwned.metadata.wake_notices;
        }
      }
      chat.turns = historicalTurns;
      chat.sessionEvents.setTurns(chat.turns);
      chat.sessionTitle = detail?.title || null;
      chat.sessionCustomTitle = detail?.custom_title || null;
      chat.sessionLastModel = [...rawTurns].reverse().find((t) => t.model)?.model
        || liveRecord?.model
        || null;
      if (initial) {
        const settings = detail?.settings;
        chat.sessionConnection = storedConnection(settings);
        const liveAlias = liveRecord?.model;
        chat.selection = chat.initialSelection(
          liveAlias && !settings?.alias && !settings?.model && chat.catalog.aliases?.some(({ name }) => name === liveAlias)
            ? { ...settings, alias: liveAlias } : settings,
          rawTurns,
        );
        chat.resetSettingsBaseline();
        chat.defaultAliasProblem = null;
        chat.loadingSelection = false;
        chat.syncSelectionRow();
        chat.renderAttachments();
      }
      chat.updateHeader();
      chat.renderTurns();
      chat.bindLiveTurn(key);
      chat.refreshInsights();
      void chat.sessionEvents.ensureAllEvents();
      await chat.syncHandoffBanner();
      chat.renderSessionList();
      chat.syncSendButton();
      return true;
    } catch (err) {
      if (initial) {
        await catalogReady;
        if (chat.isAlive() && chat.conversationKey === key && seq === reloadSeq) {
          chat.selection = chat.initialSelection();
          chat.loadingSelection = false;
          chat.syncSelectionRow();
          chat.renderAttachments();
          chat.syncSendButton();
          chat.messagesEl.replaceChildren(errorLine(`Could not load conversation: ${err.message}`));
          chat.bindLiveTurn(key);
          chat.refreshInsights();
        }
      }
      return false;
    }
  }

  const unsubscribeCompletedTurns = turnStore.onCompletedTurn((key, item) => {
    if (!chat.isAlive() || chat.conversationKey !== key) return;
    const alreadyInTurns = item?.interaction_id != null
      && chat.turns.some((turn) => turn.id === item.interaction_id);
    if (alreadyInTurns) return;
    if (item?.turn_id && knownTurnIds.has(item.turn_id)) return;
    if (initialLoadInFlight) return;
    void reloadConversation({ initial: false }).then((ok) => {
      if (ok && item?.turn_id) knownTurnIds.add(item.turn_id);
    });
  });

  agentsSync = createAgentsSync({
    getConversationKey: () => chat.conversationKey,
    getKnownTurnIds: () => knownTurnIds,
    markTurnKnown: (turnId) => { if (turnId) knownTurnIds.add(turnId); },
    onSummary: (conversations) => {
      sidebar.setAgentSummaries(conversations);
      const current = chat.conversationKey ? conversations[chat.conversationKey] : null;
      agentsPanel.updateSummary(current);
    },
    onConversationAgents: (key, detail) => {
      if (chat.conversationKey === key) {
        agentsPanel.updateConversation(key, detail);
        chat.updateConversationAgents?.(detail);
      }
    },
    onReloadConversation: async (key) => {
      if (chat.conversationKey !== key) return false;
      if (initialLoadInFlight) await initialLoadInFlight;
      if (!chat.isAlive() || chat.conversationKey !== key) return false;
      const ok = await reloadConversation({ initial: false });
      if (ok) void chat.loadSessions();
      return ok;
    },
    isAlive: chat.isAlive,
  });

  const tasks = [
    catalogReady,
    sessionsPromise,
    catalogReady.then(() => sidebar.loadProjects()),
    activeTurnsPromise,
  ];
  if (chat.conversationKey) {
    initialLoadInFlight = reloadConversation({ initial: true }).finally(() => {
      initialLoadInFlight = null;
    });
    tasks.push(initialLoadInFlight);
  } else {
    chat.renderWelcome();
  }
  await Promise.allSettled(tasks);
  if (chat.isAlive()) {
    agentsSync.start();
  }

  return function cleanup() {
    disposed = true;
    reloadSeq += 1;
    unsubscribeSessionEvents();
    unsubscribeCompletedTurns();
    agentsSync.cleanup();
    agentsPanel.cleanup();
    sidebar.cleanup();
    chat.conversationCleanup?.();
    chat.closeSelectionPopup?.();
    chat.streamCleanup?.();
    // Leaving Chat clears the attribute in the router's navigate hook; doing it here would race a newer Chat page.
    scrollbar.stop();
    turnStore.setOpenConversation(null);
  };
}
