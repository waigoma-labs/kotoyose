// The Console as a home screen app: the manifest and its icons, the head tags that point at them, a service worker
// that leaves every request alone (its Web Push handlers are covered by console_push.mjs), when it is registered, and the safe areas of what touches the screen's edges.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { afterEach, test } from "node:test";
import vm from "node:vm";

const root = new URL("../assets/console/", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const manifest = () => JSON.parse(read("pwa/manifest.webmanifest"));
const token = (name) => read("css/tokens.css").match(new RegExp(`--${name}:\\s*(#[0-9a-f]{6});`))[1];

/** Width, height and colour type from a PNG's IHDR chunk. */
function png(path) {
  const bytes = readFileSync(new URL(path, root));
  assert.equal(bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", `${path} is a PNG`);
  return { width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
}

/** `/admin/icons/x.png` is served from `pwa/icons/x.png` (console.rs). */
const iconFile = (src) => src.replace(/^\/admin\/icons\//, "pwa/icons/");

test("the manifest installs Chat as a standalone app scoped to the Console", () => {
  const data = manifest();
  assert.equal(data.name, "Kotoyose");
  assert.equal(data.short_name, "Kotoyose");
  assert.equal(data.display, "standalone");
  assert.equal(data.start_url, "/admin/ui#/chat");
  // The narrowest scope that holds every screen: /admin/ui and the sign-in page.
  assert.equal(data.scope, "/admin/");
  assert.equal(data.id, "/admin/ui");
  assert.equal(data.theme_color, token("sidebar"));
  assert.equal(data.background_color, token("page"));
});

test("every manifest icon exists at the size it declares", () => {
  const { icons } = manifest();
  assert.deepEqual(icons.map((icon) => [icon.sizes, icon.purpose]).sort(), [
    ["192x192", "any"], ["512x512", "any"], ["512x512", "maskable"],
  ]);
  for (const icon of icons) {
    assert.equal(icon.type, "image/png");
    const file = iconFile(icon.src);
    assert.ok(existsSync(new URL(file, root)), file);
    const { width, height } = png(file);
    assert.equal(`${width}x${height}`, icon.sizes, file);
  }
});

for (const page of ["index.html", "login.html"]) {
  test(`${page} points at the manifest and draws edge to edge`, () => {
    const html = read(page);
    assert.match(html, /<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">/);
    assert.match(html, /<link rel="manifest" href="\/admin\/manifest\.webmanifest">/);
    assert.ok(html.includes(`<meta name="theme-color" content="${manifest().theme_color}">`));
    assert.match(html, /<meta name="mobile-web-app-capable" content="yes">/);
    assert.match(html, /<meta name="apple-mobile-web-app-capable" content="yes">/);
    // Opaque: the page starts under iOS's status bar, never behind it.
    assert.match(html, /<meta name="apple-mobile-web-app-status-bar-style" content="black">/);
    assert.match(html, /<meta name="apple-mobile-web-app-title" content="Kotoyose">/);
    const touch = html.match(/<link rel="apple-touch-icon" sizes="180x180" href="([^"]+)">/);
    assert.ok(touch, "apple-touch-icon");
    assert.deepEqual(png(iconFile(touch[1])), { width: 180, height: 180 });
  });
}

const ORIGIN = "https://host.example";

/** The service worker with a Host whose page names the files of `version`, and a cache kept in memory. */
function worker() {
  const host = { version: "v1", signedOut: false, offline: false, asked: [] };
  const listeners = new Map();
  const told = [];
  const store = new Map();
  const pathOf = (request) => new URL(typeof request === "string" ? request : request.url, ORIGIN).pathname;
  const cache = {
    match: async (request) => store.get(pathOf(request))?.clone(),
    put: async (request, response) => { store.set(pathOf(request), response.clone()); },
    addAll: async (paths) => { for (const path of paths) store.set(path, await fetch(path)); },
    keys: async () => [...store.keys()].map((path) => ({ url: `${ORIGIN}${path}` })),
    delete: async (request) => store.delete(pathOf(request)),
  };
  async function fetch(request) {
    const path = pathOf(request);
    host.asked.push(path);
    if (host.offline) throw new TypeError("offline");
    if (path === "/admin/ui") {
      if (host.signedOut) return { ok: false, type: "opaqueredirect", clone() { return this; } };
      return new Response(`<link href="/admin/ui/console/${host.version}/bundle.css"><script src="/admin/ui/console/${host.version}/js/bundle/app.js">`);
    }
    return new Response(path, { status: path.includes(`/${host.version}/`) ? 200 : 404 });
  }
  const self = {
    addEventListener: (type, listener) => listeners.set(type, listener),
    skipWaiting: async () => { told.push("skipped"); },
    location: new URL(`${ORIGIN}/admin/sw.js`),
    clients: { claim: async () => { told.push("claimed"); }, get: async () => ({ postMessage: ({ type }) => told.push(type) }) },
  };
  vm.runInNewContext(read("pwa/sw.js"), {
    self, fetch, URL, caches: { open: async () => cache, delete: async () => { store.clear(); } },
  });
  /** The answer's text, or null when the worker leaves the request alone. */
  async function request(path, { mode = "cors", method = "GET", origin = ORIGIN } = {}) {
    const waits = [];
    let answer = null;
    listeners.get("fetch")({
      request: { url: `${origin}${path}`, mode, method }, resultingClientId: "window",
      respondWith: (promise) => { answer = promise; }, waitUntil: (promise) => waits.push(promise),
    });
    const text = answer && await (await answer).text();
    await Promise.all(waits);
    return text;
  }
  return { host, listeners, told, store, request, open: () => request("/admin/ui", { mode: "navigate" }) };
}

test("the service worker installs and activates at once, and keeps the program for the next opening", async () => {
  const { listeners, told, host, open } = worker();
  assert.deepEqual([...listeners.keys()].sort(), ["activate", "fetch", "install", "notificationclick", "push", "pushsubscriptionchange"]);
  const waits = [];
  for (const type of ["install", "activate"]) listeners.get(type)({ waitUntil: (promise) => waits.push(promise) });
  await Promise.all(waits);
  assert.deepEqual(told, ["skipped", "claimed"]);
  host.offline = true;
  assert.match(await open(), /v1/);
});

test("the service worker leaves everything but the program alone and keeps nothing else", async () => {
  const { request, store, open } = worker();
  await open();
  for (const [path, options] of [
    ["/admin/config"], ["/admin/sessions/chat%3Aa"], ["/admin/chat/turns"], ["/admin/login", { mode: "navigate" }],
    ["/admin/ui", {}], ["/admin/ui?x=1", { mode: "navigate" }], ["/admin/ui/console/v1/x.js", { method: "POST" }],
    ["/admin/ui/console/v1/x.js", { origin: "https://other.example" }],
  ]) assert.equal(await request(path, options), null, path);
  assert.deepEqual([...store.keys()].sort(), ["/admin/ui", "/admin/ui/console/v1/bundle.css", "/admin/ui/console/v1/js/bundle/app.js"]);
});

test("the kept program opens without the Host, and a newer one replaces it whole", async () => {
  const { host, told, store, request, open } = worker();
  await open();
  host.offline = true;
  assert.match(await open(), /v1/);
  assert.equal(await request("/admin/ui/console/v1/js/bundle/app.js"), "/admin/ui/console/v1/js/bundle/app.js");

  host.offline = false;
  await open();
  assert.deepEqual(told, [], "the same program: nothing to tell");
  host.version = "v2";
  assert.match(await open(), /v1/, "the kept one opens at once");
  assert.deepEqual(told, ["kotoyose:program"]);
  assert.match(await open(), /v2/);
  assert.ok([...store.keys()].every((path) => !path.includes("/v1/")));
});

test("a window that got the older program is told even when something else kept the newer one meanwhile", async () => {
  const { host, listeners, told, open } = worker();
  await open();
  host.version = "v2";
  const waits = [];
  const opened = open();
  listeners.get("activate")({ waitUntil: (promise) => waits.push(promise) });
  const text = await opened;
  await Promise.all(waits);
  if (text.includes("v1")) assert.ok(told.includes("kotoyose:program"));
  assert.match(await open(), /v2/);
});

test("a program with a missing file, or of an owner who signed out, is not opened from the device", async () => {
  const { host, store, open } = worker();
  await open();
  store.delete("/admin/ui/console/v1/bundle.css");
  host.version = "v2";
  assert.match(await open(), /v2/);
  host.signedOut = true;
  await open();
  assert.equal(store.size, 0);
});

test("a window that has just opened loads the newer program, unless something is typed", async () => {
  const { listenForNewProgram } = await registration();
  for (const [at, unsaved, reloads] of [[1000, false, 1], [1000, true, 0], [60_000, false, 0]]) {
    let listener;
    let count = 0;
    listenForNewProgram({
      env: { navigator: { serviceWorker: { addEventListener: (_, value) => { listener = value; } } } },
      now: () => at, unsaved: () => unsaved, reload: () => { count += 1; },
    });
    listener({ data: { type: "other" } });
    listener({ data: { type: "kotoyose:program" } });
    assert.equal(count, reloads);
  }
});

const registration = () => import("../assets/console/js/core/service-worker.js");

function browser({ secure = true, worker = true, fails = false } = {}) {
  const calls = [];
  const serviceWorker = {
    async register(url, options) {
      calls.push([url, options]);
      if (fails) throw new Error("SecurityError");
      return { scope: options.scope };
    },
  };
  return { calls, env: { isSecureContext: secure, navigator: worker ? { serviceWorker } : {} } };
}

afterEach(() => { delete globalThis.window; });

test("the service worker is registered for the Console in a secure context", async () => {
  const { registerServiceWorker } = await registration();
  const { calls, env } = browser();
  assert.deepEqual(await registerServiceWorker(env), { scope: "/admin/" });
  assert.deepEqual(calls, [["/admin/sw.js", { scope: "/admin/", updateViaCache: "none" }]]);
});

test("no registration over plain HTTP, without serviceWorker, or inside the desktop app", async () => {
  const { registerServiceWorker } = await registration();
  for (const options of [{ secure: false }, { worker: false }]) {
    const { calls, env } = browser(options);
    assert.equal(await registerServiceWorker(env), null);
    assert.deepEqual(calls, []);
  }
  globalThis.window = { ipc: { postMessage() {} } };
  const { calls, env } = browser();
  assert.equal(await registerServiceWorker(env), null);
  assert.deepEqual(calls, []);
});

test("a failed registration leaves the page alone", async () => {
  const { registerServiceWorker } = await registration();
  const { env } = browser({ fails: true });
  assert.equal(await registerServiceWorker(env), null);
  // Some browsers throw on the property itself (blocked storage).
  const blocked = { isSecureContext: true, navigator: { get serviceWorker() { throw new Error("denied"); } } };
  assert.equal(await registerServiceWorker(blocked), null);
});

test("the Console registers the service worker when it starts", () => {
  assert.match(read("js/main.js"), /^registerServiceWorker\(\);$/m);
});

/** The declarations of the first rule for `selector`, inside `@media (<media>)` when one is given. */
function rule(path, selector, media) {
  let css = read(path);
  if (media) {
    const blocks = [...css.matchAll(new RegExp(`@media \\(${media}\\) \\{\\n([\\s\\S]*?)^\\}`, "gm"))];
    css = blocks.map((block) => block[1]).join("\n");
  }
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = css.match(new RegExp(`^\\s*${escaped}\\s*\\{([^}]*)\\}`, "m"));
  assert.ok(match, `Missing CSS rule for ${selector} in ${path}`);
  return match[1];
}

const inset = (side) => new RegExp(`env\\(safe-area-inset-${side}\\)`);

function assertInsets(declarations, sides, what) {
  for (const side of sides) assert.match(declarations, inset(side), `${what}: ${side}`);
}

test("everything that touches a screen edge keeps clear of the notch and the home bar", () => {
  assertInsets(rule("css/base.css", "body"), ["left", "right"], "page");
  assertInsets(rule("css/base.css", ".sidebar", "max-width: 900px"), ["top"], "top bar");
  assertInsets(rule("css/base.css", ".sidebar-drawer[data-drawer-open]", "max-width: 900px"), ["top", "bottom", "left"], "menu");
  assertInsets(rule("css/base.css", ".main", "max-width: 900px"), ["bottom"], "page end");
  assertInsets(rule("css/pages/chat.css", ".main--chat"), ["bottom"], "composer in the console view");
  assertInsets(rule("css/pages/chat-focus.css", "[data-chat-focus] .main--chat"), ["top"], "focus view header");
  assertInsets(rule("css/pages/chat.css", ".chat-sidebar[data-drawer-open]", "max-width: 640px"), ["top", "bottom", "left"], "chat list");
  assertInsets(rule("css/pages/chat-side-pane.css", ".chat-side-pane[data-drawer-open]", "max-width: 640px"), ["top", "bottom", "left", "right"], "side pane");
  assertInsets(rule("css/components.css", ".peek-root:not(.is-inline) .peek-panel"), ["top", "bottom", "right"], "side peek");
  assertInsets(rule("css/components/image-lightbox.css", ".image-lightbox-close"), ["top", "right"], "lightbox close");
});
