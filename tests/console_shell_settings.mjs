import assert from "node:assert/strict";
import { test } from "node:test";
import { flush, installFakeDom } from "./support/fake-dom.mjs";
import { api } from "../assets/console/js/core/api.js";
import { el } from "../assets/console/js/core/dom.js";
import { isPeekOpen } from "../assets/console/js/components/peek.js";
import { showMenu } from "../assets/console/js/components/left-menus.js";
import { renderSidebar } from "../assets/console/js/components/nav.js";
import { replaceChatHash } from "../assets/console/js/pages/chat/helpers.js";

const host = {
  supported: true, phase: "available",
  running: { hostname: "home-server", platform: "linux", arch: "x64", version: "2.4.9" },
  latest: { version: "v2.4.10" },
};

const accountButton = (sidebar) => sidebar.all("button")
  .find((node) => node.getAttribute("aria-controls") === "console-account-menu");
const findLink = (root, href) => root.all("a").find((node) => node.getAttribute("href") === href);
const mountSidebar = (view = host) => {
  const { body } = installFakeDom();
  const sidebar = renderSidebar({ current: "dashboard", counts: {}, host: view, session: { user: "operator" } });
  body.append(sidebar);
  return sidebar;
};

test("left_nav_keeps_children_and_places_and_drops_host_and_settings_group", () => {
  const sidebar = mountSidebar();
  assert.ok(findLink(sidebar, "#/children"));
  assert.ok(findLink(sidebar, "#/places"));
  assert.ok(!findLink(sidebar, "#/machine"));
  assert.ok(!sidebar.all("span").some((node) => node.textContent === "Settings"));
});

const phone = (t) => {
  const original = globalThis.matchMedia;
  globalThis.matchMedia = (query) => ({ matches: query.startsWith("(max-width") });
  t.after(() => { globalThis.matchMedia = original; });
};
const isMenuOpen = (sidebar) => sidebar.all("div").find((node) => node.className === "sidebar-drawer").getAttribute("data-drawer-open") === "";
const view = (sidebar, id) => sidebar.all("button").find((node) => node.getAttribute("data-view") === id);

test("the menu is a drawer: its button opens it, and a link, Escape or its close button closes it", async () => {
  const sidebar = mountSidebar();
  const toggle = sidebar.all("button").find((node) => node.getAttribute("aria-label") === "Menu");
  for (const dismiss of [
    () => findLink(sidebar, "#/usage").fire("click", { bubbles: true, target: findLink(sidebar, "#/usage") }),
    () => document.fire("keydown", { key: "Escape", preventDefault() {} }),
    () => sidebar.all("button").find((node) => node.getAttribute("aria-label") === "Close menu").click(),
  ]) {
    await toggle.click();
    assert.equal(isMenuOpen(sidebar), true);
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
    await dismiss();
    assert.equal(isMenuOpen(sidebar), false);
  }
  sidebar.dispose();
});

test("on a phone the switch at the top of the menu goes to the chat list, and stays until it is there", async (t) => {
  phone(t);
  const { body } = installFakeDom();
  globalThis.location = { hash: "#/usage" };
  const sidebar = renderSidebar({ current: "usage", counts: {}, chatHash: "#/chat/last" });
  body.append(sidebar);
  showMenu("console");
  assert.equal(isMenuOpen(sidebar), true);
  assert.equal(view(sidebar, "console").getAttribute("aria-checked"), "true");
  await view(sidebar, "chat").click();
  assert.equal(location.hash, "#/chat/last");
  assert.equal(isMenuOpen(sidebar), true);
  sidebar.dispose();

  const { provideMenu } = await import("../assets/console/js/components/left-menus.js");
  let opened = 0;
  const withdraw = provideMenu("chat", () => { opened += 1; });
  assert.equal(opened, 1, "the Chat page shows its list as it arrives");
  // On the Chat page itself nothing is left: the two menus only change places.
  const onChat = renderSidebar({ current: "chat", counts: {} });
  body.append(onChat);
  showMenu("console");
  await view(onChat, "chat").click();
  assert.equal(location.hash, "#/chat/last");
  assert.equal(isMenuOpen(onChat), false);
  assert.equal(opened, 2);
  withdraw();
  onChat.dispose();
});

