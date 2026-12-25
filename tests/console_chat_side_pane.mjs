// The Chat side pane: opener, tab strip, "+" menu, empty pane, width, drawer, Changes, Agents showing itself, and the New chat reset.
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { installFakeDom, flush } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

function memoryStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => { map.set(k, String(v)); },
    removeItem: (k) => { map.delete(k); },
    clear: () => { map.clear(); },
  };
}
globalThis.sessionStorage = memoryStorage();
globalThis.localStorage = memoryStorage();

const consoleDir = join(process.cwd(), "assets/console");
const load = (mod) => import(pathToFileURL(join(consoleDir, "js", mod)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderChat } = await load("pages/chat/index.js");
const { turnStore } = await load("pages/chat/turn-store.js");
const { mountChangesPanel } = await load("pages/chat/changes-panel.js");

const main = el("main");
document.body.append(main);
const config = {
  aliases: { "local-claude": { connection: "r-claude", place: "local", cwd: "/tmp/ws" } },
  connections: { "r-claude": { driver: "claude.agent-sdk" } },
  pools: {},
};
const test = withChatCatalog(nodeTest, api, config);
const KEY = "chat:side-1";

const call = (id) => ({ seq: 1, kind: "tool_call", payload: { type: "tool_call", id, tool_kind: "edit", title: "Edit" } });
const done = (id, diffs) => ({ seq: 2, kind: "tool_call_update", payload: { type: "tool_call_update", id, status: "completed", output: { diffs } } });
const toolEvents = [
  call("a"), done("a", [{ path: "src/lib/alpha.js", old_text: "one", new_text: "one\ntwo\nthree" }]),
  call("b"), done("b", [{ path: "src/beta.js", old_text: "x\ny", new_text: "x" }]),
  call("c"), done("c", [{ path: "src/lib/alpha.js", old_text: "one\ntwo\nthree", new_text: "ONE\ntwo\nthree" }]),
];

const agent = (approvals) => ({
  task_id: "task-1", conversation_id: "child-1", label: "reviewer", status: "running",
  started_at: new Date(Date.now() - 60_000).toISOString(), ended_at: null, tool: null, approvals, delivered: false, error: null,
});
const approval = { request_id: "req-1", title: "Run cargo test", tool_kind: "execute" };
let agents = [];

let resizeHandlers = [];

function reset({ events = [], narrow = false, stacked = false } = {}) {
  resizeHandlers = [];
  globalThis.window.addEventListener = (name, callback) => { if (name === "resize") resizeHandlers.push(callback); };
  globalThis.window.removeEventListener = () => {};
  globalThis.localStorage = memoryStorage();
  globalThis.sessionStorage.clear();
  document.documentElement.removeAttribute("data-chat-focus");
  turnStore._resetForTest();
  agents = [];
  globalThis.window.matchMedia = (query) => ({ matches: (narrow && query.includes("640px")) || (stacked && query.includes("900px")) });
  api.sessions = async () => ({ items: [], total: 0 });
  api.sessionDetail = async () => ({ title: "Chat", turns: events.length ? [{ id: 5, prompt: "go", response: "done", model: "local-claude", status: "completed" }] : [] });
  api.interactionEvents = async () => ({ items: events });
  api.chatTurns = async () => ({ turns: [] });
  api.agentsSummary = async () => ({
    conversations: { [KEY]: { running: agents.length, approvals: agents.flatMap((a) => a.approvals).length, pending_notices: 0, parent_turn_id: null, last_wake: null } },
  });
  api.conversationAgents = async () => ({ agents, pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null });
  api.cancelAgent = async () => ({});
  api.decideChatApproval = async () => ({ ok: true });
  api.handoffPreview = async () => ({ handoff_turns_included: 0, handoff_turns_total: 0, preview_bytes: 0, handoff_truncated: false });
}

const pane = () => main.all("aside").find((a) => a.getAttribute("id") === "chat-side-pane");
const opener = () => main.all("button").find((b) => b.className.split(" ").includes("chat-side-toggle"));
const agentsButton = () => main.all("button").find((b) => b.className.includes("chat-agents-toggle"));
const labelled = (label) => main.all("button").find((b) => b.getAttribute("aria-label") === label);
const wrapper = (id) => pane().all("div").find((d) => d.className === "chat-side-panel" && d.getAttribute("data-panel") === id);
// The empty pane's rows, the tabs and the "+" menu items all carry data-panel; the class tells them apart.
const byClass = (name, id) => pane().all("button").find((b) => b.className.split(" ").includes(name) && b.getAttribute("data-panel") === id);
const launcherRow = (id) => byClass("chat-side-row", id);
const rowText = (id) => launcherRow(id).textContent;
const tab = (id) => byClass("chat-side-tab", id);
const tabIds = () => pane().all("button").filter((b) => b.className.split(" ").includes("chat-side-tab")).map((b) => b.getAttribute("data-panel"));
const selectedTab = () => pane().all("button").find((b) => b.getAttribute("role") === "tab" && b.getAttribute("aria-selected") === "true")?.getAttribute("data-panel") ?? null;
const plus = () => labelled("Open panel");
const menuOf = () => pane().all("div").find((d) => d.getAttribute("role") === "menu");
const menuItem = (id) => byClass("chat-side-menu-item", id);
const PANEL_NAMES = { changes: "Changes", agents: "Background tasks", file: "File" };
// The x is a hidden pointer-only target inside the tab (a button inside a tab would be invalid ARIA).
const closeTabButton = (id) => pane().all("span").find((n) => n.className.split(" ").includes("chat-side-tab-close") && n.getAttribute("title") === `Close ${PANEL_NAMES[id]}`);
// The word the pane is on: the selected tab's id, or "Panels" for the empty pane that lists them.
const title = () => (selectedTab() === null ? "Panels" : PANEL_NAMES[selectedTab()]);
const keyOn = (node, key) => node.fire("keydown", { key, bubbles: true, preventDefault() {}, stopPropagation() {} });
const stageOf = () => main.all("section").find((s) => s.className.includes("chat-stage"));
const layoutOf = () => main.all("div").find((d) => d.className === "chat-layout");
// The chat column and the pane share `room` px: the layout's right edge minus the stage's left edge.
const shareRoom = (room = 1000) => {
  layoutOf().getBoundingClientRect = () => ({ left: 0, right: room });
  stageOf().getBoundingClientRect = () => ({ left: 0, width: room - (pane().hidden ? 0 : parseInt(layoutOf().style["--side-pane-w"], 10)) });
};
const resizeWindow = async () => { for (const handler of resizeHandlers) await handler({}); };
// A Stop on the agent row refreshes the agents at once; it is the only way to make the page poll from here.
const stopAgent = () => wrapper("agents").all("button").find((b) => b.className.includes("chat-agent-stop")).fire("click");
const newChat = () => main.all("button").find((b) => b.className.includes("chat-focus-action") && b.textContent === "New chat");

test("the opener is a Side panel button that opens and closes a pane, and names the approval state", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(opener().getAttribute("aria-label"), "Side panel");
  assert.equal(opener().getAttribute("aria-controls"), "chat-side-pane");
  assert.equal(opener().getAttribute("aria-expanded"), "false");
  assert.equal(pane().hidden, true);
  await opener().fire("click");
  assert.equal(pane().hidden, false);
  assert.equal(opener().getAttribute("aria-expanded"), "true");
  assert.equal(layoutOf().getAttribute("data-side-open"), "");
  assert.equal(title(), "Panels", "with no panel chosen the pane is the launcher");
  assert.deepEqual(pane().all("button").filter((b) => b.className.includes("chat-side-row")).map((b) => b.getAttribute("data-panel")), ["changes", "agents", "file", "memo", "side"]);
  await opener().fire("click");
  assert.equal(pane().hidden, true);
  assert.equal(opener().getAttribute("aria-expanded"), "false");
  cleanup();
});

