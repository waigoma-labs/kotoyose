import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

function createMemoryStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => { map.set(k, String(v)); },
    removeItem: (k) => { map.delete(k); },
    clear: () => { map.clear(); },
  };
}
globalThis.sessionStorage = createMemoryStorage();
globalThis.localStorage = createMemoryStorage();

const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { createAgentsSync } = await load("pages/chat/agents-sync.js");
const { mountAgentsPanel } = await load("pages/chat/agents-panel.js");
const { mountCommandsPanel } = await load("pages/chat/commands-panel.js");

const main = el("main");
document.body.append(main);

const config = {
  aliases: {
    "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" },
  },
  connections: {
    "r-claude": { driver: "claude.agent-sdk" },
  },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);

function resetMocks() {
  globalThis.sessionStorage.clear();
  globalThis.localStorage.clear();
  turnStore._resetForTest();
  api.sessions = async () => ({ items: [], total: 0 });
  api.sessionDetail = async () => ({ title: "Chat", turns: [] });
  api.interactionEvents = async () => ({ items: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => ({
    agents: [],
    pending_notices: 0,
    chain: { count: 0, limit: 30, stopped: false },
    wake_error: null,
    parent_turn_id: null,
  });
  api.cancelAgent = async () => ({ status: "cancelled" });
  api.decideChatApproval = async () => ({ ok: true });
  api.handoffPreview = async () => ({
    handoff_turns_included: 0,
    handoff_turns_total: 0,
    preview_bytes: 0,
    handoff_truncated: false,
  });
}

function findAgentsToggle(root) {
  return root.all("button").find((b) => b.className.includes("chat-agents-toggle"));
}

const findSidePane = (root) => root.all("aside").find((a) => a.attributes.id === "chat-side-pane");
// One panel's own wrapper inside the pane: visible only while the pane is open on it.
const findPanel = (root, id) => {
  const wrapper = findSidePane(root).all("div").find((d) => d.className === "chat-side-panel" && d.getAttribute("data-panel") === id);
  return { get hidden() { return findSidePane(root).hidden || wrapper.hidden; }, wrapper, get textContent() { return wrapper.textContent; },
    all: (tag) => wrapper.all(tag) };
};
const findAgentsPanel = (root) => findPanel(root, "agents");
const findCommandsPanel = (root) => findPanel(root, "commands");
const findOpener = (root) => root.all("button").find((b) => b.className.split(" ").includes("chat-side-toggle"));
const sideButton = (root, kind, id) => findSidePane(root).all("button")
  .find((b) => b.className.split(" ").includes(kind) && b.getAttribute("data-panel") === id);
const stopButtonsOf = (panel) => panel.all("button").filter((b) => b.className.includes("chat-agent-stop"));
// Saved tabs from an earlier visit: the side button then opens the pane on Commands.
const saveCommandsTab = () => globalThis.localStorage.setItem(
  "kotoyose.chat.sidePane.tabs", JSON.stringify({ tabs: ["agents", "commands"], active: "commands" }));

test("the Agents button opens the pane on Agents, closes it again, and the state is remembered", async () => {
  resetMocks();
  const cleanup1 = await renderChat(main, { config, rest: ["chat:agents-1"] });
  await flush();

  const toggle1 = findAgentsToggle(main);
  assert.ok(toggle1, "Header must contain Agents toggle button");
  assert.equal(toggle1.getAttribute("aria-expanded"), "false");
  assert.equal(findSidePane(main).hidden, true);

  await toggle1.fire("click");
  assert.equal(toggle1.getAttribute("aria-expanded"), "true");
  assert.equal(findAgentsPanel(main).hidden, false);
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), "1");
  assert.ok(findAgentsPanel(main).textContent.includes("No background agents"));
  cleanup1();

  // Re-mounting the same conversation restores the pane and its panel
  const cleanup2 = await renderChat(main, { config, rest: ["chat:agents-1"] });
  await flush();
  assert.equal(findAgentsToggle(main).getAttribute("aria-expanded"), "true");
  assert.equal(findAgentsPanel(main).hidden, false);

  await findAgentsToggle(main).fire("click");
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), "0");
  assert.equal(findSidePane(main).hidden, true);
  assert.equal(findAgentsToggle(main).getAttribute("aria-expanded"), "false");
  cleanup2();
});

