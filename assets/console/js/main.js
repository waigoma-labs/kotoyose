// Entry point: wires the router (core) to the shell (sidebar + side peek) and the pages.
// Every navigation reloads /admin/config and re-renders the shell, except a move within a page that handles it itself
// (another entry of a list page), which keeps the shell and only updates the sidebar counts.

import { api } from "./core/api.js";
import { hasDesktopIpc } from "./core/desktop-bridge.js";
import { el } from "./core/dom.js";
import { t } from "./core/i18n.js";
import { lastChatHash, rememberChat, startupChatHash } from "./core/last-chat.js";
import { lazyPage, prefetchPages } from "./core/lazy-page.js";
import { push } from "./core/push.js";
import { createRouter } from "./core/router.js";
import { NARROW, matches } from "./core/screen.js";
import { forgetProgram, listenForNewProgram, listenForNotificationClicks, registerServiceWorker } from "./core/service-worker.js";
import { isTouchInput } from "./core/touch.js";
import { hasUnsavedWork, watchEdits } from "./core/unsaved.js";
import { forgetMenu } from "./components/left-menus.js";
import { refreshNavCounts, setNavCount, renderSidebar } from "./components/nav.js";
import {
  beginPeekRender,
  captureTriggerFocus,
  closePeek,
  confirmDiscardChanges,
  destroyPeek,
  isPeekDirty,
  isPeekOpen,
  restoreTriggerFocus,
  wasPeekReused,
} from "./components/peek.js";
import { startConsoleUpdate } from "./components/console-update.js";
import { mountSwipe } from "./components/swipe.js";
import { startDesktopUpdates } from "./components/update-notice.js";
import { startAttentionFeed } from "./pages/chat/attention-link.js";
import { renderChat } from "./pages/chat/index.js";
import { notifications } from "./pages/chat/notifications.js";
import { clearFocusUnlessChat } from "./pages/chat/focus-mode.js";
import { renderSettings, settingsHash, settingsSection, SETTINGS_GROUPS } from "./pages/settings/index.js";

const PAGES = {
  dashboard: lazyPage(() => import("./pages/dashboard/index.js"), "renderDashboard"),
  settings: renderSettings,
  start: lazyPage(() => import("./pages/start/index.js"), "renderStart"),
  chat: renderChat,
  providers: lazyPage(() => import("./pages/providers/index.js"), "renderProviders"),
  children: lazyPage(() => import("./pages/children/index.js"), "renderChildren"),
  combos: lazyPage(() => import("./pages/combos/index.js"), "renderCombos"),
  aliases: lazyPage(() => import("./pages/aliases/index.js"), "renderAliases"),
  models: lazyPage(() => import("./pages/models/index.js"), "renderModels"),
  engines: () => { location.replace("#/models"); },
  toolsets: lazyPage(() => import("./pages/toolsets/index.js"), "renderToolsets"),
  places: lazyPage(() => import("./pages/places/index.js"), "renderPlaces"),
  prompts: lazyPage(() => import("./pages/prompts/index.js"), "renderPrompts"),
  skills: lazyPage(() => import("./pages/skills/index.js"), "renderSkills"),
  mcps: lazyPage(() => import("./pages/mcps/index.js"), "renderMcps"),
  sources: lazyPage(() => import("./pages/sources/index.js"), "renderSources"),
  usage: lazyPage(() => import("./pages/usage/index.js"), "renderUsage"),
  imports: lazyPage(() => import("./pages/imports/index.js"), "renderImports"),
  executions: lazyPage(() => import("./pages/executions/index.js"), "renderExecutions"),
};

async function handleSignOut() {
  // While the session still holds: a signed out device must get no more notifications.
  await push.signOut();
  await forgetProgram();
  try {
    await api.logout();
  } catch (error) {
    // Navigate to login even if the session already expired.
  }
  location.assign("/admin/login");
}

async function load() {
  const [configResult, sessionResult] = await Promise.allSettled([api.config(), api.session()]);
  return {
    config: configResult.status === "fulfilled" ? configResult.value : null,
    configError: configResult.status === "rejected" ? configResult.reason : null,
    session: sessionResult.status === "fulfilled" ? sessionResult.value : null,
  };
}

let host = null;
let sidebar;
let consoleHash = "#/dashboard";
let hostRequest = 0;

async function refreshHost() {
  const request = ++hostRequest;
  try {
    const view = await api.hostUpdate({ redirectOnUnauthorized: false });
    if (request === hostRequest) {
      host = view;
      sidebar?.setHost(host);
    }
  } catch {
    // The Console remains usable when host update information cannot be loaded.
  }
}

/** How many chats are at work, as the menu shows it: nothing for none. */
let runningChats = "";

