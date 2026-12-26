import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "./support/fake-dom.mjs";
import { createRouter } from "../assets/console/js/core/router.js";
import { api } from "../assets/console/js/core/api.js";
import { el } from "../assets/console/js/core/dom.js";
import { renderChat } from "../assets/console/js/pages/chat/index.js";
import { mountSidebar } from "../assets/console/js/pages/chat/sidebar.js";

installFakeDom();
globalThis.location = { hash: "#/chat" };
globalThis.history = { replaceState() {} };
const project = { name: "work", label: "Work", place: "host", folder: "/work", pinned: true, position: 0,
  model: "claude/sol", effort: "high", toolset: "coding", approval: "ask" };
const third = { ...project, name: "third", label: "Third", position: 2 };
const other = { ...project, name: "other", label: "Other", position: 1 };
const byClass = (root, tag, name) => root.all(tag).find((node) => node.className.split(" ").includes(name));
const button = (root, text) => root.all("button").find((b) => b.textContent === text || b.getAttribute("aria-label") === text);
async function setup(t, key = null, render = renderChat, items = null) {
  const main = el("main");
  document.body.append(main);
  api.componentsCatalog = async () => ({ places: [{ name: "host", roots: ["/"] }],
    models: [{ model_ref: "claude/sol", label: "Sol", efforts: ["high"], places: { host: { connection: "sol-login" } } }],
    toolsets: [{ name: "coding" }], presets: [{ id: "ask", label: "Ask" }] });
  api.tags = async () => ({});
  api.projects = async () => ({ projects: [project, other, third, { ...other, name: "unpinned", label: "Unpinned", pinned: false, position: 3 }] });
  api.sessions = async () => ({ items: items ?? [
    { conversation_key: "session", title: "Assigned", project: "work" },
    { conversation_key: "loose", title: "Loose" },
  ] });
  api.sessionDetail = async () => ({ turns: [] });
  api.chatTurns = async () => ({ turns: [] });
  api.recentFolders = async () => ({ folders: [] });
  api.placeFolders = async () => { throw Object.assign(new Error("missing"), { status: 404 }); };
  const cleanup = await render(main, { config: {}, rest: key ? [key] : [] });
  t.after(() => { cleanup(); main.remove(); });
  return main;
}

test("sidebar_groups_by_project", async (t) => {
  const main = await setup(t);
  const pinned = main.all("section").find((node) => node.getAttribute("aria-label") === "Pinned");
  assert.ok(pinned);
  assert.match(pinned.textContent, /Work\+.*Assigned/, "one line: no place · folder under the name");
  assert.equal(pinned.all("div").find((n) => n.className === "chat-project-head").getAttribute("title"), "host · /work");
  assert.doesNotMatch(pinned.textContent, /Unpinned|No project/);
  assert.match(main.querySelector("aside").textContent, /Unpinned.*No project.*Loose/);
});

test("a_project_keeps_its_chats_when_newer_ones_fill_the_first_page", async (t) => {
  const main = await setup(t);
  const asked = [];
  const page = Array.from({ length: 50 }, (_, i) => ({ conversation_key: `burst-${i}`, title: `Burst ${i}` }));
  api.sessions = async (limit, offset, options) => {
    asked.push([offset, options.perProject]);
    return offset
      ? { items: [{ conversation_key: "old", title: "Older work", project: "work" }], total: 51 }
      : { items: page, total: 51, project_items: [{ conversation_key: "old", title: "Older work", project: "work" }] };
  };
  await button(main, "Show more")?.fire("click");
  const search = main.all("input").find((node) => node.getAttribute("type") === "search") ?? main.all("input")[0];
  search.value = "";
  await search.fire("input");
  await new Promise((resolve) => setTimeout(resolve, 400));
  const pinned = () => main.all("section").find((node) => node.getAttribute("aria-label") === "Pinned");
  assert.match(pinned().textContent, /Work.*Older work/);
  await button(main, "Show more").fire("click");
  await flush();
  assert.equal(pinned().textContent.match(/Older work/g).length, 1, "the paged row replaces the extra one");
  assert.deepEqual(asked, [[0, 50], [50, undefined]], "only the first page asks for project chats");
});

test("reopening_the_chat_page_keeps_the_project_groups_while_projects_reload", async (t) => {
  // Opening another chat redraws the page; the rows must not fall back to "ungrouped" until the projects arrive.
  const first = await setup(t);
  assert.ok(first.all("section").find((node) => node.getAttribute("aria-label") === "Pinned"));
  const main = el("main");
  document.body.append(main);
  let answer;
  api.projects = () => new Promise((resolve) => { answer = resolve; });
  const rendered = renderChat(main, { config: {}, rest: ["loose"] });
  t.after(async () => { answer({ projects: [] }); (await rendered)(); main.remove(); });
  for (let i = 0; i < 5; i += 1) await flush();
  const pinned = main.all("section").find((node) => node.getAttribute("aria-label") === "Pinned");
  assert.ok(pinned, "the cached projects group the rows before the reload answers");
  assert.match(pinned.textContent, /Assigned/);
});