test("the empty pane lists the panels with the changes total and the running agents with the approval state", async () => {
  reset({ events: toolEvents });
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  // The approval opened the pane on Agents by itself; close the tabs to reach the list.
  await closeTabButton("agents").fire("click");
  assert.deepEqual(tabIds(), []);
  assert.equal(title(), "Panels");
  assert.equal(pane().all("ul")[0].hidden, false);
  assert.match(rowText("changes"), /\+3/);
  assert.match(rowText("changes"), /−2/);
  assert.equal(rowText("agents"), "Background tasks1 agent runningneeds approval");
  assert.equal(opener().getAttribute("aria-label"), "Side panel (agents need approval)");
  assert.equal(opener().getAttribute("data-attention"), "");
  cleanup();
});

test("with nothing to report a row has no count", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  assert.equal(rowText("changes"), "Changes");
  assert.equal(rowText("agents"), "Background tasks");
  cleanup();
});

test("a panel opens from the empty pane as a tab; the head has the tab, a plus and a close button", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  assert.deepEqual(tabIds(), [], "no tabs at first: the list of panels is the body");
  assert.equal(pane().all("ul")[0].hidden, false);
  await launcherRow("changes").fire("click");
  assert.deepEqual(tabIds(), ["changes"]);
  assert.equal(pane().all("ul")[0].hidden, true, "the list gives way to the panel");
  assert.equal(wrapper("changes").hidden, false);
  assert.equal(wrapper("agents").hidden, true);
  assert.ok(wrapper("changes").textContent.includes("No file changes in this chat yet."));
  assert.equal(document.activeElement, tab("changes"), "focus follows to the tab that was made");
  assert.ok(plus());
  await labelled("Close side panel").fire("click");
  assert.equal(pane().hidden, true);
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), "0");
  cleanup();
});

test("tab semantics: a tablist of tabs, each with a tabpanel, selected and roving tabindex", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await plus().fire("click");
  await menuItem("agents").fire("click");
  assert.deepEqual(tabIds(), ["changes", "agents"]);
  const list = pane().all("div").find((d) => d.getAttribute("role") === "tablist");
  assert.ok(list, "a tablist");
  assert.equal(tab("agents").getAttribute("aria-selected"), "true");
  assert.equal(tab("changes").getAttribute("aria-selected"), "false");
  assert.equal(tab("agents").getAttribute("tabindex"), "0");
  assert.equal(tab("changes").getAttribute("tabindex"), "-1");
  assert.equal(tab("agents").getAttribute("aria-controls"), wrapper("agents").getAttribute("id"));
  assert.equal(wrapper("agents").getAttribute("role"), "tabpanel");
  assert.equal(wrapper("agents").getAttribute("aria-labelledby"), tab("agents").getAttribute("id"));
  cleanup();
});