test("agents panel auto-opens on approval, forwards stop and approval decisions, and updates sidebar", async () => {
  resetMocks();
  const cancelled = [];
  const decided = [];
  api.cancelAgent = async (id) => {
    cancelled.push(id);
    return { task_id: id, status: "cancelled" };
  };
  api.decideChatApproval = async (id, decision) => {
    decided.push([id, decision]);
    return { ok: true };
  };
  api.sessions = async () => ({
    items: [
      { conversation_key: "chat:agents-live", title: "Parent chat", model: "local-claude" },
      { conversation_key: "chat:other-busy", title: "Other busy", model: "local-claude" },
    ],
    total: 2,
  });
  api.agentsSummary = async () => ({
    conversations: {
      "chat:agents-live": { running: 1, approvals: 1, pending_notices: 0, parent_turn_id: null, last_wake: null },
      "chat:other-busy": { running: 2, approvals: 0, pending_notices: 0, parent_turn_id: null, last_wake: null },
    },
  });
  api.conversationAgents = async () => ({
    agents: [
      {
        task_id: "task-run-1",
        conversation_id: "delegate-child-1",
        label: "reviewer",
        status: "running",
        started_at: new Date(Date.now() - 12 * 60_000).toISOString(),
        ended_at: null,
        tool: { title: "Bash", status: "in_progress" },
        approvals: [{ request_id: "req-bg-1", title: "Run cargo test", tool_kind: "execute" }],
        delivered: false,
        error: null,
      },
    ],
    pending_notices: 0,
    chain: { count: 30, limit: 30, stopped: true },
    wake_error: null,
    parent_turn_id: null,
  });

  const cleanup = await renderChat(main, { config, rest: ["chat:agents-live"] });
  await flush();

  const toggle = findAgentsToggle(main);
  const panel = findAgentsPanel(main);
  assert.equal(panel.hidden, false, "Panel must auto-open when pending approvals appear");
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), null, "an automatic opening is not saved");
  assert.ok(toggle.className.includes("is-attention"), "Header button must highlight attention");
  assert.ok(toggle.textContent.includes("1"), "Header button must show running count");
  assert.ok(panel.textContent.includes("reviewer"));
  assert.ok(panel.textContent.includes("12m"));
  assert.ok(panel.textContent.includes("Bash — running"));
  assert.ok(panel.textContent.includes("30"), "Wake notice for chain.stopped must appear in panel");

  // Sidebar indicators: one mark in front of the title; the meaning is in its title and in the screen-reader text.
  const sidebarLinks = main.all("a").filter((a) => a.className.includes("chat-session-item"));
  const parentLink = sidebarLinks.find((a) => a.textContent.includes("Parent chat"));
  const otherLink = sidebarLinks.find((a) => a.textContent.includes("Other busy"));
  const markOf = (link) => link.all("span").find((s) => s.className.split(" ").includes("chat-session-mark"));
  const countOf = (link) => link.all("span").find((s) => s.className === "chat-session-count")?.textContent;
  assert.equal(countOf(parentLink), "1");
  assert.ok(markOf(parentLink).className.includes("is-warning"));
  assert.equal(markOf(parentLink).getAttribute("title"), "1 background agent awaiting approval");
  assert.equal(countOf(otherLink), "2");
  assert.ok(!markOf(otherLink).className.includes("is-warning"));
  assert.equal(markOf(otherLink).getAttribute("title"), "2 background agents running");
  assert.ok(markOf(otherLink).all("span").some((s) => s.className.includes("dot ring-positive")), "running mark");
  assert.equal(otherLink.all("span").find((s) => s.className === "sr-only").textContent, " (2 background agents running)");

  // Approval card inside panel
  const allowBtn = panel.all("button").find((b) => b.textContent === "Allow once");
  assert.ok(allowBtn, "Approval card must be rendered in panel");
  await allowBtn.fire("click");
  await flush();
  assert.deepEqual(decided, [["req-bg-1", "allow_once"]]);

  // The name is the link into the child's conversation; there is no separate Open button.
  const link = panel.all("a").find((a) => a.className === "chat-agent-link");
  assert.equal(link.textContent, "reviewer");
  assert.match(link.getAttribute("href"), /delegate-child-1/);
  assert.equal(panel.all("button").some((b) => b.textContent === "Open"), false);
  assert.equal(panel.all("a").some((a) => a.textContent === "Open"), false);

  // Stop button inside panel: an icon only, named after the agent.
  const stopBtn = panel.all("button").find((b) => b.className.includes("chat-agent-stop"));
  assert.ok(stopBtn);
  assert.equal(stopBtn.textContent, "");
  assert.equal(stopBtn.all("svg").length, 1);
  assert.equal(stopBtn.getAttribute("aria-label"), "Stop reviewer");
  assert.equal(stopBtn.getAttribute("title"), "Stop reviewer");
  await stopBtn.fire("click");
  await flush();
  assert.deepEqual(cancelled, ["task-run-1"]);
  assert.equal(stopBtn.disabled, true, "disabled once asked");
  assert.equal(stopBtn.getAttribute("aria-label"), "Stopping reviewer");
  assert.equal(stopBtn.getAttribute("title"), "Stopping reviewer");
  cleanup();
});