test("new_chat_in_project_seeds_selection", async (t) => {
  let selection;
  const chat = {
    isAlive: () => true,
    resetToNewChat: (value) => { selection = value; },
  };
  const sidebar = mountSidebar(chat);
  document.body.append(sidebar.node);
  t.after(() => { sidebar.cleanup(); sidebar.node.remove(); });
  api.projects = async () => ({ projects: [project] });
  await sidebar.loadProjects();
  const plus = sidebar.node.all("button").find((b) => b.getAttribute("aria-label") === "New chat in Work");
  assert.ok(plus);
  plus.click();
  assert.deepEqual(selection, {
    mode: "compose", alias: null, project: "work", place: "host", folder: "/work",
    model: "claude/sol", effort: "high", toolset: "coding", approval: "ask",
  });
});

test("project_dialog_reports_created_folder", async (t) => {
  const main = await setup(t);
  const writes = [];
  api.putProject = async (name, body) => { writes.push([name, body]); return { project: { name, ...body }, created: true }; };
  assert.ok(button(main, "New project"));
  button(main, "New project").click();
  const form = byClass(main, "form", "chat-project-form");
  form.querySelector("input").value = "new";
  form.all("input").find((input) => input.getAttribute("aria-label") === "Folder").value = "/new";
  const folder = form.all("input").find((input) => input.getAttribute("aria-label") === "Folder");
  await folder.fire("change");
  assert.match(form.textContent, /Folder will be created/);
  await form.fire("submit", { preventDefault() {} });
  await flush();
  assert.match(form.textContent, /Folder created/);
  assert.deepEqual(writes, [["new", {
    label: "new", place: "host", folder: "/new",
    model: null, effort: null, toolset: null, approval: null, pinned: false, position: 2,
  }]], "a new project goes to the top of the unpinned list (one before the lowest position)");
});

test("pin_and_unpin_call_put_project_and_move_down_saves_the_section_order", async (t) => {
  const main = await setup(t);
  const calls = [];
  const orders = [];
  api.putProject = async (name, body) => { calls.push([name, body]); return { project: { name, ...body } }; };
  api.reorderProjects = async (names) => {
    orders.push(names);
    return { projects: [other, { ...project, position: 1 }, { ...third }, { ...other, name: "unpinned", pinned: false, position: 3 }]
      .map((p, index) => (p.name === "other" ? { ...p, position: 0 } : p.name === "work" ? { ...p, position: 1 } : p.name === "third" ? { ...p, position: 2 } : { ...p, position: index })) };
  };
  assert.ok(button(main, "Move down"));
  await button(main, "Move down").click();
  assert.deepEqual(orders, [["other", "work", "third"]]);
  assert.equal(calls.length, 0, "moving uses the order endpoint, not one write per project");
  assert.equal(document.activeElement.getAttribute("data-project"), "work");
  const pinnedNames = () => main.all("section").find((node) => node.getAttribute("aria-label") === "Pinned")
    .all("section").map((node) => node.getAttribute("data-project-group"));
  assert.deepEqual(pinnedNames(), ["other", "work", "third"]);
  await button(main, "Unpin").click();
  assert.equal(calls.at(-1)[1].pinned, false);
});

test("move_up_and_down_also_work_for_unpinned_projects_and_stop_at_the_ends", async (t) => {
  const main = await setup(t);
  const orders = [];
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [] }; };
  const menus = main.all("details");
  const menuOf = (name) => menus.find((node) => node.all("summary")[0].getAttribute("data-project") === name);
  const entry = (name, label) => menuOf(name).all("button").find((b) => b.textContent === label);
  assert.equal(entry("unpinned", "Move up").disabled, true, "alone in its section");
  assert.equal(entry("unpinned", "Move down").disabled, true);
  assert.equal(entry("work", "Move up").disabled, true);
  assert.equal(entry("third", "Move down").disabled, true);
  assert.equal(entry("third", "Move up").disabled, false);
  await entry("third", "Move up").click();
  assert.deepEqual(orders, [["work", "third", "other"]], "only the pinned names are sent");
});

test("failed_move_restores_the_order_and_reports_the_server_error", async (t) => {
  const main = await setup(t);
  api.reorderProjects = async () => { throw new Error("Place offline"); };
  const order = () => main.all("section").find((node) => node.getAttribute("aria-label") === "Pinned")
    .all("section").map((node) => node.getAttribute("data-project-group"));
  await button(main, "Move down").click();
  assert.deepEqual(order(), ["work", "other", "third"]);
  assert.match(main.textContent, /Place offline/);
  assert.equal(document.activeElement.getAttribute("data-project"), "work");
});

const toggleOf = (main, title) => main.all("button").find((b) => b.className === "chat-project-toggle" && b.textContent === title);
const withStorage = (t, initial = null) => {
  const stored = new Map(initial ? [["kotoyose.chat.collapsedProjects", JSON.stringify(initial)]] : []);
  const previous = globalThis.localStorage;
  globalThis.localStorage = { getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, v), removeItem: (k) => stored.delete(k) };
  t.after(() => { globalThis.localStorage = previous; });
  return stored;
};

