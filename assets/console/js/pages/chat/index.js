// Thin composition root for the Console Chat page.
// Session turn assembly, bounded event caching, and metric aggregation live in ./session-events.js.

import { stripNotices } from "./agent-notice.js";
import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { isTouchInput } from "../../core/touch.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { errorLine, loadingState } from "../../components/states.js";
import { mountAgentsPanel } from "./agents-panel.js";
import { mountCommandsPanel } from "./commands-panel.js";
import { tasksPanelNode } from "./tasks-panel.js";
import { createAgentsSync } from "./agents-sync.js";
import { mountAgentsToggle } from "./agents-toggle.js";
import { mountChangesPanel } from "./changes-panel.js";
import { mountContextPanel } from "./context-panel.js";
import { noteHasFiles } from "./file-attachments.js";
import { mountFilePanel } from "./file-panel.js";
import { mountMemoPanel, mountMemoToggle } from "./memo-panel.js";
import { createMemoSync } from "./memo-sync.js";
import { mountSideChatPanel } from "./side-panel.js";
import { createSideSync } from "./side-sync.js";
import { applyFocusMode, setFocusMode, trackScrollbarWidth, watchPhone } from "./focus-mode.js";
import { newestInteractionId, parseRoute, preferredModel } from "./helpers.js";
import { mountSidePane } from "./side-pane.js";
import { forkConversation } from "./rewind.js";
import { lastAgentSummary, mountSidebar } from "./sidebar.js";
import { mountComposer } from "./composer.js";
import { mountConversation } from "./conversation.js";
import { forgetConversation, keepConversation, keptConversation, sameTurns, shownPage } from "./conversation-cache.js";
import { activeDraftKey, draftKey, loadDraft } from "./draft-store.js";
import { historyPageSize } from "./history-paging.js";
import { createHistoryLoader } from "./history-loader.js";
import { createSessionEventsStore } from "./session-events.js";
import { mountStatusBar } from "./status-bar.js";
import { mountStream } from "./stream.js";
import { mountTabs } from "./tabs.js";
import { mountTrajectory } from "./trajectory.js";
import { createViewSwitch } from "../../components/view-switch.js";
import { provideMenu, showMenu } from "../../components/left-menus.js";
import { guideHash, isUntouched } from "../start/model.js";
import { mountSwipe } from "../../components/swipe.js";
import { PHONE, matches } from "../../core/screen.js";
import { isBackgroundChild, isInProgressInteraction, partitionHistoryTurns } from "./turn-status.js";
import { initialSelection, requestFields, storedConnection } from "./selection/selection-model.js";
import { turnStore } from "./turn-store.js";
import { createTitlePoll } from "./title-poll.js";
import { createHostSync } from "./host-sync.js";