test("narrow viewport opens the side pane as a modal drawer and closes on Escape", async () => {
  resetMocks();
  const prevMatchMedia = globalThis.window.matchMedia;
  globalThis.window.matchMedia = (q) => ({ matches: q.includes("640px") });
  globalThis.localStorage.setItem("kotoyose.chat.sidePane.open", "1");

  try {
    const cleanup = await renderChat(main, { config, rest: ["chat:drawer-1"] });
    await flush();

    const pane = findSidePane(main);
    const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
    const backdrop = main.all("div").find((d) => d.className.includes("chat-side-backdrop"));
    const opener = main.all("button").find((b) => b.className.includes("chat-side-toggle"));

    // On narrow viewports, the drawer stays closed on initial load even if desktop was open
    assert.equal(pane.hidden, true);
    assert.equal(backdrop.hidden, true);

    await opener.fire("click");
    assert.equal(pane.hidden, false);
    assert.equal(pane.getAttribute("data-drawer-open"), "");
    assert.equal(backdrop.hidden, false);
    assert.equal(stage.inert, true);
    assert.equal(document.activeElement.getAttribute("aria-label"), "Close side panel", "focus moves into the drawer");

    await document.fire("keydown", { key: "Escape", defaultPrevented: false, preventDefault() {} });
    assert.equal(pane.hidden, true);
    assert.equal(backdrop.hidden, true);
    assert.equal(stage.inert, false);
    assert.equal(document.activeElement, opener, "focus returns to the opener");
    cleanup();
  } finally {
    globalThis.window.matchMedia = prevMatchMedia;
  }
});

test("an open side pane on a desktop-to-narrow resize shows the modal backdrop and inerts the background", async () => {
  resetMocks();
  const win = globalThis.window;
  const prevMatchMedia = win.matchMedia;
  const prevAdd = win.addEventListener;
  const prevRemove = win.removeEventListener;
  const resizeListeners = new Set();
  win.addEventListener = (name, cb) => { if (name === "resize") resizeListeners.add(cb); };
  win.removeEventListener = (name, cb) => { if (name === "resize") resizeListeners.delete(cb); };
  const fireResize = () => { for (const cb of [...resizeListeners]) cb({}); };
  let narrow = false;
  win.matchMedia = (q) => ({ matches: narrow && q.includes("640px") });
  globalThis.localStorage.setItem("kotoyose.chat.sidePane.open", "1");

  let cleanup = null;
  try {
    cleanup = await renderChat(main, { config, rest: ["chat:resize-1"] });
    await flush();

    const pane = findSidePane(main);
    const stage = main.all("section").find((s) => s.className.includes("chat-stage"));
    const backdrop = main.all("div").find((d) => d.className.includes("chat-side-backdrop"));
    assert.equal(pane.hidden, false, "Desktop open state must be restored");
    assert.equal(backdrop.hidden, true);
    assert.ok(!stage.inert);

    // Viewport shrinks to <= 640px while the pane is open; no reopen or toggle happens.
    narrow = true;
    fireResize();
    assert.equal(pane.hidden, false);
    assert.equal(backdrop.hidden, false, "Backdrop must appear once the open pane becomes a narrow drawer");
    assert.equal(stage.inert, true, "Background must be inert once the open pane becomes a narrow drawer");

    // Widening back to desktop releases the backdrop and the inert background.
    narrow = false;
    fireResize();
    assert.equal(backdrop.hidden, true);
    assert.ok(!stage.inert);

    cleanup();
    cleanup = null;
    assert.equal(resizeListeners.size, 0, "Resize listener must be removed on cleanup");
  } finally {
    cleanup?.();
    win.matchMedia = prevMatchMedia;
    win.addEventListener = prevAdd;
    win.removeEventListener = prevRemove;
  }
});

test("a delegated agent's question renders the question card in the panel and posts the answers", async () => {
  resetMocks();
  const decided = [];
  api.decideChatApproval = async (...args) => { decided.push(args); return { ok: true }; };
  api.sessions = async () => ({ items: [{ conversation_key: "chat:agents-q", title: "Parent chat", model: "local-claude" }], total: 1 });
  api.agentsSummary = async () => ({ conversations: { "chat:agents-q": { running: 1, approvals: 1, pending_notices: 0, parent_turn_id: null, last_wake: null } } });
  api.conversationAgents = async () => ({
    agents: [{
      task_id: "task-q-1", conversation_id: "delegate-q-1", label: "planner", status: "running",
      started_at: new Date().toISOString(), ended_at: null, tool: null, delivered: false, error: null,
      approvals: [{ request_id: "req-q-1", title: "Ask", questions: [{ id: "stack", header: "Stack", question: "Which stack?", options: [{ label: "Rust" }, { label: "Go" }] }] }],
    }],
    pending_notices: 0, chain: null, wake_error: null, parent_turn_id: null,
  });
  const cleanup = await renderChat(main, { config, rest: ["chat:agents-q"] });
  await flush();
  const panel = findAgentsPanel(main);
  assert.equal(panel.all("button").some((b) => b.textContent === "Allow once"), false, "no approval card for a question");
  assert.ok(panel.textContent.includes("Which stack?"));
  const rust = panel.all("input").find((node) => node.getAttribute("value") === "Rust");
  rust.checked = true;
  await rust.fire("change");
  await panel.all("button").find((b) => b.textContent === "Submit").fire("click");
  await flush();
  assert.deepEqual(decided, [["req-q-1", "answer", { stack: ["Rust"] }]]);
  cleanup();
});

test("an agent without a conversation has a plain name, not a link", () => {
  const panel = mountAgentsPanel();
  panel.updateConversation("chat:a", { agents: [{
    task_id: "task-n", conversation_id: null, label: "no-conversation", status: "running",
    started_at: new Date().toISOString(), ended_at: null, tool: null, approvals: [], delivered: false, error: null,
  }] });
  assert.ok(panel.node.textContent.includes("no-conversation"));
  assert.equal(panel.node.all("a").length, 0);
});