test("project_groups_collapse_from_the_title_and_remember_it_per_browser", async (t) => {
  const stored = withStorage(t);
  const main = await setup(t);
  const toggle = toggleOf(main, "Work");
  const list = main.all("div").find((node) => node.getAttribute("id") === toggle.getAttribute("aria-controls"));
  assert.ok(list, "aria-controls names the session list");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  assert.equal(list.hidden, false);
  await toggle.click();
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(list.hidden, true);
  assert.match(list.textContent, /Assigned/, "the rows are hidden, not dropped");
  assert.deepEqual(JSON.parse(stored.get("kotoyose.chat.collapsedProjects")), ["work"]);
  await toggleOf(main, "No project").click();
  assert.deepEqual(JSON.parse(stored.get("kotoyose.chat.collapsedProjects")), ["work", "\u0000no-project"]);
  await toggle.click();
  assert.deepEqual(JSON.parse(stored.get("kotoyose.chat.collapsedProjects")), ["\u0000no-project"]);
});

test("a saved fold is applied on the next visit, and broken storage means everything open", async (t) => {
  withStorage(t, ["work", "gone-project"]);
  const first = await setup(t);
  assert.equal(toggleOf(first, "Work").getAttribute("aria-expanded"), "false");
  assert.equal(toggleOf(first, "Other").getAttribute("aria-expanded"), "true");
  const previous = globalThis.localStorage;
  globalThis.localStorage = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("full"); } };
  t.after(() => { globalThis.localStorage = previous; });
  const second = await setup(t);
  const toggle = toggleOf(second, "Work");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  await toggle.click();
  assert.equal(toggle.getAttribute("aria-expanded"), "false", "folding still works for this page");
});

test("the plus and the actions menu do not toggle the fold", async (t) => {
  withStorage(t);
  const main = await setup(t);
  const toggle = toggleOf(main, "Work");
  const head = toggle.parentElement.parentElement;
  const tools = head.all("div").find((node) => node.className === "chat-project-tools");
  await tools.all("summary")[0].fire("click", { bubbles: true });
  await button(main, "New chat in Work").fire("click", { bubbles: true });
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
});

// ── drag ───────────────────────────────────────────────────────────────────
const groupsOf = (main, label) => main.all("section").find((node) => node.getAttribute("aria-label") === label).all("section");
function laidOut(main) {
  const list = main.all("div").find((node) => node.className === "chat-sidebar-list");
  list.getBoundingClientRect = () => ({ top: 0, bottom: 600 });
  groupsOf(main, "Pinned").forEach((node, index) => {
    node.getBoundingClientRect = () => ({ top: index * 100, bottom: index * 100 + 90 });
  });
  return list;
}
const pointer = (extra) => ({ pointerType: "mouse", button: 0, pointerId: 1, clientX: 20, preventDefault() {}, ...extra });
async function dragMouse(main, from, toY) {
  const handle = toggleOf(main, from);
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 14 }));
  await document.fire("pointermove", pointer({ clientY: toY }));
  await document.fire("pointerup", pointer({ clientY: toY }));
  await flush();
}

test("dragging_a_project_header_saves_the_new_order_of_its_section", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const orders = [];
  api.reorderProjects = async (names) => {
    orders.push(names);
    return { projects: [other, third, { ...project, position: 2 }, { ...other, name: "unpinned", pinned: false, position: 3 }]
      .map((p, index) => ({ ...p, position: p.pinned === false ? 3 : index })) };
  };
  await dragMouse(main, "Work", 250);
  assert.deepEqual(orders, [["other", "third", "work"]]);
  assert.deepEqual(groupsOf(main, "Pinned").map((node) => node.getAttribute("data-project-group")), ["other", "third", "work"]);
  assert.equal(toggleOf(main, "Work").getAttribute("aria-expanded"), "true", "the drop did not fold the group");
});

test("a drag swallows the click that follows it, and does not start from the plus or the menu", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  api.reorderProjects = async () => ({ projects: [] });
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 60 }));
  assert.ok(groupsOf(main, "Pinned")[0].getAttribute("data-dragging") !== null);
  await document.fire("pointerup", pointer({ clientY: 10 }));
  let prevented = false;
  await document.fire("click", { preventDefault() { prevented = true; }, stopPropagation() {} });
  assert.equal(prevented, true);
  await flush();
  const plus = button(main, "New chat in Work");
  await plus.fire("pointerdown", pointer({ target: plus, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 80 }));
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
  await document.fire("pointerup", pointer({ clientY: 80 }));
});

test("Escape and a drop outside the section cancel the drag without saving", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const orders = [];
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [] }; };
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 250 }));
  assert.equal(groupsOf(main, "Pinned")[2].getAttribute("data-drop"), "after");
  await document.fire("keydown", { key: "Escape", preventDefault() {}, stopPropagation() {} });
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
  assert.equal(groupsOf(main, "Pinned")[2].getAttribute("data-drop"), null);
  await document.fire("pointerup", pointer({ clientY: 250 }));
  await dragMouse(main, "Work", 900);
  assert.deepEqual(orders, []);
});