test("arrow keys move between the tabs and Home/End jump; Delete and the x close a tab", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await plus().fire("click");
  await menuItem("agents").fire("click");
  await keyOn(tab("agents"), "ArrowRight");
  assert.equal(selectedTab(), "changes", "wraps round to the first tab");
  assert.equal(document.activeElement, tab("changes"));
  await keyOn(tab("changes"), "ArrowLeft");
  assert.equal(selectedTab(), "agents");
  await keyOn(tab("agents"), "Home");
  assert.equal(selectedTab(), "changes");
  await keyOn(tab("changes"), "End");
  assert.equal(selectedTab(), "agents");
  await keyOn(tab("agents"), "Delete");
  assert.deepEqual(tabIds(), ["changes"]);
  assert.equal(selectedTab(), "changes", "the neighbour takes over");
  assert.equal(document.activeElement, tab("changes"));
  await closeTabButton("changes").fire("click");
  assert.deepEqual(tabIds(), []);
  assert.equal(pane().hidden, false, "closing the last tab leaves the pane open");
  assert.equal(pane().all("ul")[0].hidden, false, "and shows the list of panels");
  assert.equal(document.activeElement, plus(), "focus goes to the plus when no tab is left");
  cleanup();
});

test("the plus menu has menu semantics, shows counts, focuses an open panel instead of duplicating it, and closes on Escape", async () => {
  reset({ events: toolEvents });
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  assert.equal(plus().getAttribute("aria-haspopup"), "menu");
  assert.equal(plus().getAttribute("aria-expanded"), "false");
  assert.equal(menuOf().hidden, true);
  await plus().fire("click");
  assert.equal(menuOf().hidden, false);
  assert.equal(plus().getAttribute("aria-expanded"), "true");
  assert.deepEqual(menuOf().all("button").map((b) => b.getAttribute("data-panel")), ["changes", "agents", "file", "memo", "side"]);
  assert.equal(menuOf().all("button")[0].getAttribute("role"), "menuitem");
  assert.equal(document.activeElement, menuItem("changes"), "the first item has the focus");
  assert.match(menuItem("changes").textContent, /\+3/);
  assert.equal(menuItem("agents").textContent, "Background tasks1 agent running");
  await keyOn(menuItem("changes"), "ArrowDown");
  assert.equal(document.activeElement, menuItem("agents"));
  await keyOn(menuItem("agents"), "Escape");
  assert.equal(menuOf().hidden, true);
  assert.equal(document.activeElement, plus());
  await plus().fire("click");
  await menuItem("changes").fire("click");
  assert.deepEqual(tabIds(), ["changes"]);
  assert.equal(menuOf().hidden, true);
  await plus().fire("click");
  await menuItem("agents").fire("click");
  await plus().fire("click");
  await menuItem("changes").fire("click");
  assert.deepEqual(tabIds(), ["changes", "agents"], "an open panel is focused, never opened twice");
  assert.equal(selectedTab(), "changes");
  assert.equal(document.activeElement, tab("changes"));
  cleanup();
});

test("a tab is an icon and a count, named by its tooltip and accessible name, and Agents shows a dot when an approval waits", async () => {
  reset({ events: toolEvents });
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await plus().fire("click");
  await menuItem("changes").fire("click");
  assert.equal(tab("changes").textContent, "2", "only the number of changed files, no words");
  assert.equal(tab("agents").textContent, "1", "the running tasks");
  const count = (id) => tab(id).all("span").find((node) => node.className.includes("chat-side-tab-count"));
  assert.ok(count("agents").className.includes("is-live"));
  assert.ok(!count("changes").className.includes("is-live"));
  assert.match(tab("changes").getAttribute("title"), /^Changes: /);
  assert.equal(tab("agents").getAttribute("title"), "Background tasks: 1 agent running, needs approval");
  await plus().fire("click");
  await menuItem("file").fire("click");
  assert.equal(count("file").hidden, true, "nothing to count, no number");
  await plus().fire("click");
  assert.match(menuItem("changes").textContent, /\+3/);
  const item = (id) => pane().all("div").find((d) => d.getAttribute("data-panel") === id && d.className.includes("chat-side-tab-item"));
  assert.equal(item("agents").getAttribute("data-attention"), "");
  assert.equal(item("changes").getAttribute("data-attention"), null);
  assert.equal(tab("agents").getAttribute("aria-label"), "Background tasks: 1 agent running, needs approval");
  cleanup();
});

test("a middle click closes a tab and starts no autoscroll; other buttons do not", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await plus().fire("click");
  await menuItem("file").fire("click");
  const item = (id) => pane().all("div").find((d) => d.getAttribute("data-panel") === id && d.className.includes("chat-side-tab-item"));
  const press = async (name, button) => {
    let prevented = false;
    await item("changes").fire(name, { button, preventDefault() { prevented = true; } });
    return prevented;
  };
  assert.equal(await press("mousedown", 0), false);
  assert.equal(await press("auxclick", 2), false);
  assert.deepEqual(tabIds(), ["changes", "file"]);
  assert.equal(await press("mousedown", 1), true, "autoscroll is cancelled");
  assert.equal(await press("auxclick", 1), true);
  assert.deepEqual(tabIds(), ["file"]);
  assert.equal(pane().hidden, false);
  cleanup();
});

test("every panel can be a tab at once, and Background tasks (both sections) is restored from the saved state", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  for (const id of ["agents", "file"]) {
    await plus().fire("click");
    await menuItem(id).fire("click");
  }
  assert.deepEqual(tabIds(), ["changes", "agents", "file"]);
  await tab("agents").fire("click");
  assert.equal(title(), "Background tasks");
  assert.equal(wrapper("agents").hidden, false);
  assert.deepEqual(wrapper("agents").all("h3").map((h) => h.textContent), ["Agents", "Commands"]);
  assert.ok(wrapper("agents").textContent.includes("No background agents"));
  assert.ok(wrapper("agents").textContent.includes("No background commands"));
  cleanup();
  main.replaceChildren();
  const again = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.deepEqual(tabIds(), ["changes", "agents", "file"]);
  assert.equal(selectedTab(), "agents");
  again();
});