test("background commands are in the Commands panel only, read only while it is shown, and can be stopped", async () => {
  resetMocks();
  const listed = [];
  const stopped = [];
  let commandCount = 2;
  api.conversationAgents = async () => ({
    agents: [],
    pending_notices: 0,
    chain: { count: 0, limit: 30, stopped: false },
    wake_error: null,
    parent_turn_id: null,
    commands: commandCount,
  });
  api.chatCommands = async (key) => {
    listed.push(key);
    return {
      commands: [
        { command_id: "cmd_run", label: "dev server", status: "running", exit_code: null, started_at: new Date(Date.now() - 5 * 60_000).toISOString(), ended_at: null, command: "npm run dev" },
        { command_id: "cmd_done", label: null, status: "exited", exit_code: 3, started_at: new Date(Date.now() - 90_000).toISOString(), ended_at: new Date(Date.now() - 30_000).toISOString(), command: "make" },
      ],
    };
  };
  let release;
  api.cancelChatCommand = async (key, id) => {
    stopped.push([key, id]);
    await new Promise((resolve) => { release = resolve; });
    return { command_id: id, status: "killed" };
  };

  const cleanup = await renderChat(main, { config, rest: ["chat:cmds-1"] });
  try {
    await flush();
    assert.deepEqual(listed, [], "the list is not read while the pane is closed");

    await findAgentsToggle(main).fire("click");
    await flush();
    assert.deepEqual(listed, [], "nor while Agents is shown");
    assert.ok(findAgentsPanel(main).textContent.includes("No background agents"));
    assert.ok(!findAgentsPanel(main).textContent.includes("dev server"), "Agents lists child agents only");

    await findSidePane(main).all("button").find((b) => b.getAttribute("aria-label") === "Open panel").fire("click");
    const menu = () => sideButton(main, "chat-side-menu-item", "commands");
    assert.equal(menu().textContent, "Commands", "no number before the list has been read");
    await menu().fire("click");
    await flush();
    assert.deepEqual(listed.slice(0, 1), ["chat:cmds-1"], "it is read as soon as Commands is shown");
    const panel = findCommandsPanel(main);
    assert.equal(panel.hidden, false);
    assert.ok(panel.textContent.includes("dev server"));
    assert.ok(panel.textContent.includes("5m"));
    assert.ok(panel.textContent.includes("npm run dev"));
    assert.ok(panel.textContent.includes("make"), "a command without a label is named by the start of its text");
    assert.ok(!panel.textContent.includes("cmd_done"));
    assert.ok(panel.textContent.includes("exit 3"));
    await findSidePane(main).all("button").find((b) => b.getAttribute("aria-label") === "Open panel").fire("click");
    assert.equal(menu().textContent, "Commands1 running", "only the ones that are really running are counted");

    const stopButtons = stopButtonsOf(panel);
    assert.equal(stopButtons.length, 1, "only the running command has a stop button");
    assert.equal(stopButtons[0].textContent, "");
    assert.equal(stopButtons[0].getAttribute("aria-label"), "Stop dev server");
    assert.equal(stopButtons[0].getAttribute("title"), "Stop dev server");
    // Not awaited yet: the request is held, to look at the button while it is being asked.
    const asking = stopButtons[0].fire("click");
    assert.equal(stopButtons[0].disabled, true);
    assert.equal(stopButtons[0].getAttribute("aria-label"), "Stopping dev server");
    assert.equal(stopButtons[0].getAttribute("title"), "Stopping dev server");
    release();
    await asking;
    await flush();
    assert.deepEqual(stopped, [["chat:cmds-1", "cmd_run"]]);

    // Off the screen the list is no longer read, so the number goes rather than going stale.
    await sideButton(main, "chat-side-tab", "agents").fire("click");
    await flush();
    await findSidePane(main).all("button").find((b) => b.getAttribute("aria-label") === "Open panel").fire("click");
    assert.equal(menu().textContent, "Commands");

    // A conversation with no commands is not asked, and what was shown goes away.
    commandCount = 0;
    const before = listed.length;
    await sideButton(main, "chat-side-tab", "commands").fire("click");
    await flush();
    assert.equal(listed.length, before);
    assert.ok(findCommandsPanel(main).textContent.includes("No background commands"));
    assert.ok(!findCommandsPanel(main).textContent.includes("dev server"));
  } finally {
    cleanup();
  }
});

test("the Commands panel says it is loading until the list arrives, and counts only what it has read", () => {
  const panel = mountCommandsPanel();
  assert.ok(panel.node.textContent.includes("No background commands"));
  panel.setShown(true);
  panel.setConversation("chat:a", { commands: 2 });
  assert.ok(!panel.node.textContent.includes("No background commands"), "the conversation has some: not yet known which");
  assert.ok(panel.node.textContent.includes("Loading"));
  assert.equal(panel.summary(), null, "the payload's number includes ended ones, so it is not shown as running");
  panel.update("chat:a", commandsOf(["cmd_a", "build a", "make a"]));
  assert.deepEqual(panel.summary(), { parts: [{ text: "1 running", tone: "" }] });
  panel.setShown(false);
  assert.equal(panel.summary(), null);
  panel.update("chat:a", null);
  assert.ok(panel.node.textContent.includes("No background commands"));
  assert.equal(panel.node.textContent.includes("Loading"), false);
});