test("a failed drop puts the order back and says why in the status line", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  api.reorderProjects = async () => { throw new Error("Order not saved"); };
  await dragMouse(main, "Work", 250);
  assert.deepEqual(groupsOf(main, "Pinned").map((node) => node.getAttribute("data-project-group")), ["work", "other", "third"]);
  assert.match(main.textContent, /Order not saved/);
});

test("a drop while a project write is pending is ignored", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const orders = [];
  let release;
  api.putProject = () => new Promise((resolve) => { release = resolve; });
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [] }; };
  const pending = button(main, "Unpin").click();
  await dragMouse(main, "Work", 250);
  assert.deepEqual(orders, []);
  release({ project: { ...project, pinned: false } });
  await pending;
});

test("touch drags start after a press and stay out of the way of scrolling", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const touch = (extra) => pointer({ pointerType: "touch", pointerId: 7, ...extra });
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", touch({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", touch({ clientY: 40 }));
  await new Promise((resolve) => setTimeout(resolve, 420));
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null, "a finger that moved first is a scroll");
  await document.fire("pointerup", touch({ clientY: 40 }));
  await handle.fire("pointerdown", touch({ target: handle, clientY: 10, bubbles: true }));
  await new Promise((resolve) => setTimeout(resolve, 420));
  assert.notEqual(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null, "a held press lifts the group");
  await document.fire("pointercancel", touch({}));
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
});

test("move_session_to_project_patches_settings", async (t) => {
  const main = await setup(t, "session");
  const patches = [];
  api.putSessionSettings = async (patch) => { patches.push(patch); };
  byClass(main, "div", "chat-header-menu").querySelector("button").click();
  button(main, "Move to project").click();
  assert.ok(button(main, "Move"));
  byClass(main, "div", "chat-project-move").querySelector("select").value = "work";
  await button(main, "Move").click();
  assert.deepEqual(patches, [{ conversation_key: "session", project: "work" }]);
});

test("drawer closes with Escape, close control and backdrop and returns focus", async (t) => {
  const main = await setup(t);
  const toggle = button(main, "Chats");
  const stage = byClass(main, "section", "chat-stage");
  const header = el("header");
  const alreadyInert = el("section");
  alreadyInert.inert = true;
  document.body.append(header, alreadyInert);
  t.after(() => { header.remove(); alreadyInert.remove(); });
  for (const dismiss of [
    () => document.fire("keydown", { key: "Escape", preventDefault() {} }),
    () => main.all("button").find((b) => b.getAttribute("aria-label") === "Close chats")?.click(),
    () => byClass(main, "div", "chat-drawer-backdrop")?.click(),
  ]) {
    await toggle.click();
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
    assert.equal(stage.inert, true);
    assert.equal(header.inert, true);
    assert.ok(!main.querySelector("aside").inert);
    await dismiss();
    assert.equal(stage.inert, false);
    assert.equal(header.inert, false);
    assert.equal(alreadyInert.inert, true);
    assert.equal(toggle.getAttribute("aria-expanded"), "false");
    assert.equal(document.activeElement, toggle);
  }
});

test("move to project failure restores the previous project", async (t) => {
  const main = await setup(t, "session");
  api.putSessionSettings = async () => { throw new Error("Move denied"); };
  const open = () => {
    byClass(main, "div", "chat-header-menu").querySelector("button").click();
    button(main, "Move to project").click();
    return byClass(main, "div", "chat-project-move").querySelector("select");
  };
  const select = open();
  const previous = select.value;
  select.value = "other";
  await button(main, "Move").click();
  assert.match(main.textContent, /Move denied/);
  await button(main, "Cancel").click();
  assert.equal(open().value, previous);
});

test("Escape in a project dialog keeps the drawer open and new chat focuses the composer", async (t) => {
  const main = await setup(t);
  const toggle = button(main, "Chats");
  await toggle.click();
  await button(main, "New project").click();
  const dialog = main.querySelector("dialog");
  await document.fire("keydown", { target: dialog.querySelector("input"), key: "Escape", preventDefault() {} });
  await dialog.fire("cancel", { preventDefault() {} });
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  await main.all("button").find((b) => b.getAttribute("aria-label") === "New chat").click();
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, main.querySelector("textarea"));
});

test("moving a chat during loading shows a standard inline error", () => {
  const errorArea = el("div");
  const sidebar = mountSidebar({ loadingSelection: true, errorArea });
  try {
    sidebar.moveSession("session");
    const alert = errorArea.querySelector("p");
    assert.equal(alert?.getAttribute("role"), "alert");
    assert.match(alert.textContent, /Wait for the chat to finish loading/);
  } finally {
    sidebar.cleanup();
  }
});