export async function renderChat(main, { config, rest, query = null }) {
  // The desktop app opens at the last chat, even one of a Host that was installed anew. With nothing set up it cannot
  // answer, so the guide comes first.
  const guide = rest.length && !isUntouched(config) ? null : guideHash(config);
  if (guide) {
    location.replace(guide);
    return undefined;
  }
  const chat = { main, config, rest };
  main.classList.add("main--wide", "main--chat");
  const initialRoute = parseRoute(rest);
  // "Fork" chosen on a row that was not open travels in the link (`?fork=1`); it is read once and dropped from the address.
  const forkRequested = query?.get?.("fork") === "1";
  if (forkRequested && globalThis.history?.replaceState) {
    globalThis.history.replaceState(globalThis.history.state, "", String(globalThis.location?.hash ?? "").replace(/\?fork=1$/, ""));
  }

  let disposed = false;
  let lastEventsError = null;
  let reloadSeq = 0;
  let initialLoadInFlight = null;
  // The newest page last read from the Host, for the conversation cache.
  let lastRead = null;
  const knownTurnIds = new Set();

  chat.conversationKey = initialRoute.conversationKey;
  chat.sourceProvider = initialRoute.provider;
  chat.sourceRuntimeSessionId = initialRoute.runtimeSessionId;
  chat.sessionTitle = null;
  chat.sessionCustomTitle = null;
  chat.sessionAutoTitle = null;
  chat.turns = [];
  chat.sessionLastModel = null;
  chat.attachments = [];
  chat.isAlive = () => !disposed && main.isConnected;
  chat.titlePoll = createTitlePoll(chat);
  chat.syncFromHost = createHostSync(chat);
  chat.sessionEvents = createSessionEventsStore();
  // Only the newest turns are on the screen; the older ones are read by the "Load older turns" row, Rewind and Fork.
  chat.history = createHistoryLoader(chat, { onCursorLost: () => reloadConversation({ fresh: true }) });

  const catalogRead = Promise.allSettled([api.componentsCatalog()]);
  // Only the headings of the saved aliases in the model menu need the tags: nothing waits for them.
  api.tags().then((tags) => { chat.tags = tags; }, () => { chat.tags = null; });
  // カタログの取得中も既存の会話とサイドバーを表示する。
  chat.catalog = {
    aliases: Object.keys(config?.aliases ?? {}).sort().map((name) => ({ name })),
  };
  chat.initialSelection = (settings, turns, { fresh = false } = {}) => initialSelection({
    catalog: chat.catalog, fresh, sessionSettings: settings, turns, preferred: preferredModel(),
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
  const changesPanel = mountChangesPanel();
  const filePanel = mountFilePanel();
  // The side pane needs the agents panel and is needed by it (its buttons), so refreshInsights reaches it through this.
  let sidePane = null;
  let agentsSync = null;
  let tasksShown = false;
  const agentsToggle = mountAgentsToggle({ onToggle: (opener) => sidePane.togglePanel("agents", opener) });
  const commandsPanel = mountCommandsPanel({
    onCancelCommand: async (commandId) => {
      await api.cancelChatCommand(chat.conversationKey, commandId);
      agentsSync?.refreshNow();
    },
  });
  const agentsPanel = mountAgentsPanel({
    onApprovalNeeded: () => sidePane.autoOpen("agents"),
    onCancelAgent: async (taskId) => {
      await api.cancelAgent(taskId);
      agentsSync?.refreshNow();
    },
    onDecideApproval: async (requestId, decision, answers) => {
      await (answers ? api.decideChatApproval(requestId, decision, answers) : api.decideChatApproval(requestId, decision));
      agentsSync?.refreshNow();
    },
  });

  let memoShown = false;
  const memoToggle = mountMemoToggle({ onToggle: (opener) => sidePane.togglePanel("memo", opener) });
  const memoPanel = mountMemoPanel({
    onAdd: (item) => memoSync.add(item),
    onUpdate: (id, change) => memoSync.update(id, change),
    onRemove: (id) => memoSync.remove(id),
    onClearDone: () => memoSync.clearDone(),
  });
  const memoSync = createMemoSync({
    getKey: () => chat.conversationKey,
    getUnsavedKey: () => chat.unsavedKey,
    isAlive: chat.isAlive,
    onState: (state) => {
      memoPanel.update(state);
      memoToggle.update(state.open);
      sidePane?.refresh();
    },
  });

  // A side answer taken into the message box: after what is typed there, and never sent.
  chat.appendToMessage = (text) => {
    const box = chat.textarea;
    box.value = box.value.trim() ? `${box.value.replace(/\n+$/, "")}\n\n${text}` : text;
    box.dispatchEvent(new Event("input"));
  };
  const sidePanel = mountSideChatPanel({
    onSend: (text) => void sideSync.send(text),
    onStop: () => void sideSync.stop(),
    onRetry: (id) => void sideSync.retry(id),
    onReconnect: () => void sideSync.reconnect(),
    onReload: () => void sideSync.refresh(),
    onNew: () => void sideSync.reset(),
    onDraft: (text) => sideSync.setDraft(text),
    onChoose: (choice) => sideSync.choose(choice),
    onWeb: (on) => sideSync.setWeb(on),
    onAdd: (text) => chat.appendToMessage(text),
  });
  const sideSync = createSideSync({
    getKey: () => chat.conversationKey,
    getUnsavedKey: () => chat.unsavedKey,
    isAlive: chat.isAlive,
    onState: (state) => {
      sidePanel.update(state);
      sidePane?.refresh();
    },
  });

  let tabs;
  chat.refreshInsights = () => {
    if (!chat.isAlive() && main.children.length === 0) return;
    // Every change of conversation ends up here; the memo and the side chat follow it.
    memoSync.sync();
    sideSync.sync();
    const metrics = chat.sessionEvents.getMetrics(chat.conversationKey);
    statusBar.update(metrics);
    chat.updateContextMeter?.(metrics.context);
    chat.syncWorkingWorktree?.(metrics.turnSummaries);
    const older = { olderNotLoaded: chat.history.hasOlder(), turnOffset: chat.history.olderCount() };
    if (tabs?.activeTab() === "trajectory") trajectory.update(metrics.turnSummaries, older);
    if (tabs?.activeTab() === "context") contextPanel.update(metrics);
    // Changes is worked out only while the pane is open: its tab and the counts of the "+" menu show the result.
    if (sidePane?.isOpen()) {
      changesPanel.update(metrics.turnSummaries, older);
      sidePane.refresh();
    }
    if (metrics.eventsError !== lastEventsError) {
      lastEventsError = metrics.eventsError;
      if (lastEventsError) {
        chat.errorArea.replaceChildren(errorLine(t`Could not load turn events: ${lastEventsError}`));
      } else {
        chat.errorArea.replaceChildren();
      }
    }
  };

  // The events of the turns loaded (never of older pages not read yet) give each past turn its steps, Thinking rows,
  // Activity label and run target, and feed the Trajectory and Changes. Read at open and with each older page
  // (on a phone when a turn comes near the screen), and by the tabs.
  chat.ensureInsightEvents = () => {
    if (chat.isAlive()) void chat.sessionEvents.ensureAllEvents();
  };

  const unsubscribeSessionEvents = chat.sessionEvents.subscribe(() => {
    if (!chat.isAlive()) return;
    chat.scheduleHydration?.();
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
        chat.ensureInsightEvents();
      }
    },
  });

  chat.resetPanels = () => {
    lastEventsError = null;
    reloadSeq += 1;
    knownTurnIds.clear();
    chat.sessionEvents.reset();
    chat.history.reset();
    trajectory.reset();
    tabs.reset();
    agentsPanel.reset(null);
    commandsPanel.reset(null);
    // The panel dropped its decision history with the conversation, so the sync must read it again when one is shown.
    agentsSync?.resetDecisions();
    changesPanel.reset();
    sidePane?.resetForConversation();
    chat.updateConversationAgents?.(null);
    syncAgentsCue();
    chat.refreshInsights();
  };

  // Focus view: only an attribute on <html> changes, so the composer and the running stream stay mounted.
  let focusOn = applyFocusMode();
  function showFocus(on) {
    if (on === focusOn) return;
    focusOn = on;
    viewSwitch.sync();
    sidebar.syncFocus();
    placeTabs();
    chat.syncTitle();
    syncAgentsCue();
  }
  const stopWatchingPhone = watchPhone(() => { if (chat.isAlive()) showFocus(applyFocusMode()); });
  chat.isFocus = () => focusOn;
  // At the top left of the chat list pane. On a phone, where the pane is a drawer, it shows the Console's menu there.
  const viewSwitch = createViewSwitch({
    views: [
      { id: "console", icon: "console", label: t("Console view") },
      { id: "chat", icon: "chat", label: t("Focus view") },
    ],
    current: () => (focusOn ? "chat" : "console"),
    choose: (view) => {
      if (matches(PHONE)) {
        sidebar.drawer.close({ slide: false });
        showMenu("console", { returnTo: sidebar.drawer.toggle });
        return;
      }
      setFocusMode(view === "chat");
      showFocus(view === "chat");
      viewSwitch.focusCurrent();
    },
  });

  // Narrow view only (chat.css): the sidebar's "New chat" row is behind the drawer there.
  const newChatButton = el("button", {
    type: "button", class: "chat-icon-btn chat-focus-new", "aria-label": t("New chat"), title: t("New chat"),
    onclick: () => sidebar.startNewChat(),
  }, icon("compose"));

  sidebar.topControls.append(viewSwitch.node);
  // When the header has no room for Executions and Tasks (a phone, or a chat column squeezed by the pane), the ... menu
  // offers them. chat.css hides them under the same width with
  // `@container chatstage (max-width: 559px)`; a container query measures the content box, which is `clientWidth` here
  // (the stage has a border but no padding), so both sides cut at the same pixel.
  const COLLAPSE_BELOW_PX = 560;
  const isHeaderTight = () => matches(PHONE) || (stage.clientWidth > 0 && stage.clientWidth < COLLAPSE_BELOW_PX);
  // The focus view has no Tasks button to begin with: its side pane's toggle carries the cue.
  const areTasksInMenu = () => !focusOn && isHeaderTight();
  chat.menuExtras = () => {
    if (!isHeaderTight()) return [];
    const items = [{ label: t("Executions"), action: () => { location.hash = chat.execLink.getAttribute("href"); } }];
    if (areTasksInMenu()) {
      const agents = agentsPanel.badge();
      const label = agents.count > 0
        ? t`Tasks (${agents.count} running${agents.tone === "attention" ? t(", needs approval") : ""})` : t("Tasks");
      items.push({ label, action: () => sidePane.togglePanel("agents", chat.headerMenuControl.trigger) });
    }
    return items;
  };
  // The composer's context ring opens the Context tab.
  chat.openContext = () => tabs.select("context");

  const headerMain = el("div", { class: "chat-header-main" }, chat.titleWrap, chat.headerModel);
  const headerRight = el("div", { class: "chat-header-right" }, chat.execLink, agentsToggle.node, memoToggle.node);
  sidePane = mountSidePane({
    panels: [
      { id: "changes", label: t("Changes"), icon: "diff", node: changesPanel.node, summary: () => changesPanel.summary(), touchOnScroll: true },
      { id: "agents", label: t("Background tasks"), icon: "agents", summary: () => agentsPanel.summary(),
        node: tasksPanelNode({ agents: agentsPanel.node, commands: commandsPanel.node }) },
      { id: "file", label: t("File"), icon: "file", node: filePanel.node, summary: () => filePanel.summary() },
      { id: "memo", label: t("Memo"), icon: "list", node: memoPanel.node, summary: () => memoPanel.summary() },
      { id: "side", label: t("Side chat"), icon: "chat", node: sidePanel.node, summary: () => sidePanel.summary() },
    ],
    getKey: () => chat.conversationKey,
    // One drawer at a time on a phone: the chat list makes way for the pane.
    beforeDrawer: () => sidebar.drawer.close(),
    onChange: ({ open, panel }) => {
      agentsToggle.setShowing(open && panel === "agents");
      if (open && panel === "file") filePanel.shown();
      // The command list and the decision history are read only while the panel is on screen: catch up at the moment it
      // comes on screen.
      const shown = open && panel === "agents";
      if (shown && !tasksShown) agentsSync?.refreshNow();
      tasksShown = shown;
      const memo = open && panel === "memo";
      memoToggle.setShowing(memo);
      if (memo && !memoShown) void memoSync.refresh();
      memoShown = memo;
      sideSync.setShown(open && panel === "side");
      if (open) chat.ensureInsightEvents?.();
      chat.refreshInsights?.();
    },
  });
  // A `file:` link in a reply: the File tab opens (as when the owner opens it) and loads that file from the chat's place.
  chat.openFileLink = (ref, event, place = chat.currentPlace?.() ?? null) => {
    void filePanel.open({ place, path: ref.path, line: ref.line });
    sidePane.show("file", { opener: event?.currentTarget ?? null });
  };
  headerRight.append(sidePane.toggle);
  agentsToggle.update(agentsPanel.badge());
  const header = el("header", { class: "card-head chat-header" },
    // The ... menu follows the title in both views, so the tab order is the visual order.
    el("div", { class: "chat-header-left" }, sidebar.drawer.toggle,
      headerMain, chat.headerMenu, newChatButton, chat.settingsMeta),
    headerRight);
  const stage = el("section", { class: "card chat-stage", "aria-label": t("Active conversation") },
    header,
    chat.handoffBanner,
    chat.errorArea,
    tabs.panelsWrap,
    chat.composerForm,
    statusBar.node);
  // The tab list sits on its own row under the header in both views. A new chat has nothing to switch between, so the
  // focus view shows no tabs then.
  function placeTabs() {
    chat.handoffBanner.before(tabs.tablist);
    syncTabsVisible();
    scrollbar.measure();
  }
  // A new chat in the focus view has no tabs; leaving a non-Chat tab selected there would hide the only content with no
  // way back, so the selection returns to Chat (the console view keeps its tabs and its selection).
  function syncTabsVisible() {
    const hide = focusOn && !chat.conversationKey;
    tabs.tablist.hidden = hide;
    if (hide && tabs.activeTab() !== "chat") tabs.reset();
  }
  // A new chat (no conversation yet) is a different page in the focus view: the desk sits up.
  // Only this attribute changes when the first message goes out, so the textarea is never rebuilt.
  chat.syncStageMode = () => {
    if (!chat.conversationKey && !chat.rewindDraft) stage.setAttribute("data-new", "");
    else stage.removeAttribute("data-new");
    syncTabsVisible();
  };

  const layout = el("div", { class: "chat-layout" },
    sidebar.drawer.backdrop,
    sidebar.node,
    stage,
    sidePane.backdrop,
    sidePane.node);
  const scrollbar = trackScrollbarWidth(chat.messagesEl, stage);
  main.replaceChildren(layout);
  turnStore.setOpenConversation(chat.conversationKey);
  tabs.restore(chat.conversationKey);
  placeTabs();
  sidePane.bindLayout(layout, stage);
  sidebar.drawer.resume();
  const withdrawMenu = provideMenu("chat", sidebar.drawer.open);
  // Where the chat list and the side pane lie over the chat (chat.css), a swipe on a touch device moves them.
  const stopSwipe = mountSwipe(layout, {
    enabled: () => isTouchInput() && matches(PHONE),
    state: () => ({ leftOpen: sidebar.drawer.isOpen(), rightOpen: sidePane.isOpen() }),
    actions: {
      "open-left": () => sidebar.drawer.open(),
      "close-left": () => sidebar.drawer.close(),
      "open-right": () => sidePane.show(null, { opener: sidePane.toggle }),
      "close-right": () => sidePane.close({ restoreFocus: true }),
    },
    drag: (action) => (action.endsWith("-left") ? sidebar.drawer.drag() : sidePane.drag()),
  });
  if (chat.restoreConversationDraft?.()) {
    chat.fitTextarea();
    chat.renderAttachments();
  }
  chat.syncSelectionRow();
  chat.updateHeader();
  chat.syncSendButton();
  chat.refreshInsights();

  sidebar.syncFocus({ render: false });
  sidebar.restore();
  const sessionsPromise = chat.loadSessions();
  const activeTurnsPromise = turnStore.syncActiveTurns();
  const catalogReady = catalogRead.then(([catalogResult]) => {
    if (!chat.isAlive()) return;
    if (catalogResult.status === "fulfilled") chat.catalog = catalogResult.value;
    else chat.errorArea.append(errorLine(t`Could not load selection catalog: ${catalogResult.reason.message}`));
    if (initialRoute.conversationKey) return;
    chat.selection = chat.newChatSelection();
    chat.loadingSelection = false;
    const key = loadDraft(activeDraftKey()) ? activeDraftKey() : draftKey(null);
    if (chat.restoreDraft?.(key)) chat.syncDraftView();
    chat.syncSelectionRow();
    chat.renderAttachments();
    chat.renderWelcome();
    chat.syncSendButton();
  });

  // Draws what this conversation showed when it was last open, until the Host's answer arrives. It is only a view:
  // sending, Rewind and Fork wait for the answer (`loadingSelection`), and nothing is reported as read.
  function showKept(key) {
    const kept = keptConversation(key);
    if (!kept) return false;
    const { detail } = kept;
    chat.catalog = kept.catalog;
    chat.sessionEvents.seedEvents(kept.events);
    const latest = chat.history.applyLatest(detail, { fresh: true });
    chat.handoff = detail.handoff ?? latest.legacyHandoff;
    chat.rewindContext = detail.rewind_context ?? [];
    chat.showDelegatedFrom(latest.delegatedFrom);
    chat.turns = partitionHistoryTurns(latest.turns, turnStore.get(key)).historicalTurns;
    chat.sessionEvents.setTurns(chat.turns, { totals: detail.totals ?? null });
    chat.sessionTitle = detail.title || null;
    chat.sessionCustomTitle = detail.custom_title || null;
    chat.sessionAutoTitle = detail.auto_title || null;
    chat.sessionLastModel = chat.turns.findLast((turn) => turn.model)?.model ?? null;
    chat.selection = chat.initialSelection(detail.settings, chat.turns);
    chat.syncSelectionRow();
    chat.updateHeader();
    chat.renderTurns();
    chat.bindLiveTurn(key);
    void chat.restoreScroll();
    return true;
  }

  function keepShown() {
    const key = chat.conversationKey;
    if (!key || lastRead?.key !== key) return;
    const detail = shownPage(lastRead.detail, chat.turns);
    const ids = (detail?.turns ?? []).map((turn) => turn.id).filter((id) => id != null);
    keepConversation(key, {
      detail: detail && {
        ...detail, title: chat.sessionTitle, custom_title: chat.sessionCustomTitle, auto_title: chat.sessionAutoTitle,
      },
      events: chat.sessionEvents.completeEvents(ids),
      catalog: chat.catalog,
    });
  }

  // `fresh` reads the conversation again from its newest page and drops the older turns loaded before (the server
  // no longer knew the cursor); otherwise the newest page is joined onto what is loaded.
  async function reloadConversation({ initial = false, fresh = false } = {}) {
    const key = chat.conversationKey;
    if (!key || !chat.isAlive()) return false;
    const seq = ++reloadSeq;
    const keptShown = initial && showKept(key);
    if (initial && !keptShown) chat.messagesEl.replaceChildren(loadingState(t("Loading conversation…")));
    try {
      const [detail] = await Promise.all([
        api.sessionDetail(key, {
          provider: chat.sourceProvider, runtimeSessionId: chat.sourceRuntimeSessionId, limit: historyPageSize(),
        }),
        catalogReady,
      ]);
      if (!chat.isAlive() || chat.conversationKey !== key || seq !== reloadSeq) return false;
      // リロード直後など turnStore がまだ空で進行中ターンを含む場合、syncActiveTurns 完了を待ってから照合する。
      if (initial && !turnStore.get(key) && (detail?.turns ?? []).some(isInProgressInteraction)) {
        await activeTurnsPromise;
        if (!chat.isAlive() || chat.conversationKey !== key || seq !== reloadSeq) return false;
      }
      const latest = chat.history.applyLatest(detail, { fresh: (initial && !keptShown) || fresh });
      lastRead = { key, detail };
      const contextBefore = JSON.stringify([chat.handoff ?? null, chat.rewindContext]);
      noteHasFiles(chat, key, detail?.has_files);
      const rawTurns = latest.turns;
      chat.handoff = detail?.handoff;
      chat.rewindContext = detail?.rewind_context ?? [];
      if (!chat.handoff && latest.legacyHandoff) chat.handoff = latest.legacyHandoff;
      chat.showDelegatedFrom(latest.delegatedFrom);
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
        if (Number.isInteger(firstOwned?.metadata?.queued) && !liveRecord.queued) {
          liveRecord.queued = firstOwned.metadata.queued;
        }
        if (isBackgroundChild(firstOwned?.metadata)) liveRecord.backgroundChild = true;
        // Rewind がこの turn のファイルを札に戻せるようにする。
        if (Array.isArray(firstOwned?.metadata?.attached_files) && !liveRecord.attachedFiles) {
          liveRecord.attachedFiles = firstOwned.metadata.attached_files;
        }
      }
      // The kept view already shows exactly this: it stays, with the reader's scroll position and opened rows.
      const unchanged = keptShown && chat.turns.length > 0 && sameTurns(chat.turns, historicalTurns)
        && contextBefore === JSON.stringify([chat.handoff ?? null, chat.rewindContext]);
      if (!unchanged) {
        if (keptShown) chat.rememberScroll();
        chat.turns = historicalTurns;
      }
      // What the page now shows is read: tell the Host (in view; otherwise when the window comes back).
      turnStore.noteHistory(key, newestInteractionId(rawTurns));
      // The turns and the server's totals change together: each turn says whether the totals hold it already.
      chat.sessionEvents.setTurns(chat.turns, { totals: detail?.totals ?? null });
      chat.sessionTitle = detail?.title || null;
      chat.sessionCustomTitle = detail?.custom_title || null;
      chat.sessionAutoTitle = detail?.auto_title || null;
      if (detail?.auto_title_state === "pending") chat.titlePoll.start();
      chat.sessionLastModel = [...rawTurns].reverse().find((t) => t.model)?.model
        || liveRecord?.model
        || null;
      if (initial) {
        const settings = detail?.settings && { ...detail.settings, ...chat.folderFlags.get(key) };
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
      if (!unchanged) chat.renderTurns();
      chat.bindLiveTurn(key);
      if (initial && !unchanged) void chat.restoreScroll();
      chat.refreshInsights();
      // A phone, often on a slow line, reads the events of a turn when it comes near the screen (see renderTurns).
      if (!isTouchInput()) chat.ensureInsightEvents();
      await chat.syncHandoffBanner();
      chat.renderSessionList();
      chat.syncSendButton();
      // A turn this page did not stream has ended (the open itself is read by the change of conversation).
      if (!initial) void memoSync.refresh();
      return true;
    } catch (err) {
      if (initial) {
        await catalogReady;
        if (chat.isAlive() && chat.conversationKey === key && seq === reloadSeq) {
          forgetConversation(key);
          chat.turns = [];
          chat.sessionEvents.setTurns([]);
          chat.selection = chat.initialSelection();
          chat.loadingSelection = false;
          chat.syncSelectionRow();
          chat.renderAttachments();
          chat.syncSendButton();
          chat.messagesEl.replaceChildren(errorLine(t`Could not load conversation: ${err.message}`));
          chat.bindLiveTurn(key);
          chat.refreshInsights();
        }
      }
      return false;
    }
  }

  // 送れなかった Fork を元の会話へ戻すときに使う。
  chat.reloadConversation = reloadConversation;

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

  // Where the ... menu holds Tasks, its trigger says that something waits there, and an open menu shows the count.
  function syncAgentsCue() {
    const attention = agentsPanel.badge().tone === "attention";
    chat.headerMenuControl.setCue(attention && areTasksInMenu() ? t("agents need approval") : null);
    chat.headerMenuControl.refresh();
    agentsToggle.update(agentsPanel.badge());
    sidePane.setCue(attention ? t("agents need approval") : null);
    // A pane that opened only for an approval closes again once nothing is waiting (see side-pane.js).
    if (!attention) sidePane.releaseAuto();
    sidePane.refresh();
  }

  agentsSync = createAgentsSync({
    getConversationKey: () => chat.conversationKey,
    getKnownTurnIds: () => knownTurnIds,
    markTurnKnown: (turnId) => { if (turnId) knownTurnIds.add(turnId); },
    onSummary: (conversations) => {
      sidebar.setAgentSummaries(conversations);
      const current = chat.conversationKey ? conversations[chat.conversationKey] : null;
      agentsPanel.updateSummary(current);
      syncAgentsCue();
    },
    onConversationAgents: (key, detail) => {
      if (chat.conversationKey === key) {
        agentsPanel.updateConversation(key, detail);
        commandsPanel.setConversation(key, detail);
        chat.updateConversationAgents?.(detail);
        syncAgentsCue();
      }
    },
    onCommands: (key, list) => {
      if (chat.conversationKey !== key) return;
      commandsPanel.update(key, list);
    },
    // The list is read only while the Background tasks panel is on screen.
    isCommandsWanted: () => sidePane.current() === "agents",
    onDecisions: (key, list) => {
      if (chat.conversationKey === key) agentsPanel.updateDecisions(key, list);
    },
    isDecisionsWanted: () => sidePane.current() === "agents",
    onReloadConversation: async (key) => {
      if (chat.conversationKey !== key) return false;
      if (initialLoadInFlight) await initialLoadInFlight;
      if (!chat.isAlive() || chat.conversationKey !== key) return false;
      const ok = await reloadConversation({ initial: false });
      if (ok) void chat.loadSessions();
      return ok;
    },
    onQueue: () => chat.queue?.sync(),
    isBusy: () => chat.isStreaming?.() || chat.queue?.isEmpty() === false,
    isAlive: chat.isAlive,
  });

  // The poll starts after the conversation has loaded: until then the Tasks button shows the last known work.
  agentsPanel.updateSummary(lastAgentSummary(chat.conversationKey));
  syncAgentsCue();

  const tasks = [
    catalogReady,
    sessionsPromise,
    catalogReady.then(() => sidebar.loadProjects()),
    activeTurnsPromise,
  ];
  if (chat.conversationKey) {
    initialLoadInFlight = reloadConversation({ initial: true }).then(async (ok) => {
      // "Fork" chosen on a row that was not open: now that its turns are here, branch into the new conversation.
      // (`null`: the older turns could not be read; that failure is on the screen already.)
      const forked = forkRequested ? ok && await forkConversation(chat) : true;
      if (forked === false) {
        chat.errorArea.replaceChildren(errorLine(t("This conversation cannot be forked right now.")));
      }
    }).finally(() => {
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
    chat.titlePoll.stop();
    unsubscribeSessionEvents();
    unsubscribeCompletedTurns();
    agentsSync.cleanup();
    memoSync.cleanup();
    sideSync.cleanup();
    sidePanel.cleanup();
    sidePane.cleanup();
    stopSwipe();
    stopWatchingPhone();
    withdrawMenu();
    sidebar.cleanup();
    chat.saveDraft?.();
    chat.rememberScroll?.();
    keepShown();
    chat.composerCleanup?.();
    chat.conversationCleanup?.();
    chat.closeSelectionPopup?.();
    chat.streamCleanup?.();
    // Leaving Chat clears the attribute in the router's navigate hook; doing it here would race a newer Chat page.
    scrollbar.stop();
    turnStore.setOpenConversation(null);
  };
}