test("tabs saved before Commands existed come back as they were", async () => {
  reset();
  globalThis.localStorage.setItem("kotoyose.chat.sidePane.open", "1");
  globalThis.localStorage.setItem("kotoyose.chat.sidePane.tabs", JSON.stringify({ tabs: ["changes", "agents", "file"], active: "agents" }));
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.deepEqual(tabIds(), ["changes", "agents", "file"]);
  assert.equal(selectedTab(), "agents");
  cleanup();
});

test("the open tabs and the active one are saved, and the old per-conversation panel key is removed", async () => {
  reset();
  globalThis.localStorage.setItem("kotoyose.chat.sidePane.panel", JSON.stringify({ panel: "agents", key: KEY }));
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.panel"), null, "cleaned up");
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await plus().fire("click");
  await menuItem("agents").fire("click");
  await tab("changes").fire("click");
  assert.deepEqual(JSON.parse(globalThis.localStorage.getItem("kotoyose.chat.sidePane.tabs")), { tabs: ["changes", "agents"], active: "changes" });
  await closeTabButton("agents").fire("click");
  assert.deepEqual(JSON.parse(globalThis.localStorage.getItem("kotoyose.chat.sidePane.tabs")), { tabs: ["changes"], active: "changes" });
  cleanup();
  main.replaceChildren();
  const again = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false, "the pane was open");
  assert.deepEqual(tabIds(), ["changes"], "and has the same tabs");
  assert.equal(selectedTab(), "changes");
  again();
});

test("Changes lists each file once with its totals, most recent first, and expands to the diffs", async () => {
  reset({ events: toolEvents });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await flush();
  const panel = wrapper("changes");
  assert.ok(panel.textContent.includes("2 files changed"));
  const rows = panel.all("button").filter((b) => b.className.includes("chat-change-row"));
  assert.deepEqual(rows.map((r) => r.getAttribute("title")), ["src/lib/alpha.js", "src/beta.js"], "the latest change first");
  assert.ok(rows[0].textContent.includes("+3") && rows[0].textContent.includes("−1"), rows[0].textContent);
  assert.equal(rows[0].getAttribute("aria-expanded"), "false");
  assert.equal(panel.all("div").some((d) => d.className === "diff-view"), false, "diffs are not drawn until asked for");
  await rows[0].fire("click");
  assert.equal(rows[0].getAttribute("aria-expanded"), "true");
  assert.equal(panel.all("div").filter((d) => d.className === "diff-view").length, 2, "both changes to the file");
  cleanup();
});

test("the Changes panel redraws as events arrive and keeps what is expanded", async () => {
  const panel = mountChangesPanel();
  assert.ok(panel.node.textContent.includes("No file changes in this chat yet."));
  assert.equal(panel.summary(), null);
  panel.update([{ events: toolEvents.slice(0, 2) }]);
  assert.ok(panel.node.textContent.includes("1 file changed"));
  await panel.node.all("button").find((b) => b.className.includes("chat-change-row")).fire("click");
  panel.update([{ events: toolEvents }]);
  assert.ok(panel.node.textContent.includes("2 files changed"));
  const alpha = panel.node.all("button").find((b) => b.getAttribute("title") === "src/lib/alpha.js");
  assert.equal(alpha.getAttribute("aria-expanded"), "true", "an expanded file stays expanded");
  assert.deepEqual(panel.summary().parts.map((part) => part.tone), ["add", "remove"]);
  panel.reset();
  assert.equal(panel.summary(), null);
  assert.ok(panel.node.textContent.includes("No file changes"));
});

test("the handle is an accessible separator; keys resize within the limits and the width is saved", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  shareRoom();
  await opener().fire("click");
  const handle = pane().all("div").find((d) => d.getAttribute("role") === "separator");
  assert.equal(handle.getAttribute("aria-orientation"), "vertical");
  assert.equal(handle.getAttribute("tabindex"), "0");
  assert.equal(handle.getAttribute("aria-valuemin"), "280");
  assert.equal(handle.getAttribute("aria-valuemax"), "600");
  assert.equal(handle.getAttribute("aria-valuenow"), "340");
  const press = async (key) => handle.fire("keydown", { key, preventDefault() {} });
  await press("ArrowLeft");
  assert.equal(handle.getAttribute("aria-valuenow"), "364");
  assert.equal(layoutOf().style["--side-pane-w"], "364px");
  await press("ArrowRight");
  await press("ArrowRight");
  assert.equal(handle.getAttribute("aria-valuenow"), "316");
  await press("Home");
  assert.equal(handle.getAttribute("aria-valuenow"), "280");
  await press("ArrowRight");
  assert.equal(handle.getAttribute("aria-valuenow"), "280", "never below the minimum");
  await press("End");
  assert.equal(handle.getAttribute("aria-valuenow"), "600", "60% of the room");
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.width"), "600");
  cleanup();
});