test("account_button_shows_host_name_and_version", () => {
  const sidebar = mountSidebar();
  assert.match(accountButton(sidebar).textContent, /^Hhome-serverRunning · v2\.4\.9$/);
  const popup = document.getElementById("console-account-menu");
  assert.equal(popup.getAttribute("aria-label"), "Host menu");
  assert.match(popup.textContent, /home-serverHost · v2\.4\.9 · Linux x64Signed in as operator/);
  assert.ok(popup.all("button").some((node) => node.getAttribute("data-menu") === "signout"));
});

test("menu_opens_and_closes_on_escape and outside click", async () => {
  const button = accountButton(mountSidebar());
  const popup = document.getElementById("console-account-menu");
  assert.equal(popup.hidden, true);
  await button.click();
  assert.equal(button.getAttribute("aria-expanded"), "true");
  assert.equal(popup.hidden, false);
  const pressEscape = async () => {
    let intercepted = false;
    await document.fire("keydown", {
      key: "Escape", target: document.activeElement,
      preventDefault() { intercepted = true; },
      stopPropagation() { this.stopped = true; },
    });
    return intercepted;
  };
  document.body.focus();
  assert.equal(await pressEscape(), true);
  assert.equal(popup.hidden, true);
  assert.equal(document.activeElement, button);
  assert.equal(await pressEscape(), false);

  await button.click();
  await document.fire("click", { target: document.body });
  assert.equal(button.getAttribute("aria-expanded"), "false");
  assert.equal(popup.hidden, true);
  assert.equal(await pressEscape(), false);
});

test("update_item_appears_only_when_available", () => {
  const update = (sidebar) => sidebar.all("a").find((node) => node.getAttribute("data-menu") === "update" && !node.hidden);
  assert.equal(update(mountSidebar()).textContent, "Update to v2.4.10");
  assert.equal(update(mountSidebar()).getAttribute("href"), "#/settings/updates");
  for (const phase of ["available", "downloading", "ready", "waiting"]) {
    assert.equal(update(mountSidebar({ ...host, phase, latest: { version: "2.5.0-rc.1" } })).textContent, "Update to v2.5.0-rc.1");
  }
  assert.equal(update(mountSidebar({ ...host, phase: "waiting", restart_only: true })), undefined);
  for (const phase of ["up_to_date", "installing", "restarting", "installed", "failed"]) {
    assert.equal(update(mountSidebar({ ...host, phase })), undefined);
  }
  assert.equal(update(mountSidebar({ ...host, latest: null })), undefined);
  assert.equal(update(mountSidebar({ ...host, supported: false })), undefined);
});

test("the open menu preserves focus when host information arrives, and closes when focus leaves", async () => {
  const sidebar = mountSidebar(null);
  const button = accountButton(sidebar);
  const popup = document.getElementById("console-account-menu");
  const settings = findLink(popup, "#/settings");
  button.focus();
  await button.click();
  settings.focus();
  await button.fire("focusout", { bubbles: true, relatedTarget: settings });
  sidebar.setHost(host);
  assert.equal(accountButton(sidebar), button);
  assert.equal(popup.hidden, false);
  assert.equal(document.activeElement, settings);
  assert.ok(settings.isConnected);
  assert.match(button.textContent, /home-server/);
  assert.equal(findLink(popup, "#/settings/updates").hidden, false);

  document.body.focus();
  await settings.fire("focusout", { bubbles: true, relatedTarget: document.body });
  assert.equal(popup.hidden, true);
});

test("a rejected host update request still renders the fallback account and page", async () => {
  const { body } = installFakeDom({ window: { addEventListener() {} } });
  globalThis.location = { hash: "#/settings/updates" };
  api.hostUpdate = async () => { throw new Error("Host details unavailable"); };
  api.config = async () => ({});
  api.session = async () => ({ user: "operator" });
  const app = el("div", { id: "app" });
  body.append(app);
  // A 401 ends the attention feed, whose timer would keep this test process alive.
  api.chatAttention = async () => { throw Object.assign(new Error("signed out"), { status: 401 }); };
  await import("../assets/console/js/main.js?host-update-rejected");
  await flush();

  const button = accountButton(app);
  assert.equal(button.textContent, "HHost");
  assert.equal(app.all("h1")[0].textContent, "Updates");
});