const commandsOf = (...rows) => ({
  commands: rows.map(([command_id, label, command]) => ({
    command_id, label, command, status: "running", exit_code: null, ended_at: null,
    started_at: new Date(Date.now() - 60_000).toISOString(),
  })),
});

test("a list of another conversation's commands never shows in this one, even when it arrives late", async () => {
  // The panel: a list for a conversation that is not the open one is dropped, and a switch clears what was shown.
  const panel = mountCommandsPanel();
  panel.setConversation("chat:a", { commands: 1 });
  panel.update("chat:a", commandsOf(["cmd_a", "build a", "make a"]));
  assert.ok(panel.node.textContent.includes("build a"));
  panel.setConversation("chat:b", { commands: 1 });
  assert.ok(!panel.node.textContent.includes("build a"), "a switch clears the old list");
  panel.update("chat:a", commandsOf(["cmd_a", "build a", "make a"]));
  assert.ok(!panel.node.textContent.includes("build a"), "a late list for the old conversation is ignored");
  panel.update("chat:b", commandsOf(["cmd_b", "build b", "make b"]));
  assert.ok(panel.node.textContent.includes("build b"));

  // The sync: the list read for the old conversation is not even handed on once the open one changed.
  let key = "chat:a";
  const delivered = [];
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => ({ agents: [], commands: 1 });
  api.chatCommands = async () => { await gate; return commandsOf(["cmd_a", "build a", "make a"]); };
  const sync = createAgentsSync({
    getConversationKey: () => key,
    onCommands: (k, list) => delivered.push([k, list ? "list" : null]),
    isCommandsWanted: () => true,
    isAlive: () => true,
    intervalMs: 60_000,
  });
  sync.start();
  await flush();
  key = "chat:b";
  release();
  await flush();
  assert.deepEqual(delivered, [], "nothing is delivered for the conversation that was left");
  sync.cleanup();
});

test("a stop that fails shows the error and gives the button back", async () => {
  resetMocks();
  const attempts = [];
  api.conversationAgents = async () => ({
    agents: [], pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null, commands: 1,
  });
  api.chatCommands = async () => commandsOf(["cmd_run", "dev server", "npm run dev"]);
  api.cancelChatCommand = async (key, id) => {
    attempts.push([key, id]);
    throw new Error("The Host is busy");
  };
  saveCommandsTab();
  const cleanup = await renderChat(main, { config, rest: ["chat:cmds-fail"] });
  try {
    await flush();
    await findOpener(main).fire("click");
    await flush();
    const stopButton = () => stopButtonsOf(findCommandsPanel(main))[0];
    await stopButton().fire("click");
    await flush();
    assert.deepEqual(attempts, [["chat:cmds-fail", "cmd_run"]]);
    assert.ok(findCommandsPanel(main).textContent.includes("The Host is busy"), "the error is on the row");
    assert.equal(stopButton().getAttribute("aria-label"), "Stop dev server");
    assert.equal(stopButton().disabled, false);
    await stopButton().fire("click");
    await flush();
    assert.equal(attempts.length, 2, "the button works again");
  } finally {
    cleanup();
  }
});

test("the command list is read once when Commands comes on screen, not while it is closed, and again when it reopens", async () => {
  resetMocks();
  let reads = 0;
  api.conversationAgents = async () => ({
    agents: [], pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null, commands: 1,
  });
  api.chatCommands = async () => {
    reads += 1;
    return commandsOf(["cmd_run", "dev server", "npm run dev"]);
  };
  saveCommandsTab();
  const cleanup = await renderChat(main, { config, rest: ["chat:cmds-reopen"] });
  try {
    await flush();
    assert.equal(reads, 0, "closed: not read");
    await findOpener(main).fire("click");
    await flush();
    assert.equal(reads, 1, "opening reads it once");
    await findOpener(main).fire("click");
    await flush();
    assert.equal(reads, 1, "closing reads nothing");
    await findOpener(main).fire("click");
    await flush();
    assert.equal(reads, 2, "reopening reads it once more");
    await sideButton(main, "chat-side-tab", "agents").fire("click");
    await flush();
    assert.equal(reads, 2, "not read while Agents is in front");
    await sideButton(main, "chat-side-tab", "commands").fire("click");
    await flush();
    assert.equal(reads, 3, "coming back reads it at once");
  } finally {
    cleanup();
  }
});