test("drawer restores the background when CSS hides its toggle on resize", async (t) => {
  const originalWindow = globalThis.window;
  // Several components (sidebar drawer, agents panel) listen for resize, so the fake keeps every callback.
  const listeners = new Map();
  const fireResize = () => { for (const cb of [...(listeners.get("resize") ?? [])]) cb(); };
  let display = "inline-flex";
  globalThis.window = {
    ...originalWindow,
    addEventListener: (name, callback) => listeners.set(name, [...(listeners.get(name) ?? []), callback]),
    removeEventListener: (name, callback) => listeners.set(name, (listeners.get(name) ?? []).filter((cb) => cb !== callback)),
    getComputedStyle: () => ({ display }),
  };
  const main = await setup(t);
  t.after(() => { globalThis.window = originalWindow; });
  const toggle = button(main, "Chats");
  const stage = byClass(main, "section", "chat-stage");
  await toggle.click();
  assert.equal(stage.inert, true);
  fireResize();
  assert.equal(stage.inert, true);
  display = "none";
  fireResize();
  assert.equal(stage.inert, false);
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
});

test("Back restores the shell with a drawer detail still open", async (t) => {
  const previousHash = location.hash;
  location.hash = "#/chat/session";
  const header = el("header");
  document.body.append(header);
  t.after(() => { header.remove(); location.hash = previousHash; });
  let router;
  const main = await setup(t, "session", async (chatMain) => {
    router = createRouter({
      pages: { chat: renderChat, dashboard: () => {} },
      load: async () => ({}),
      frame: () => ({ main: chatMain, context: { config: {} } }),
    });
    await router.render();
    return () => {};
  });
  await button(main, "Chats").click();
  const detail = byClass(main, "details", "chat-project-menu");
  detail.open = true;
  assert.equal(header.inert, true);

  location.hash = "#/dashboard";
  await router.onHashChange();
  assert.equal(header.inert, false);
  assert.equal(byClass(main, "section", "chat-stage").inert, false);
});

test("project_dialog_browse_needs_a_place_and_names_it", async (t) => {
  const { openProjectDialog } = await import("../assets/console/js/pages/chat/project-dialog.js");
  const root = el("main");
  document.body.append(root);
  const close = openProjectDialog(root, { catalog: { places: [] }, trigger: null, onSave() {} });
  t.after(() => { close(); root.remove(); });
  const browse = () => root.all("button").find((b) => (b.getAttribute("aria-label") ?? "").startsWith("Browse folders") || (b.getAttribute("aria-label") ?? "").includes("browse its folders"));
  assert.equal(browse().disabled, true, "no Place, nothing to browse");
  assert.equal(browse().getAttribute("aria-label"), "Choose a place to browse its folders");
  close();
  const second = openProjectDialog(root, { catalog: { places: [{ name: "host", roots: ["/"] }] }, trigger: null, onSave() {} });
  t.after(second);
  assert.equal(browse().disabled, false);
  assert.equal(browse().getAttribute("aria-label"), "Browse folders in host");
});

test("a row's state is one mark before the title: the dot, the children's number, and the words only for reading", async (t) => {
  const summaries = {
    "mark-children": { running: 2, approvals: 0 },
    "mark-many": { running: 12, approvals: 0 },
    "mark-child-waits": { running: 1, approvals: 1 },
    "mark-turn-waits": { running: 1, approvals: 0 },
    "mark-failed": { running: 1, approvals: 0 },
  };
  const before = api.agentsSummary;
  api.agentsSummary = async () => ({ conversations: summaries });
  t.after(() => { api.agentsSummary = before; });
  const row = (conversation_key, live_status) => ({ conversation_key, title: conversation_key, live_status });
  const main = await setup(t, null, renderChat, [
    row("mark-none"), row("mark-running", "running"), row("mark-unread", "done_unread"), row("mark-approval", "awaiting_approval"),
    row("mark-failed", "failed"), row("mark-children"), row("mark-many"), row("mark-child-waits", "running"),
    row("mark-turn-waits", "awaiting_approval"),
  ]);
  await flush();
  const read = (key) => {
    const link = main.all("a").find((a) => a.className === "chat-session-item" && a.getAttribute("href").includes(key));
    const head = link.all("div").find((d) => d.className === "chat-session-head");
    const spans = link.all("span");
    const marks = spans.filter((s) => s.className.split(" ").includes("chat-session-mark"));
    if (!marks.length) return { marks: 0, dots: spans.filter((s) => s.className.startsWith("dot")).length, sr: spans.find((s) => s.className === "sr-only")?.textContent ?? null };
    const [mark] = marks;
    return {
      marks: marks.length,
      first: head.children[0] === mark,
      dots: spans.filter((s) => s.className.startsWith("dot")).map((s) => s.className),
      count: spans.find((s) => s.className === "chat-session-count")?.textContent ?? null,
      warning: mark.className.includes("is-warning"),
      hidden: mark.getAttribute("aria-hidden"),
      title: mark.getAttribute("title"),
      sr: spans.find((s) => s.className === "sr-only")?.textContent ?? null,
      // What is left of the row's words without the screen-reader text.
      visible: spans.filter((s) => s.className !== "sr-only").map((s) => s.textContent).join("|"),
    };
  };
  const expect = (key, dot, count, title, sr) => {
    const got = read(key);
    assert.deepEqual(
      [got.marks, got.first, got.dots, got.count, got.warning, got.hidden, got.title, got.sr],
      [1, true, [dot], count, dot === "dot warning", "true", title, sr], key,
    );
    assert.doesNotMatch(got.visible, /Running|Approval|Unread|Failed/, `${key}: no state word on the row`);
  };
  assert.deepEqual(read("mark-none"), { marks: 0, dots: 0, sr: null });
  expect("mark-running", "dot ring-positive", null, "Running", " (Running)");
  expect("mark-unread", "dot positive", null, "Completed (unread)", " (Completed (unread))");
  expect("mark-approval", "dot warning", null, "Awaiting approval", " (Awaiting approval)");
  expect("mark-failed", "dot negative", "1", "Failed · 1 background agent running", " (Failed, 1 background agent running)");
  expect("mark-children", "dot ring-positive", "2", "2 background agents running", " (2 background agents running)");
  expect("mark-many", "dot ring-positive", "9+", "12 background agents running", " (12 background agents running)");
  expect("mark-child-waits", "dot warning", "1", "Running · 1 background agent awaiting approval",
    " (Running, 1 background agent awaiting approval)");
  expect("mark-turn-waits", "dot warning", "1", "Awaiting approval · 1 background agent running",
    " (Awaiting approval, 1 background agent running)");
});