test("a pointer drag moves the edge, and a saved width is used on the next visit", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  shareRoom();
  await opener().fire("click");
  const handle = pane().all("div").find((d) => d.getAttribute("role") === "separator");
  await handle.fire("pointerdown", { clientX: 700, pointerId: 1, button: 0, preventDefault() {} });
  assert.equal(layoutOf().getAttribute("data-side-resizing"), "");
  await handle.fire("pointermove", { clientX: 600 });
  assert.equal(handle.getAttribute("aria-valuenow"), "440", "dragging left by 100px widens the pane by 100px");
  await handle.fire("pointermove", { clientX: 0 });
  assert.equal(handle.getAttribute("aria-valuenow"), "600", "clamped to the maximum");
  await handle.fire("pointerup", { pointerId: 1 });
  assert.equal(layoutOf().getAttribute("data-side-resizing"), null);
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.width"), "600");
  cleanup();
  main.replaceChildren();
  const again = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false, "the open state is saved too");
  assert.equal(layoutOf().style["--side-pane-w"], "600px");
  again();
});

test("an approval opens the pane on Agents by itself, and it closes when nothing waits any more", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false);
  assert.equal(title(), "Background tasks");
  assert.equal(agentsButton().getAttribute("aria-expanded"), "true");
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
  await flush();
  assert.equal(pane().hidden, true, "nobody touched it, so it goes away again");
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), null, "and none of that was saved");
  cleanup();
});

test("a pane the owner touched stays open after the approval is gone", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  // Resizing is the owner's own use of the pane.
  const handle = pane().all("div").find((d) => d.getAttribute("role") === "separator");
  await handle.fire("keydown", { key: "ArrowLeft", preventDefault() {} });
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
  await flush();
  assert.equal(pane().hidden, false);
  assert.equal(title(), "Background tasks");
  cleanup();
});

test("the Agents button adds the Agents tab to an open pane and activates it; pressed again it closes the pane", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await agentsButton().fire("click");
  assert.deepEqual(tabIds(), ["changes", "agents"]);
  assert.equal(selectedTab(), "agents");
  assert.equal(agentsButton().getAttribute("aria-expanded"), "true");
  await agentsButton().fire("click");
  assert.equal(pane().hidden, true);
  await agentsButton().fire("click");
  assert.equal(selectedTab(), "agents", "opens on the Agents tab it already has");
  assert.deepEqual(tabIds(), ["changes", "agents"], "without a second one");
  cleanup();
});

test("auto-open on a closed pane: opens on Agents; when nothing waits the pane closes and its tab goes", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false);
  assert.deepEqual(tabIds(), ["agents"]);
  assert.equal(selectedTab(), "agents");
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
  await flush();
  assert.equal(pane().hidden, true);
  assert.deepEqual(JSON.parse(globalThis.localStorage.getItem("kotoyose.chat.sidePane.tabs") ?? '{"tabs":[]}').tabs, [], "none of that was saved");
  await opener().fire("click");
  assert.deepEqual(tabIds(), [], "the next visit does not find a leftover Agents tab");
  cleanup();
});

test("auto-open on an open pane: the Agents tab is added and active; when nothing waits it goes and the previous tab returns", async () => {
  reset();
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await plus().fire("click");
  await menuItem("changes").fire("click");
  assert.deepEqual(tabIds(), ["changes"]);
  // An approval arrives while the owner reads Changes.
  agents = [agent([approval])];
  await stopAgent();
  await flush();
  assert.deepEqual(tabIds(), ["changes", "agents"]);
  assert.equal(selectedTab(), "agents", "the tab that needs the owner is in front");
  assert.equal(pane().hidden, false);
  // The approval is decided: only the added tab closes, and Changes comes back.
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
  await flush();
  assert.equal(pane().hidden, false, "the owner's pane stays");
  assert.deepEqual(tabIds(), ["changes"]);
  assert.equal(selectedTab(), "changes");
  cleanup();
});

test("auto-open with an Agents tab already open but not active: it is shown, then the previous tab comes back and the tab stays", async () => {
  reset();
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await plus().fire("click");
  await menuItem("agents").fire("click");
  await plus().fire("click");
  await menuItem("changes").fire("click");
  assert.equal(selectedTab(), "changes");
  agents = [agent([approval])];
  await stopAgent();
  await flush();
  assert.equal(selectedTab(), "agents");
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
  await flush();
  assert.deepEqual(tabIds(), ["agents", "changes"], "the owner opened that tab, so it stays");
  assert.equal(selectedTab(), "changes");
  cleanup();
});

test("taking over an auto-added tab keeps it: a tab switch, a close, the plus, a resize and the opener each count", async () => {
  const actions = {
    "a tab switch": async () => tab("agents").fire("click"),
    "a tab close": async () => closeTabButton("changes").fire("click"),
    "the plus": async () => plus().fire("click"),
    "a resize": async () => pane().all("div").find((d) => d.getAttribute("role") === "separator").fire("keydown", { key: "ArrowLeft", preventDefault() {} }),
  };
  for (const [name, act] of Object.entries(actions)) {
    reset();
    agents = [agent([])];
    const cleanup = await renderChat(main, { config, rest: [KEY] });
    await flush();
    await opener().fire("click");
    await launcherRow("changes").fire("click");
    agents = [agent([approval])];
    await stopAgent();
    await flush();
    assert.equal(selectedTab(), "agents", name);
    await act();
    agents = [agent([])];
    await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
    await flush();
    assert.ok(tabIds().includes("agents"), `${name} keeps the tab`);
    cleanup();
    main.replaceChildren();
  }
});