test("approval auto-open and badge do not lag one poll when the summary is stale", async () => {
  resetMocks();
  // The summary poll is stale (no approvals yet) while the conversation detail already lists one.
  api.sessions = async () => ({
    items: [{ conversation_key: "chat:lag-1", title: "Lag chat", model: "local-claude" }],
    total: 1,
  });
  api.agentsSummary = async () => ({
    conversations: {
      "chat:lag-1": { running: 1, approvals: 0, pending_notices: 0, parent_turn_id: null, last_wake: null },
    },
  });
  api.conversationAgents = async () => ({
    agents: [
      {
        task_id: "task-lag-1",
        conversation_id: "delegate-lag-1",
        label: "lagging-reviewer",
        status: "running",
        started_at: new Date(Date.now() - 60_000).toISOString(),
        ended_at: null,
        tool: null,
        approvals: [{ request_id: "req-lag-1", title: "Run tests", tool_kind: "execute" }],
        delivered: false,
        error: null,
      },
    ],
    pending_notices: 0,
    chain: { count: 1, limit: 30, stopped: false },
    wake_error: null,
    parent_turn_id: null,
  });

  let cleanup = null;
  try {
    cleanup = await renderChat(main, { config, rest: ["chat:lag-1"] });
    await flush();

    const panel = findAgentsPanel(main);
    const toggle = findAgentsToggle(main);
    assert.equal(panel.hidden, false, "Panel must auto-open even when the summary poll has not caught up yet");
    assert.ok(toggle.className.includes("is-attention"), "Badge must show attention even when the summary is stale");
    assert.ok(panel.textContent.includes("Allow once"), "Approval card must be visible in the auto-opened panel");
  } finally {
    cleanup?.();
  }
});

test("turnStore completed open-conversation turn triggers reload instead of empty response, and agentsSync reloads finished wake once", async () => {
  resetMocks();
  let detailCalls = 0;
  let wakeFinished = false;

  api.sessionDetail = async () => {
    detailCalls += 1;
    return {
      title: "Wake chat",
      turns: wakeFinished
        ? [{ id: 10, prompt: "", response: "Wake reply text", model: "local-claude", turn_origin: "wake" }]
        : [],
    };
  };

  const cleanup = await renderChat(main, { config, rest: ["chat:wake-1"] });
  await flush();
  assert.equal(detailCalls, 1);

  // 1. Seed a completed non-live turn for the open conversation via syncActiveTurns
  wakeFinished = true;
  api.chatTurns = async () => ({
    turns: [{
      turn_id: "t-wake-done-1",
      conversation_key: "chat:wake-1",
      interaction_id: 10,
      status: "completed",
      last_seq: 3,
      pending_approvals: [],
    }],
  });
  await turnStore.syncActiveTurns();
  await flush();

  assert.equal(detailCalls, 2, "Completed turn in syncActiveTurns must reload history for open conversation");
  assert.ok(main.textContent.includes("Wake reply text"));
  assert.ok(!main.textContent.includes("(empty response)"), "Must never render (empty response) for wake turn");
  cleanup();

  // 2. agentsSync reloads once when last_wake finished between polls, then returns noop on subsequent polls
  resetMocks();
  let reloads = 0;
  const known = new Set();
  api.agentsSummary = async () => ({
    conversations: {
      "chat:wake-2": {
        running: 0,
        approvals: 0,
        pending_notices: 0,
        parent_turn_id: null,
        last_wake: { turn_id: "t-wake-missed", started_at: "2026-12-07T12:00:00Z" },
      },
    },
  });
  const sync = createAgentsSync({
    getConversationKey: () => "chat:wake-2",
    getKnownTurnIds: () => known,
    markTurnKnown: (id) => known.add(id),
    onReloadConversation: async () => { reloads += 1; return true; },
    isAlive: () => true,
    intervalMs: 60_000,
  });
  sync.start();
  await flush();
  assert.equal(reloads, 1);
  assert.equal(known.has("t-wake-missed"), true);

  sync.refreshNow();
  await flush();
  assert.equal(reloads, 1, "Same wake turn_id must not trigger a second reload");
  sync.cleanup();
});