// The right-click menu of a conversation row.
function rowMenu(main) {
  const proto = Object.getPrototypeOf(main);
  proto.getBoundingClientRect ??= () => ({ left: 0, right: 100, top: 0, bottom: 20, width: 100, height: 20 });
  window.addEventListener ??= () => {};
  window.removeEventListener ??= () => {};
  document.documentElement.clientWidth ||= 1000;
  document.documentElement.clientHeight ||= 800;
  const row = (title) => main.all("a").find((a) => a.className.includes("chat-session-item") && a.textContent.includes(title));
  const open = async (title) => {
    await row(title).fire("contextmenu", { preventDefault() {}, clientX: 5, clientY: 5 });
    return byClass(document.body, "div", "chat-session-menu");
  };
  // A project's fold toggle can carry the same text as a project choice in the menu.
  const item = (label) => document.body.all("button").find((b) => b.textContent === label && b.className !== "chat-project-toggle");
  return { open, item };
}

test("row_menu_lists_the_conversation_actions_and_copies_the_id", async (t) => {
  const main = await setup(t);
  const { open, item } = rowMenu(main);
  const menu = await open("Loose");
  assert.deepEqual(menu.all("button").map((b) => b.textContent),
    ["Open in new tab", "Rename", "Copy link", "Move to project", "Fork", "Copy conversation ID", "Delete"]);
  assert.equal(menu.all("div").filter((node) => node.getAttribute("role") === "separator").length, 4);
  let copied = null;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (text) => { copied = text; } } } });
  t.after(() => { delete globalThis.navigator; });
  await item("Copy conversation ID").click();
  await flush();
  assert.equal(copied, "loose");
  assert.equal(byClass(document.body, "div", "chat-session-menu"), undefined);
  assert.match(main.querySelector("aside").textContent, /Conversation ID copied/);
});

test("row_menu_renames_and_deletes_a_conversation_that_is_not_open", async (t) => {
  const main = await setup(t);
  const { open, item } = rowMenu(main);
  const titles = [];
  api.setSessionTitle = async (key, title) => { titles.push([key, title]); return { title }; };
  const deleted = [];
  api.deleteSession = async (key) => { deleted.push(key); };
  await open("Loose");
  await item("Rename").click();
  const dialog = byClass(document.body, "form", "confirm-dialog");
  dialog.querySelector("input").value = "  Renamed ";
  await dialog.fire("submit", { preventDefault() {} });
  await flush();
  assert.deepEqual(titles, [["loose", "Renamed"]]);
  await open("Loose");
  await item("Delete").click();
  await flush();
  await document.body.all("button").find((b) => b.textContent === "Confirm delete").click();
  await flush();
  assert.deepEqual(deleted, ["loose"]);
});

test("row_menu_move_submenu_patches_the_project", async (t) => {
  const main = await setup(t);
  const { open, item } = rowMenu(main);
  const patches = [];
  api.putSessionSettings = async (patch) => { patches.push(patch); };
  await open("Loose");
  await item("Move to project").click();
  assert.equal(item("Move to project").getAttribute("aria-expanded"), "true");
  await item("Work").click();
  await flush();
  assert.deepEqual(patches, [{ conversation_key: "loose", project: "work" }]);
});

test("row_menu_fork_of_another_conversation_opens_it_with_the_fork_flag", async (t) => {
  const main = await setup(t);
  const { open, item } = rowMenu(main);
  await open("Loose");
  await item("Fork").click();
  assert.equal(location.hash, "#/chat/loose?fork=1");
});