test("New chat keeps the tabs but empties them: Changes and Agents show nothing of the old conversation", async () => {
  reset({ events: toolEvents });
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await agentsButton().fire("click");
  await plus().fire("click");
  await menuItem("changes").fire("click");
  assert.deepEqual(tabIds(), ["agents", "changes"]);
  assert.ok(wrapper("agents").textContent.includes("reviewer"));
  assert.equal(tab("changes").getAttribute("aria-label"), "Changes: +3, −2", "the totals stay in the accessible name");
  await newChat().fire("click");
  await flush();
  assert.equal(pane().hidden, false, "the owner's pane stays open");
  assert.deepEqual(tabIds(), ["agents", "changes"], "and so do its tabs");
  assert.equal(selectedTab(), "changes");
  assert.ok(!wrapper("agents").textContent.includes("reviewer"), "no leftover agents");
  assert.ok(wrapper("changes").textContent.includes("No file changes in this chat yet."), "no leftover changes");
  assert.equal(tab("changes").getAttribute("aria-label"), "Changes", "no leftover totals");
  assert.equal(agentsButton().getAttribute("aria-expanded"), "false");
  cleanup();
});

test("New chat closes a pane that had opened by itself", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false);
  await newChat().fire("click");
  await flush();
  assert.equal(pane().hidden, true);
  cleanup();
});

test("switching conversation keeps the open tabs but not their content", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await agentsButton().fire("click");
  cleanup();
  main.replaceChildren();
  const other = await renderChat(main, { config, rest: ["chat:other"] });
  await flush();
  assert.equal(pane().hidden, false, "still open");
  assert.deepEqual(tabIds(), ["agents"], "the same tabs");
  assert.equal(selectedTab(), "agents");
  other();
});

test("on a phone the pane is a drawer: the Agents button, the side button and the menu each get focus back", async () => {
  reset({ narrow: true });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  assert.equal(pane().getAttribute("data-drawer-open"), "");
  assert.equal(document.activeElement, labelled("Close side panel"));
  await labelled("Close side panel").fire("click");
  assert.equal(document.activeElement, opener());
  const agentsBtn = agentsButton();
  agentsBtn.focus();
  await agentsBtn.fire("click");
  assert.equal(title(), "Background tasks");
  await agentsBtn.fire("click");
  assert.equal(pane().hidden, true, "the Agents button closes the pane that is showing Agents");
  assert.equal(document.activeElement, agentsBtn);
  cleanup();
});

test("pressing and releasing the approval buttons does not count as taking the pane over", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false);
  const allow = wrapper("agents").all("button").find((b) => b.textContent === "Allow once");
  // A real browser sends pointerdown (and keydown on the keyboard) before the click.
  await allow.fire("pointerdown", { button: 0 });
  await allow.fire("keydown", { key: "Enter" });
  agents = [agent([])];
  await allow.fire("click");
  await flush();
  assert.equal(pane().hidden, true, "approving is not a reason to keep the pane");
  cleanup();
});

// The owner has Changes in use only by scrolling it (a hidden wrapper still receives the event in this fake DOM, and
// switching panels would itself count as a touch). Stop on the agent row refreshes the agents at once.
async function stopAgentAfterApproval({ scrolled }) {
  reset({ events: toolEvents });
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, false, "the approval opened the pane");
  if (scrolled) await wrapper("changes").fire("scroll", {});
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.className.includes("chat-agent-stop")).fire("click");
  await flush();
  const state = { closed: pane().hidden, title: title() };
  cleanup();
  return state;
}

test("scrolling the Changes list is the owner using the pane, so an auto-opened pane stays after the approval", async () => {
  const state = await stopAgentAfterApproval({ scrolled: true });
  assert.equal(state.closed, false);
  assert.equal(state.title, "Background tasks", "still where the approval put it, with no click on the opener");
});

test("control: without any use of the pane, the same approval-gone refresh closes it", async () => {
  assert.equal((await stopAgentAfterApproval({ scrolled: false })).closed, true);
});

test("on a phone an approval does not open the drawer; the cues say it instead", async () => {
  reset({ narrow: true });
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(pane().hidden, true, "no drawer over someone who may be typing");
  assert.equal(opener().getAttribute("data-attention"), "");
  assert.equal(opener().getAttribute("aria-label"), "Side panel (agents need approval)");
  assert.equal(agentsButton().getAttribute("aria-label"), "Background tasks (1 running, needs approval)");
  cleanup();
});

test("switching to another conversation shows none of the first one's agents, cue or changes", async () => {
  reset({ events: toolEvents });
  agents = [agent([approval])];
  const first = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.ok(wrapper("agents").textContent.includes("reviewer"));
  assert.equal(opener().getAttribute("data-attention"), "");
  first();
  main.replaceChildren();
  const OTHER = "chat:other-2";
  api.sessionDetail = async () => ({ title: "Other", turns: [] });
  api.interactionEvents = async () => ({ items: [] });
  api.agentsSummary = async () => ({ conversations: { [KEY]: { running: 1, approvals: 1 } } });
  api.conversationAgents = async (key) => ({ agents: key === KEY ? agents : [], pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null });
  const other = await renderChat(main, { config, rest: [OTHER] });
  await flush();
  assert.equal(opener().getAttribute("data-attention"), null);
  assert.equal(opener().getAttribute("aria-label"), "Side panel");
  assert.ok(!wrapper("agents").textContent.includes("reviewer"));
  await opener().fire("click");
  assert.equal(rowText("changes"), "Changes");
  assert.equal(rowText("agents"), "Background tasks");
  other();
});

