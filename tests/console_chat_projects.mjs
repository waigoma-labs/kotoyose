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
async function setup(t, key = null, render = renderChat) {
  const main = el("main");
  document.body.append(main);
  api.componentsCatalog = async () => ({ places: [{ name: "host", roots: ["/"] }],
    models: [{ model_ref: "claude/sol", label: "Sol", efforts: ["high"], places: { host: { connection: "sol-login" } } }],
    toolsets: [{ name: "coding" }], presets: [{ id: "ask", label: "Ask" }] });
  api.tags = async () => ({});
  api.projects = async () => ({ projects: [project, other, third, { ...other, name: "unpinned", label: "Unpinned", pinned: false }] });
  api.sessions = async () => ({ items: [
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
  assert.match(pinned.textContent, /Workhost · work.*Assigned/);
  assert.doesNotMatch(pinned.textContent, /Unpinned|No project/);
  assert.match(main.querySelector("aside").textContent, /Unpinned.*No project.*Loose/);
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
    model: null, effort: null, toolset: null, approval: null, pinned: false, position: 0,
  }]]);
});

test("pin_and_reorder_call_put_project", async (t) => {
  const main = await setup(t);
  const calls = [];
  api.putProject = async (name, body) => { calls.push([name, body]); return { project: { name, ...body } }; };
  assert.ok(button(main, "Move down"));
  await button(main, "Move down").click();
  assert.deepEqual(calls.map(([name, body]) => [name, body.position]), [["third", 3], ["work", 2]]);
  assert.equal(document.activeElement.getAttribute("data-project"), "work");
  await button(main, "Unpin").click();
  assert.equal(calls.at(-1)[1].pinned, false);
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

test("failed reorder restores earlier writes and reports the server error", async (t) => {
  const main = await setup(t);
  const calls = [];
  api.putProject = async (name, body) => {
    calls.push([name, body.position]);
    if (name === "work") throw new Error("Place offline");
    return { project: { name, ...body } };
  };
  await button(main, "Move down").click();
  assert.deepEqual(calls, [["third", 3], ["work", 2], ["third", 2]]);
  assert.match(main.textContent, /Place offline/);
  assert.equal(document.activeElement.getAttribute("data-project"), "work");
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
  const item = (label) => document.body.all("button").find((b) => b.textContent === label);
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