test("chat hides notices from bubbles, attaches rewind to user bubble, shows live notice dividers, and clears temporary wake footer on send", async () => {
  resetMocks();
  const noticeXml = "<agent-notification>\n<task-id>t-1</task-id>\n<agent>writer</agent>\n<status>completed</status>\n<result>Done</result>\n</agent-notification>";
  api.sessionDetail = async () => ({
    title: "Notices chat",
    turns: [
      {
        id: 1,
        prompt: noticeXml,
        response: "Auto reply",
        model: "local-claude",
        status: "completed",
        metadata: {
          turn_origin: "wake",
          wake_notices: [{ task_id: "t-1", agent: "writer", status: "completed" }],
          messages: [{ role: "user", content: noticeXml }],
        },
      },
      {
        id: 2,
        prompt: `${noticeXml}\n\nOwner follow-up`,
        response: "Manual reply",
        model: "local-claude",
        status: "completed",
        metadata: {
          wake_notices: [{ task_id: "t-1", agent: "writer", status: "completed" }],
          messages: [{ role: "user", content: `${noticeXml}\n\nOwner follow-up` }],
        },
      },
    ],
  });
  api.conversationAgents = async () => ({
    agents: [],
    pending_notices: 1,
    chain: { count: 30, limit: 30, stopped: true },
    wake_error: null,
    parent_turn_id: null,
  });

  let ssePush;
  let sseClose;
  api.chatStream = async () => {
    const encoder = new TextEncoder();
    return new Response(new ReadableStream({
      start(controller) {
        ssePush = (text) => controller.enqueue(encoder.encode(text));
        sseClose = () => controller.close();
      },
    }), { status: 200, headers: { "x-kotoyose-turn-id": "t-send-1" } });
  };

  const cleanup = await renderChat(main, { config, rest: ["chat:notices-1"] });
  await flush();

  const dividers = main.all("div").filter((d) => d.className.includes("chat-notice-divider"));
  assert.equal(dividers.length, 3, "Must show wake divider, attached-send divider, and temporary paused footer");
  assert.ok(!main.textContent.includes("<agent-notification>"));
  assert.ok(dividers[2].className.includes("chat-notice-divider--status"));
  assert.match(dividers[2].textContent, /Reply to continue/i);

  // Rewind button must sit inside the user bubble, never on the divider
  const userBubbles = main.all("article").filter((a) => a.className.includes("chat-msg--user"));
  assert.equal(userBubbles.length, 1);
  assert.equal(userBubbles[0].all("button").filter((b) => b.className.includes("chat-rewind-action")).length, 1);
  assert.equal(dividers[0].all("button").length, 0);
  assert.equal(dividers[1].all("button").length, 0);

  // Sending a new message clears the temporary wake footer, and turn_started wake_notices adds a live divider
  const textarea = main.querySelector("textarea");
  textarea.value = "Next instruction";
  await textarea.fire("input");
  await main.all("form").at(-1).fire("submit", { preventDefault() {} });
  await flush();

  const statusDividersAfterSend = main.all("div").filter((d) => d.className.includes("chat-notice-divider--status"));
  assert.equal(statusDividersAfterSend.length, 0, "Temporary wake footer must clear on owner send");

  ssePush(`id: 0\nevent: kotoyose\ndata: ${JSON.stringify({
    object: "kotoyose.event",
    kind: "turn_started",
    turn_id: "t-send-1",
    interaction_id: 3,
    turn_origin: null,
    wake_notices: [{ task_id: "t-2", agent: "reviewer", status: "completed" }],
  })}\n\n`);
  ssePush(`id: 1\ndata: ${JSON.stringify({ choices: [{ delta: { content: "All set" } }] })}\n\n`);
  ssePush("id: 2\ndata: [DONE]\n\n");
  sseClose();
  await flush();

  const dividersAfterTurn = main.all("div").filter((d) => d.className.includes("chat-notice-divider"));
  assert.ok(dividersAfterTurn.some((d) => d.textContent.includes("reviewer")), "Live turn_started must insert notice divider");
  cleanup();
});

const agentPayload = (status = "running") => ({
  agents: [{
    task_id: "task-d1", conversation_id: "delegate-d1", label: "writer", status,
    started_at: new Date(Date.now() - 60_000).toISOString(), ended_at: null, tool: null,
    approvals: [], delivered: false, error: null,
  }],
  pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null,
});

test("a child's row lists its recent approval decisions as text, and only that child's", async () => {
  const panel = mountAgentsPanel();
  panel.updateConversation("chat:p", agentPayload());
  assert.ok(!panel.node.textContent.includes("Judge:"), "nothing before a record arrives");
  const evil = `<img src=x onerror="alert(1)"> done`;
  panel.updateDecisions("chat:p", { decisions: [
    { id: 3, task_id: "task-d1", stage: "judge", decision: "deny", reason: evil, tool_title: "Run rm" },
    { id: 2, task_id: "task-d1", stage: "judge", decision: "pass", judge_decision: "unsure", reason: "cannot tell" },
    { id: 1, task_id: "task-other", stage: "user", decision: "allow", reason: "" },
  ] });
  assert.ok(panel.node.textContent.includes(`Judge: denied — ${evil}`));
  assert.ok(panel.node.textContent.includes("Judge: unsure — cannot tell"));
  assert.ok(!panel.node.textContent.includes("You: allowed"), "another child's record does not show");
  assert.equal(panel.node.all("img").length, 0, "a reason is never read as markup");

  // Another conversation's list is dropped; a switch clears what was shown; null clears it too.
  panel.updateDecisions("chat:elsewhere", { decisions: [{ id: 9, task_id: "task-d1", stage: "parent", decision: "allow", reason: "" }] });
  assert.ok(!panel.node.textContent.includes("Parent:"));
  panel.updateDecisions("chat:p", null);
  assert.ok(!panel.node.textContent.includes("Judge:"));
  panel.updateDecisions("chat:p", { decisions: [{ id: 3, task_id: "task-d1", stage: "judge", decision: "allow", reason: "" }] });
  panel.updateConversation("chat:q", agentPayload());
  assert.ok(!panel.node.textContent.includes("Judge:"), "a conversation switch drops the old history");
});