test("row_menu_keyboard_enters_the_submenu_and_escape_closes_only_it", async (t) => {
  const main = await setup(t);
  const { open, item } = rowMenu(main);
  const menu = await open("Loose");
  const parent = item("Move to project");
  parent.focus();
  const key = (name) => ({ key: name, bubbles: true, preventDefault() {}, stopPropagation() {} });
  await parent.fire("keydown", key("ArrowRight"));
  assert.equal(parent.getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, item("Work"), "focus lands on the checked project, else the first");
  await item("Work").fire("keydown", key("Escape"));
  assert.equal(parent.getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, parent, "focus returns to the parent item");
  assert.ok(byClass(document.body, "div", "chat-session-menu"), "the main menu stays open");
  await parent.fire("keydown", key("Enter"));
  await parent.fire("keydown", key("ArrowRight"));
  assert.equal(parent.getAttribute("aria-expanded"), "true", "ArrowRight on an open list never closes it");
  await item("Work").fire("keydown", key("ArrowLeft"));
  assert.equal(document.activeElement, parent);
  await menu.fire("keydown", key("Escape"));
  assert.equal(byClass(document.body, "div", "chat-session-menu"), undefined);
});

// ── drag: cancel, re-render, lost pointerup, rollback, other section ───────
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const swallowing = (extra = {}) => ({ ...extra, preventDefault() { this.prevented = true; }, stopPropagation() { this.stopped = true; } });

test("after Escape with the button still down, that pointerup and the click are swallowed", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const orders = [];
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [] }; };
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 14 }));
  await document.fire("pointermove", pointer({ clientY: 250 }));
  await document.fire("keydown", { key: "Escape", preventDefault() {}, stopPropagation() {} });
  await sleep(200); // longer than any fixed window: the guard follows the pointer, not a timer
  const up = swallowing(pointer({ clientY: 250 }));
  await document.fire("pointerup", up);
  assert.equal(up.stopped, true, "the cancelled pointer's pointerup is swallowed");
  const click = swallowing();
  await document.fire("click", click);
  assert.equal(click.prevented, true, "so is the click that follows");
  const later = swallowing();
  await document.fire("click", later);
  assert.equal(later.prevented, undefined, "only that one click");
  assert.deepEqual(orders, []);
  assert.equal(toggleOf(main, "Work").getAttribute("aria-expanded"), "true");
});

test("a click that never comes does not eat the next press's click", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 14 }));
  await document.fire("pointercancel", pointer({}));
  // The next press reaches the document first (the fake DOM keeps document and elements apart).
  await document.fire("pointerdown", pointer({ clientY: 10 }));
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointerup", pointer({ clientY: 10 }));
  const click = swallowing();
  await document.fire("click", click);
  assert.equal(click.prevented, undefined);
});

// A sidebar mounted on its own, so the test can re-render it and lay out any list of projects.
async function plain(t, list) {
  const chat = { isAlive: () => true, resetToNewChat() {} };
  const sidebar = mountSidebar(chat);
  document.body.append(sidebar.node);
  t.after(() => { sidebar.cleanup(); sidebar.node.remove(); });
  api.projects = async () => ({ projects: list });
  await sidebar.loadProjects();
  const root = sidebar.node;
  const groups = (section) => root.all("section").filter((node) => node.getAttribute("data-drag-section") === section);
  const layout = (section) => {
    const wrap = root.all("div").find((node) => node.className === "chat-sidebar-list");
    wrap.getBoundingClientRect = () => ({ top: 0, bottom: 600 });
    groups(section).forEach((node, index) => { node.getBoundingClientRect = () => ({ top: index * 100, bottom: index * 100 + 90 }); });
    return wrap;
  };
  return { chat, root, groups, layout };
}
const loose = (name, position) => ({ ...project, name, label: name, pinned: false, position });

test("a drag inside the unpinned section saves that section's names", async (t) => {
  withStorage(t);
  const { root, groups, layout } = await plain(t, [loose("a", 0), loose("b", 1), loose("c", 2)]);
  layout("others");
  const orders = [];
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [loose("b", 0), loose("c", 1), loose("a", 2)] }; };
  await dragMouse(root, "a", 250);
  assert.deepEqual(orders, [["b", "c", "a"]]);
  assert.deepEqual(groups("others").map((node) => node.getAttribute("data-project-group")), ["b", "c", "a"]);
});

test("a re-render during the press still lifts the group that is now on screen", async (t) => {
  withStorage(t);
  const { chat, root, groups, layout } = await plain(t, [loose("a", 0), loose("b", 1)]);
  const handle = toggleOf(root, "a");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  chat.renderSessionList();
  const fresh = groups("others")[0];
  layout("others");
  await document.fire("pointermove", pointer({ clientY: 14 }));
  assert.notEqual(fresh.getAttribute("data-dragging"), null, "the group is found again by name");
  await document.fire("pointerup", pointer({ clientY: 10 }));
});

test("a re-render asked for during a drag runs when the drag ends", async (t) => {
  withStorage(t);
  const { chat, root, groups, layout } = await plain(t, [loose("a", 0), loose("b", 1)]);
  layout("others");
  const handle = toggleOf(root, "a");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 14 }));
  const during = groups("others")[0];
  chat.renderSessionList();
  assert.equal(groups("others")[0], during, "the dragged group is not replaced while dragging");
  await document.fire("keydown", { key: "Escape", preventDefault() {}, stopPropagation() {} });
  assert.notEqual(groups("others")[0], during, "the deferred render ran after the drag ended");
});