test("Console entry point and Settings navigation", async (t) => {
  const listeners = {};
  const { body } = installFakeDom({ window: {
    addEventListener(name, listener) { listeners[name] = listener; },
    removeEventListener() {},
  } });
  globalThis.location = { hash: "#/settings/updates" };
  globalThis.requestAnimationFrame = (callback) => callback();
  globalThis.history = { state: null, replaceState(_state, _title, hash) { location.hash = hash; } };
  const app = el("div", { id: "app" });
  body.append(app);

  let shellHostRequests = 0;
  let pageHostRequests = 0;
  api.hostUpdate = async ({ signal }) => {
    if (signal) pageHostRequests += 1;
    else shellHostRequests += 1;
    return host;
  };
  api.config = async () => ({});
  api.session = async () => ({ user: "operator" });
  api.apiKeys = async () => ({ keys: [] });
  api.clients = async () => ({ clients: [] });
  api.children = async () => ({ children: [] });
  const navigate = async (hash) => {
    location.hash = hash;
    listeners.hashchange();
    await flush();
  };
  const sidebar = () => app.all("aside").find((node) => node.className === "sidebar");
  const backLink = () => sidebar().all("a").find((node) => node.textContent === "← Back to Console");
  // A 401 ends the attention feed, whose timer would keep this test process alive.
  api.chatAttention = async () => { throw Object.assign(new Error("signed out"), { status: 401 }); };
  await import("../assets/console/js/main.js");
  await flush();

  await t.test("settings_route_shows_back_link_and_the_settings_pages", () => {
    assert.equal(backLink().getAttribute("href"), "#/dashboard");
    assert.deepEqual(sidebar().all("a").filter((node) => node.getAttribute("data-nav")).map((node) => node.textContent),
      ["General", "AI helpers", "Limits", "Secrets", "Connect other apps", "Updates", "Advanced"]);
    assert.deepEqual(sidebar().all("span").filter((node) => node.className === "nav-section-label").map((node) => node.textContent), ["Basics", "Access", "System"]);
    assert.equal(app.all("h1")[0].textContent, "Updates");
  });

  await t.test("deep_link_into_settings_renders_settings_nav", async () => {
    await navigate("#/settings/endpoint/clients/missing");
    assert.equal(findLink(sidebar(), "#/settings/apps").getAttribute("aria-current"), "page");
    const peek = app.all("aside").find((node) => node !== sidebar());
    assert.match((peek ?? body).textContent, /missing/i);
  });

  await t.test("switching Settings sections destroys the peek of an app before loading", async () => {
    assert.equal(isPeekOpen(), true);
    let finishConfig;
    api.config = () => new Promise((resolve) => { finishConfig = resolve; });
    try {
      const next = navigate("#/settings/general");
      assert.equal(isPeekOpen(), false);
      await document.fire("keydown", { key: "Escape" });
      assert.equal(location.hash, "#/settings/general");
      finishConfig({});
      await next;
    } finally {
      api.config = async () => ({});
    }
  });

  await t.test("old_hashes_redirect_to_settings_routes_keeping_sub_paths", async () => {
    for (const [legacy, canonical] of [
      ["endpoint/clients/a%20b?probe=1", "apps/clients/a%20b?probe=1"],
      ["machine", "advanced"], ["secrets", "secrets"], ["limits", "limits"],
      ["settings/endpoint/clients/a%20b?probe=1", "apps/clients/a%20b?probe=1"],
      ["settings/automation", "helpers"], ["settings/system", "advanced"],
    ]) {
      await navigate(`#/${legacy}`);
      assert.equal(location.hash, `#/settings/${canonical}`);
    }
  });

  await t.test("unknown Settings sections redirect to General", async () => {
    await navigate("#/settings/unknown/nested?probe=1");
    assert.equal(location.hash, "#/settings/general");
    assert.equal(findLink(sidebar(), "#/settings/general").getAttribute("aria-current"), "page");
    assert.equal(document.getElementById("main").all("h1")[0].textContent, "General");
  });

  await t.test("Settings opens General, and on a phone the list of its pages", async (t) => {
    await navigate("#/settings");
    assert.equal(location.hash, "#/settings/general");
    globalThis.matchMedia = () => ({ matches: true });
    t.after(() => { delete globalThis.matchMedia; });
    const needsModel = { enabled: true, candidates: [] };
    Object.assign(api, {
      titleGenerationSettings: async () => needsModel, approvalJudgeSettings: async () => needsModel,
      sourceInspectionSettings: async () => ({ enabled: false, candidates: [] }),
    });
    await navigate("#/settings");
    await flush();
    assert.equal(location.hash, "#/settings");
    const main = document.getElementById("main");
    assert.equal(main.all("h1")[0].textContent, "Settings");
    assert.deepEqual(main.all("strong").map((node) => node.textContent), ["General", "AI helpers", "Limits", "Secrets", "Connect other apps", "Updates", "Advanced"]);
    assert.match(main.textContent, /2 need a model/);
    assert.match(main.textContent, /2\.4\.10 is available/);
    await navigate("#/settings/secrets");
    assert.ok(findLink(document.getElementById("main"), "#/settings"), "a way back to the list");
  });

  await t.test("ctrl_comma_opens_settings", async () => {
    await navigate("#/models?filter=local");
    await document.fire("keydown", { key: ",", ctrlKey: true, preventDefault() {} });
    assert.equal(location.hash, "#/settings/general");
    listeners.hashchange();
    await flush();
  });

  await t.test("back_returns_to_last_console_page", async () => {
    const hash = backLink().getAttribute("href");
    assert.equal(hash, "#/models?filter=local");
    await navigate(hash);
    assert.equal(backLink(), undefined);
  });

  await t.test("the Chat link returns to the conversation that was open", async () => {
    const values = new Map();
    Object.defineProperty(globalThis, "sessionStorage", { configurable: true, writable: true, value: {
      getItem: (key) => values.get(key) ?? null, setItem: (key, value) => values.set(key, value),
    } });
    try {
      const chatLink = () => sidebar().all("a").find((node) => node.getAttribute("data-nav") === "chat");
      await navigate("#/models");
      assert.equal(chatLink().getAttribute("href"), "#/chat");
      // A new chat gets its address after the page was drawn, without a navigation.
      replaceChatHash("chat:one");
      await navigate("#/toolsets");
      assert.equal(chatLink().getAttribute("href"), "#/chat/chat%3Aone");
    } finally {
      delete globalThis.sessionStorage;
    }
  });

  await t.test("moving_between_entries_of_a_list_page_keeps_the_shell_and_header", async () => {
    const alias = { connection: "local", model: "m" };
    api.config = async () => ({ aliases: { a: alias, b: alias } });
    try {
      await navigate("#/aliases/a");
      const main = document.getElementById("main");
      const shell = sidebar();
      const header = main.all("h1")[0];
      assert.equal(header.textContent, "Aliases");
      await navigate("#/aliases/b");
      assert.equal(document.getElementById("main"), main, "the same <main> stays on the page");
      assert.equal(sidebar(), shell, "the sidebar is not drawn again");
      assert.equal(main.all("h1")[0], header, "the page header is not drawn again");
      await navigate("#/toolsets");
      assert.notEqual(document.getElementById("main"), main, "another page gets a new <main>");
    } finally {
      api.config = async () => ({});
    }
  });

  await t.test("host_view_is_not_fetched_on_every_navigation", () => {
    // The second is the phone's list of pages, which says when an update waits.
    assert.equal(shellHostRequests, 2);
    assert.equal(pageHostRequests, 1);
    assert.match(accountButton(sidebar()).textContent, /home-server/);
  });
});