test("approval decisions are read only while the Agents panel is open and the conversation has a child", async () => {
  resetMocks();
  const asked = [];
  let payload = agentPayload();
  api.conversationAgents = async () => payload;
  api.approvalDecisions = async (query) => {
    asked.push(query);
    return { decisions: [{ id: 1, task_id: "task-d1", stage: "judge", decision: "allow", reason: "reads only", tool_title: "Run ls" }] };
  };
  const cleanup = await renderChat(main, { config, rest: ["chat:dec-1"] });
  try {
    await flush();
    assert.deepEqual(asked, [], "closed: not read");

    await findAgentsToggle(main).fire("click");
    await flush();
    assert.deepEqual(asked.slice(0, 1), [{ conversation: "chat:dec-1", limit: 100 }]);
    assert.ok(findAgentsPanel(main).textContent.includes("Judge: allowed — reads only"));

    // No child: nothing to ask, and the old history goes away.
    payload = { ...agentPayload(), agents: [] };
    const before = asked.length;
    await findAgentsToggle(main).fire("click");
    await findAgentsToggle(main).fire("click");
    await flush();
    assert.equal(asked.length, before);
    assert.ok(!findAgentsPanel(main).textContent.includes("Judge:"));
  } finally {
    cleanup();
  }
});

// Drives the sync by hand: a clock we set, and polls we ask for.
function decisionsSync({ key = "chat:a", wanted = () => true } = {}) {
  const state = { key, time: 0, payload: agentPayload(), fetched: [], delivered: [] };
  const sync = createAgentsSync({
    getConversationKey: () => state.key,
    onDecisions: (k, list) => state.delivered.push([k, list ? "list" : null]),
    isDecisionsWanted: wanted,
    isAlive: () => true,
    now: () => state.time,
    intervalMs: 60_000,
  });
  api.agentsSummary = async () => ({ conversations: {} });
  api.conversationAgents = async () => state.payload;
  const poll = async () => { sync.refreshNow(); await flush(); await flush(); };
  return { state, sync, poll };
}

test("decisions are read again every 9 seconds while a child runs, at once when it changes, and not once it is done and read", async () => {
  resetMocks();
  const env = decisionsSync();
  api.approvalDecisions = async (query) => { env.state.fetched.push(env.state.time); return { decisions: [] }; };
  try {
    await env.poll();
    assert.deepEqual(env.state.fetched, [0], "the first poll reads");
    env.state.time = 5000;
    await env.poll();
    assert.equal(env.state.fetched.length, 1, "too soon");
    env.state.time = 9000;
    await env.poll();
    assert.deepEqual(env.state.fetched, [0, 9000], "9 seconds later, a running child is read again");
    env.state.time = 9500;
    env.state.payload = agentPayload("completed");
    await env.poll();
    assert.deepEqual(env.state.fetched, [0, 9000, 9500], "a change of state reads at once");
    env.state.time = 500_000;
    await env.poll();
    assert.equal(env.state.fetched.length, 3, "nothing more for a finished child that was read");
  } finally {
    env.sync.cleanup();
  }
});

test("a decision list that arrives after the conversation was left is dropped, and coming back reads it again", async () => {
  resetMocks();
  const env = decisionsSync();
  let release;
  let gate = new Promise((resolve) => { release = resolve; });
  let reads = 0;
  api.approvalDecisions = async () => { reads += 1; await gate; return { decisions: [] }; };
  try {
    env.sync.refreshNow();
    await flush();
    assert.equal(reads, 1);
    // The page switched away (the panels are reset) while the answer was on its way.
    env.sync.resetDecisions();
    release();
    await flush();
    assert.deepEqual(env.state.delivered, [], "the late answer is not shown");

    // Back to the first conversation: nothing was kept as "already read", so it is read and shown.
    gate = Promise.resolve();
    await env.poll();
    assert.equal(reads, 2);
    assert.deepEqual(env.state.delivered, [["chat:a", "list"]]);
  } finally {
    env.sync.cleanup();
  }
});

test("a decision list for a conversation that is no longer open is dropped even without a reset", async () => {
  resetMocks();
  const env = decisionsSync();
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  api.approvalDecisions = async () => { await gate; return { decisions: [] }; };
  try {
    env.sync.refreshNow();
    await flush();
    env.state.key = "chat:b";
    release();
    await flush();
    assert.deepEqual(env.state.delivered, []);
  } finally {
    env.sync.cleanup();
  }
});

test("switching A to B to A with no poll in between still shows A's history again", async () => {
  resetMocks();
  const env = decisionsSync();
  api.approvalDecisions = async () => ({ decisions: [{ id: 1, task_id: "task-d1", stage: "judge", decision: "allow", reason: "ok" }] });
  const panel = mountAgentsPanel();
  const deliver = (k, list) => panel.updateDecisions(k, list);
  try {
    panel.updateConversation("chat:a", agentPayload());
    env.state.delivered.length = 0;
    // The first read for A, shown in the panel.
    const first = await api.approvalDecisions();
    deliver("chat:a", first);
    assert.ok(panel.node.textContent.includes("Judge: allowed — ok"));
    // Away and back: the page resets the panel and tells the sync.
    panel.reset(null);
    env.sync.resetDecisions();
    panel.updateConversation("chat:a", agentPayload());
    assert.ok(!panel.node.textContent.includes("Judge:"), "the panel starts empty");
    await env.poll();
    assert.deepEqual(env.state.delivered, [["chat:a", "list"]], "the sync read it again");
  } finally {
    env.sync.cleanup();
  }
});
