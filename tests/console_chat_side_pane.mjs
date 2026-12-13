// The Chat side pane: opener, launcher, panel head, width, drawer, Changes, Agents showing itself, and the New chat reset.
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

function reset({ events = [], narrow = false } = {}) {
  globalThis.localStorage = memoryStorage();
  globalThis.sessionStorage.clear();
  document.documentElement.removeAttribute("data-chat-focus");
  turnStore._resetForTest();
  agents = [];
  globalThis.window.matchMedia = (query) => ({ matches: narrow && query.includes("640px") });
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
const wrapper = (id) => pane().all("div").find((d) => d.getAttribute("data-panel") === id);
const launcherRow = (id) => pane().all("button").find((b) => b.getAttribute("data-panel") === id);
const rowText = (id) => launcherRow(id).textContent;
const title = () => pane().all("h2")[0].textContent;
const stageOf = () => main.all("section").find((s) => s.className.includes("chat-stage"));
const layoutOf = () => main.all("div").find((d) => d.className === "chat-layout");
// The chat column and the pane share 1000px: the stage is what the open pane leaves.
const shareRoom = () => {
  stageOf().getBoundingClientRect = () => ({ width: 1000 - (pane().hidden ? 0 : parseInt(layoutOf().style["--side-pane-w"], 10)) });
};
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
  assert.deepEqual(pane().all("button").filter((b) => b.className.includes("chat-side-row")).map((b) => b.getAttribute("data-panel")), ["changes", "agents"]);
  await opener().fire("click");
  assert.equal(pane().hidden, true);
  assert.equal(opener().getAttribute("aria-expanded"), "false");
  cleanup();
});

test("the launcher shows the changes total and the running agents with the approval state", async () => {
  reset({ events: toolEvents });
  agents = [agent([approval])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  // The approval opened the pane on Agents by itself; go to the launcher.
  await labelled("All panels").fire("click");
  assert.equal(title(), "Panels");
  assert.match(rowText("changes"), /\+3/);
  assert.match(rowText("changes"), /−2/);
  assert.equal(rowText("agents"), "Agents1 runningneeds approval");
  assert.equal(opener().getAttribute("aria-label"), "Side panel (agents need approval)");
  assert.equal(opener().getAttribute("data-attention"), "");
  cleanup();
});

test("with nothing to report a launcher row has no count", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  assert.equal(rowText("changes"), "Changes");
  assert.equal(rowText("agents"), "Agents");
  cleanup();
});

test("a panel opens from its launcher row, the head offers All panels and a close button", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  assert.equal(labelled("All panels").hidden, true);
  await launcherRow("changes").fire("click");
  assert.equal(title(), "Changes");
  assert.equal(wrapper("changes").hidden, false);
  assert.equal(wrapper("agents").hidden, true);
  assert.equal(labelled("All panels").hidden, false);
  assert.ok(wrapper("changes").textContent.includes("No file changes in this chat yet."));
  assert.equal(document.activeElement, labelled("All panels"), "focus follows the view that replaced the row");
  await labelled("All panels").fire("click");
  assert.equal(title(), "Panels");
  assert.equal(document.activeElement, launcherRow("changes"), "and comes back to the row it left");
  await launcherRow("agents").fire("click");
  await labelled("Close side panel").fire("click");
  assert.equal(pane().hidden, true);
  assert.equal(globalThis.localStorage.getItem("kotoyose.chat.sidePane.open"), "0");
  cleanup();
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
  assert.equal(title(), "Agents");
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
  await pane().fire("pointerdown", {});
  agents = [agent([])];
  await wrapper("agents").all("button").find((b) => b.textContent === "Allow once").fire("click");
  await flush();
  assert.equal(pane().hidden, false);
  assert.equal(title(), "Agents");
  cleanup();
});

test("an approval does not take over a pane the owner has open on another panel", async () => {
  reset();
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await opener().fire("click");
  await launcherRow("changes").fire("click");
  agents = [agent([approval])];
  // Stop on the agent row refreshes the agents at once; it is the only way to poll from here.
  await wrapper("agents").all("button").find((b) => b.className.includes("chat-agent-stop")).fire("click");
  await flush();
  assert.equal(title(), "Changes", "the owner's panel stays");
  assert.equal(opener().getAttribute("data-attention"), "", "the approval shows as a cue on the opener instead");
  cleanup();
});

test("New chat takes the pane off the old conversation's panels: a user-opened pane shows the launcher", async () => {
  reset({ events: toolEvents });
  agents = [agent([])];
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await agentsButton().fire("click");
  assert.equal(title(), "Agents");
  assert.ok(wrapper("agents").textContent.includes("reviewer"));
  await newChat().fire("click");
  await flush();
  assert.equal(pane().hidden, false, "the owner's pane stays open");
  assert.equal(title(), "Panels");
  assert.equal(wrapper("agents").hidden, true);
  assert.equal(rowText("agents"), "Agents", "no leftover agents");
  assert.equal(rowText("changes"), "Changes", "no leftover changes");
  assert.equal(agentsButton().getAttribute("aria-expanded"), "false");
  await launcherRow("changes").fire("click");
  assert.ok(wrapper("changes").textContent.includes("No file changes in this chat yet."));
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

test("a saved panel does not follow the owner to another conversation", async () => {
  reset();
  const cleanup = await renderChat(main, { config, rest: [KEY] });
  await flush();
  await agentsButton().fire("click");
  cleanup();
  main.replaceChildren();
  const other = await renderChat(main, { config, rest: ["chat:other"] });
  await flush();
  assert.equal(pane().hidden, false, "still open");
  assert.equal(title(), "Panels", "but not on the old conversation's Agents");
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
  assert.equal(title(), "Agents");
  await agentsBtn.fire("click");
  assert.equal(pane().hidden, true, "the Agents button closes the pane that is showing Agents");
  assert.equal(document.activeElement, agentsBtn);
  cleanup();
});