test("the width limit comes from the layout box and never shows an absurd maximum", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  shareRoom(1000);
  await opener().fire("click");
  const handle = pane().all("div").find((d) => d.getAttribute("role") === "separator");
  await handle.fire("keydown", { key: "End", preventDefault() {} });
  assert.equal(handle.getAttribute("aria-valuenow"), "600");
  // The window shrinks: the drawn width follows the new limit, and the chosen width comes back when it grows again.
  shareRoom(700);
  await resizeWindow();
  assert.equal(handle.getAttribute("aria-valuemax"), "340");
  assert.equal(handle.getAttribute("aria-valuenow"), "340", "the chat keeps its 360px");
  assert.equal(layoutOf().style["--side-pane-w"], "340px");
  shareRoom(1000);
  await resizeWindow();
  assert.equal(handle.getAttribute("aria-valuenow"), "600");
  // A layout with no measurable room (not laid out) has no limit to report.
  layoutOf().getBoundingClientRect = () => ({ left: 0, right: 0 });
  await resizeWindow();
  assert.equal(handle.getAttribute("aria-valuemax"), null);
  assert.equal(handle.getAttribute("aria-valuenow"), "600");
  cleanup();
});

test("where the pane sits under the chat (641-900px) its width is not limited by the chat column", async () => {
  reset({ stacked: true });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  shareRoom(800);
  await opener().fire("click");
  const handle = pane().all("div").find((d) => d.getAttribute("role") === "separator");
  assert.equal(handle.getAttribute("aria-valuemax"), null);
  cleanup();
});

test("a count that changes is rewritten in place: the launcher row keeps its node and its focus", async () => {
  reset();
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  const row = launcherRow("agents");
  row.focus();
  assert.equal(rowText("agents"), "Background tasks1 agent running");
  agents = [agent([]), { ...agent([]), task_id: "task-2" }];
  await wrapper("agents").all("button").find((b) => b.className.includes("chat-agent-stop")).fire("click");
  await flush();
  assert.equal(rowText("agents"), "Background tasks2 agents running");
  assert.equal(launcherRow("agents"), row, "same node");
  assert.equal(document.activeElement, row);
  cleanup();
});

test("a launcher row reads its counts with separators", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await closeTabButton("agents").fire("click");
  assert.equal(launcherRow("agents").getAttribute("aria-label"), "Background tasks: 1 agent running, needs approval");
  assert.equal(launcherRow("changes").getAttribute("aria-label"), "Changes");
  assert.equal(agentsButton().getAttribute("aria-label"), "Background tasks (1 running, needs approval)");
  cleanup();
});

test("the Changes panel keeps the focused file and its open diff when a new change moves it to the top", async () => {
  const panel = mountChangesPanel();
  document.body.append(panel.node);
  const summary = (...entries) => [{ events: entries.flat() }];
  const first = summary(call("a"), done("a", [{ path: "a.js", old_text: "1", new_text: "2" }]),
    call("b"), done("b", [{ path: "b.js", old_text: "1", new_text: "2" }]));
  panel.update(first);
  const row = (path) => panel.node.all("button").find((b) => b.getAttribute("data-path") === path);
  await row("a.js").fire("click");
  const patch = panel.node.all("div").find((d) => d.className === "chat-change-diffs" && !d.hidden);
  assert.ok(patch.children.length > 0);
  row("a.js").focus();
  const rowNode = row("a.js");
  panel.update(summary(call("a"), done("a", [{ path: "a.js", old_text: "1", new_text: "2" }]),
    call("b"), done("b", [{ path: "b.js", old_text: "1", new_text: "2" }]),
    call("c"), done("c", [{ path: "b.js", old_text: "2", new_text: "3" }]),
    call("d"), done("d", [{ path: "a.js", old_text: "2", new_text: "3" }])));
  assert.equal(row("a.js"), rowNode, "the row is reused");
  assert.equal(document.activeElement, rowNode);
  assert.equal(row("a.js").getAttribute("aria-expanded"), "true", "expanded state is kept per path");
  assert.equal(panel.node.all("div").filter((d) => d.className === "chat-change-diffs" && !d.hidden)[0].children.length, 2);
  panel.node.remove?.();
});

test("New chat clears the approval cue on the opener and the Agents button as well", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(opener().getAttribute("aria-label"), "Side panel (agents need approval)");
  await newChat().fire("click");
  await flush();
  assert.equal(opener().getAttribute("aria-label"), "Side panel");
  assert.equal(opener().getAttribute("data-attention"), null);
  assert.equal(agentsButton().getAttribute("aria-label"), "Background tasks");
  cleanup();
});

test("a new chat opens with the same tabs as any chat: they belong to the pane, not to a conversation", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  await opener().fire("click");
  await launcherRow("agents").fire("click");
  cleanup();
  main.replaceChildren();
  const again = await renderChat(main, { config, rest: [] });
  await flush();
  assert.deepEqual(tabIds(), ["agents"]);
  again();
});

test("a Console view New chat with Trajectory open does not trap the focus view on a hidden tab", async () => {
  reset({ events: toolEvents });
  const cleanup = await renderChat(main, { config, rest: [] });
  await flush();
  const tab = (name) => main.all("button").find((b) => b.getAttribute("role") === "tab" && b.textContent === name);
  await tab("Trajectory").fire("click");
  assert.equal(tab("Trajectory").getAttribute("aria-selected"), "true");
  const switchToFocus = main.all("button").find((b) => b.getAttribute("aria-label") === "Focus view");
  await switchToFocus.fire("click");
  assert.equal(tab("Chat").getAttribute("aria-selected"), "true", "the hidden tabs are reset to Chat");
  cleanup();
});