test("a mouse move with no button down cancels the drag (the pointerup was lost)", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  const orders = [];
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [] }; };
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 14, buttons: 1 }));
  assert.notEqual(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
  await document.fire("pointermove", pointer({ clientY: 250, buttons: 0 }));
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
  await document.fire("pointermove", pointer({ clientY: 260, buttons: 1 }));
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null, "the drag is over");
  assert.deepEqual(orders, []);
  // Before the drag starts, a lost button ends the press too.
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 30, buttons: 0 }));
  await document.fire("pointermove", pointer({ clientY: 60, buttons: 1 }));
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
});

test("window blur cancels a drag", async (t) => {
  withStorage(t);
  const blurs = new Set();
  window.addEventListener = (name, callback) => { if (name === "blur") blurs.add(callback); };
  window.removeEventListener = (name, callback) => { if (name === "blur") blurs.delete(callback); };
  t.after(() => { delete window.addEventListener; delete window.removeEventListener; });
  const main = await setup(t);
  laidOut(main);
  const orders = [];
  api.reorderProjects = async (names) => { orders.push(names); return { projects: [] }; };
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", pointer({ target: handle, clientY: 10, bubbles: true }));
  await document.fire("pointermove", pointer({ clientY: 14 }));
  assert.equal(blurs.size, 1);
  for (const callback of blurs) callback();
  assert.equal(groupsOf(main, "Pinned")[0].getAttribute("data-dragging"), null);
  assert.equal(blurs.size, 0, "the listener is removed with the drag");
  await document.fire("pointerup", pointer({ clientY: 250 }));
  assert.deepEqual(orders, []);
});

test("touch scrolling is stopped only while a drag is active, by a listener present from mount", async (t) => {
  withStorage(t);
  const main = await setup(t);
  const wrap = laidOut(main);
  const move = () => { const event = { cancelable: true, preventDefault() { this.prevented = true; } }; return wrap.fire("touchmove", event).then(() => event); };
  assert.equal((await move()).prevented, undefined, "plain scrolling is left alone");
  const touch = (extra) => pointer({ pointerType: "touch", pointerId: 7, ...extra });
  const handle = toggleOf(main, "Work");
  await handle.fire("pointerdown", touch({ target: handle, clientY: 10, bubbles: true }));
  assert.equal((await move()).prevented, undefined, "a pending press does not block scrolling");
  await sleep(420);
  assert.equal((await move()).prevented, true, "once the group is lifted the page must not scroll");
  await document.fire("pointercancel", touch({}));
  assert.equal((await move()).prevented, undefined);
});

test("a failed reorder re-fetches the projects instead of restoring a stale copy", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  api.reorderProjects = async () => { throw new Error("Order not saved"); };
  api.projects = async () => ({ projects: [{ ...project, label: "Work renamed" }, other, third] });
  await dragMouse(main, "Work", 250);
  assert.match(main.textContent, /Order not saved/);
  assert.match(main.textContent, /Work renamed/, "a change made meanwhile is not rolled back");
});

test("a failed reorder falls back to the saved order when the re-fetch fails too", async (t) => {
  withStorage(t);
  const main = await setup(t);
  laidOut(main);
  api.reorderProjects = async () => { throw new Error("Order not saved"); };
  api.projects = async () => { throw new Error("offline"); };
  await dragMouse(main, "Work", 250);
  assert.match(main.textContent, /Order not saved/);
  assert.deepEqual(groupsOf(main, "Pinned").map((node) => node.getAttribute("data-project-group")), ["work", "other", "third"]);
});


// Runs before the Show more test: what Show more opened is kept for the page (module state).
test("the open chat is listed even when it is past a project's first five", async (t) => {
  const chats = Array.from({ length: 18 }, (_, i) => ({ conversation_key: `c${i}`, title: `Chat ${i}`, project: "work" }));
  const main = await setup(t, "c12", renderChat, chats);
  const work = main.all("section").find((n) => n.getAttribute("data-project-group") === "work");
  assert.equal(work.all("a").length, 13);
  assert.equal(work.all("a").at(-1).getAttribute("aria-current"), "true");
});

test("a project lists five chats and Show more adds ten", async (t) => {
  const chats = Array.from({ length: 18 }, (_, i) => ({ conversation_key: `c${i}`, title: `Chat ${i}`, project: "work" }));
  const main = await setup(t, null, renderChat, chats);
  const work = () => main.all("section").find((n) => n.getAttribute("data-project-group") === "work");
  const more = () => work().all("button").find((b) => b.className === "chat-project-more");
  assert.equal(work().all("a").length, 5);
  assert.equal(more().textContent, "Show more (13)");
  await more().fire("click");
  assert.equal(work().all("a").length, 15);
  assert.equal(more().textContent, "Show more (3)");
  await more().fire("click");
  assert.equal(work().all("a").length, 18);
  assert.equal(more(), undefined);
});