/** Draw the sidebar and an empty #main. Without the configuration no page can render, so say why and stop. */
function frame({ page, rest, data: { config, configError, session } }) {
  const counts = { attention: undefined, running: runningChats };
  if (page !== "settings") consoleHash = location.hash;
  const main = el("main", { class: "main", id: "main" });
  sidebar?.dispose();
  sidebar = renderSidebar({
    current: page, config, counts, host, session, onSignOut: handleSignOut,
    settingsGroups: SETTINGS_GROUPS, section: settingsSection(rest[0]).key,
    // A chat gets its address after its page was drawn, so a way back to Chat asks for the newest one.
    consoleHash: consoleHash.startsWith("#/chat") ? lastChatHash() : consoleHash,
    chatHash: page === "chat" ? undefined : lastChatHash(),
  });
  document.getElementById("app").replaceChildren(sidebar, main);
  sidebar.menu.resume();
  if (configError) {
    destroyPeek();
    forgetMenu();
    main.append(el("p", { class: "error", role: "alert" },
      t`Could not load the configuration: ${configError.message}`));
    return null;
  }
  return { main, context: { config, counts, refreshHost } };
}

/** Keep the drawn shell for a move the shown page handles itself; without the configuration, draw it again. */
function reuseFrame({ page, data: { config, configError } }) {
  if (configError || !sidebar?.isConnected) return null;
  if (page !== "settings") consoleHash = location.hash;
  sidebar.closeAccountMenu();
  refreshNavCounts(config);
  return { config, counts: { attention: undefined }, refreshHost };
}

let currentPageKey;
const router = createRouter({
  pages: PAGES,
  fallback: "dashboard",
  redirects: {
    machine: "settings/advanced",
    endpoint: "settings/apps",
    secrets: "settings/secrets",
    limits: "settings/limits",
  },
  canonicalHash: ({ page, rest }) => (page === "settings" ? settingsHash(location.hash, rest) : undefined),
  load,
  frame,
  reuseFrame,
  hooks: {
    // Unsaved edits in the side peek: ask before a link, Back or a typed address leaves them.
    beforeNavigate() {
      const leave = !isPeekDirty() || confirmDiscardChanges();
      if (!leave) forgetMenu();
      return leave;
    },
    navigate({ page, rest }) {
      if (page === "chat") rememberChat(location.hash);
      else forgetMenu();
      const pageKey = page === "settings" ? `settings/${settingsSection(rest[0]).key}` : page;
      captureTriggerFocus();
      clearFocusUnlessChat(page);
      if (currentPageKey && currentPageKey !== pageKey) destroyPeek();
      currentPageKey = pageKey;
    },
    beforePage: beginPeekRender,
    missingPage: destroyPeek,
    // A page that did not reopen the peek this render leaves it closed, and focus goes back to its trigger.
    afterPage(main) {
      if (wasPeekReused()) return;
      if (isPeekOpen()) closePeek({ force: true, skipOnClose: true });
      else restoreTriggerFocus(main);
    },
  },
});

// Reloading or closing the tab with unsaved edits gets the browser's own warning.
window.addEventListener("beforeunload", (event) => {
  if (!isPeekDirty()) return;
  event.preventDefault();
  event.returnValue = "";
});

document.addEventListener("keydown", (event) => {
  if (event.defaultPrevented || !event.ctrlKey || event.altKey || event.metaKey || event.shiftKey || event.key !== ",") return;
  event.preventDefault();
  if (!/^#\/settings(?:[/?]|$)/.test(location.hash)) location.hash = "#/settings/general";
});

// Before the first page is drawn, so that everything typed from here on is noted.
watchEdits();
startDesktopUpdates();
// The Chat page swipes its own drawers; there this one only closes the menu that its switch brought in.
mountSwipe(document.getElementById("app"), {
  enabled: () => isTouchInput() && matches(NARROW) && Boolean(sidebar) && (currentPageKey !== "chat" || sidebar.menu.isOpen()),
  state: () => ({ leftOpen: sidebar.menu.isOpen(), rightOpen: false }),
  actions: { "open-left": () => sidebar.menu.open(), "close-left": () => sidebar.menu.close() },
  drag: (action) => (action.endsWith("-left") ? sidebar.menu.drag() : null),
});
const consoleUpdate = startConsoleUpdate({
  isHidden: () => notifications.isHidden(), onVisibilityChange: (handler) => notifications.onVisibilityChange(handler),
});
refreshHost();
// The desktop app always starts at the new chat: go on where its window was closed.
if (hasDesktopIpc() && location.hash === "#/chat") history.replaceState(history.state, "", startupChatHash());
router.start();
// What needs the owner: the marks in the conversation list and, inside the desktop app, its badge.
let hostInstance = null;
startAttentionFeed({
  onConsole({ version, instance }) {
    consoleUpdate.seen(version);
    // The Host was restarted: what the menu says about it is from before.
    if (hostInstance && instance && instance !== hostInstance) void refreshHost();
    hostInstance = instance ?? hostInstance;
  },
  onRunning(count) {
    runningChats = count || "";
    setNavCount("chat", runningChats);
  },
});
registerServiceWorker();
listenForNotificationClicks();
listenForNewProgram({ unsaved: hasUnsavedWork });
void push.reconcile();
prefetchPages(() => import("./pages/dashboard/index.js"));