test("on a phone a pane opening closes the chat list drawer, and the pane is a modal dialog", async () => {
  reset({ narrow: true });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const drawerToggle = main.all("button").find((b) => b.getAttribute("aria-label") === "Chats");
  await drawerToggle.fire("click");
  const sidebar = main.all("aside").find((a) => a.getAttribute("id") === "chat-sidebar");
  assert.equal(sidebar.getAttribute("data-drawer-open"), "");
  // The drawer's own controls are inert while it is open, so the pane opens by itself (an approval) or through code.
  agents = [agent([approval])];
  await wrapper("agents")?.fire("noop");
  await opener().fire("click");
  assert.equal(sidebar.getAttribute("data-drawer-open"), null, "one drawer at a time");
  assert.equal(pane().getAttribute("role"), "dialog");
  assert.equal(pane().getAttribute("aria-modal"), "true");
  await labelled("Close side panel").fire("click");
  assert.equal(pane().getAttribute("role"), null);
  cleanup();
});

test("when the opener has left the screen, focus goes back to the side button", async () => {
  reset({ narrow: true });
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  const agentsBtn = agentsButton();
  agentsBtn.focus();
  await agentsBtn.fire("click");
  agentsBtn.offsetParent = null;
  await labelled("Close side panel").fire("click");
  assert.equal(document.activeElement, opener());
  cleanup();
});

test("an open file redraws its diffs when one is replaced even though their number is the same", async () => {
  const panel = mountChangesPanel();
  document.body.append(panel.node);
  const entry = (id, text) => [call(id), done(id, [{ path: "r.js", old_text: "a", new_text: text }])].flat();
  panel.update([{ events: entry("x", "first-version") }]);
  await panel.node.all("button").find((b) => b.getAttribute("data-path") === "r.js").fire("click");
  const shown = () => panel.node.all("div").find((d) => d.className === "chat-change-diffs").textContent;
  assert.match(shown(), /first-version/);
  panel.update([{ events: entry("y", "second-version") }]);
  assert.match(shown(), /second-version/);
  assert.doesNotMatch(shown(), /first-version/);
});

test("the x of a tab is not an element of the tablist: tabs are the only children, wrappers are presentation, the x is hidden from AT", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  const list = pane().all("div").find((d) => d.getAttribute("role") === "tablist");
  assert.deepEqual(list.children.map((c) => c.getAttribute("role")), ["presentation"]);
  assert.deepEqual(list.all("button").map((b) => b.getAttribute("role")), ["tab"], "no other button inside the tablist");
  assert.equal(closeTabButton("changes").getAttribute("aria-hidden"), "true");
  cleanup();
});

test("a click outside closes the plus menu; a click inside does not", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await plus().fire("click");
  assert.equal(menuOf().hidden, false);
  await document.fire("pointerdown", { target: menuItem("agents") });
  assert.equal(menuOf().hidden, false, "inside");
  await document.fire("pointerdown", { target: main });
  assert.equal(menuOf().hidden, true, "outside");
  assert.equal(plus().getAttribute("aria-expanded"), "false");
  cleanup();
});

test("closing the active tab hands the focus to the neighbour; closing a background tab leaves it where it was", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  await plus().fire("click");
  await menuItem("agents").fire("click");
  // Agents is active; closing it moves to Changes.
  await closeTabButton("agents").fire("click");
  assert.equal(selectedTab(), "changes");
  assert.equal(document.activeElement, tab("changes"));
  // A background tab closed from elsewhere: the focus stays on the plus.
  await plus().fire("click");
  await menuItem("agents").fire("click");
  await tab("changes").fire("click");
  plus().focus();
  await closeTabButton("agents").fire("click");
  assert.deepEqual(tabIds(), ["changes"]);
  assert.equal(document.activeElement, plus(), "the focus was not taken");
  cleanup();
});

test("the active tab is scrolled into view after an auto-open, a restore and the Agents button", async () => {
  reset();
  const proto = Object.getPrototypeOf(main);
  const calls = [];
  proto.scrollIntoView = function scrollIntoView(options) { calls.push({ panel: this.getAttribute("data-panel"), options }); };
  try {
    globalThis.localStorage.setItem("kotoyose.chat.sidePane.open", "1");
    globalThis.localStorage.setItem("kotoyose.chat.sidePane.tabs", JSON.stringify({ tabs: ["changes", "agents"], active: "agents" }));
    const cleanup = await renderChat(main, { config, rest: [KEY] });
    await flush();
    assert.deepEqual(calls.at(-1), { panel: "agents", options: { inline: "nearest", block: "nearest" } }, "a restore");
    await tab("changes").fire("click");
    calls.length = 0;
    await agentsButton().fire("click");
    assert.equal(calls.at(-1)?.panel, "agents", "the Agents button");
    cleanup();
    main.replaceChildren();
    reset();
    agents = [agent([approval])];
    calls.length = 0;
    const auto = await renderChat(main, { config, rest: [KEY] });
    await flush();
    assert.equal(calls.at(-1)?.panel, "agents", "an auto-open");
    auto();
  } finally {
    delete proto.scrollIntoView;
  }
});

test("a resize that takes over an auto-opened pane is saved: the pane stays open and its tabs are stored", async () => {
  reset();
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.tabs"), null, "an automatic showing saves nothing");
  const handle = pane().all("div").find((d) => d.getAttribute("role") === "separator");
  await handle.fire("keydown", { key: "ArrowLeft", preventDefault() {} });
  assert.deepEqual(JSON.parse(globalThis.localStorage.getItem("kotoyose.chat.sidePane.tabs")), { tabs: ["agents"], active: "agents" });
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), "1");
  cleanup();
});
