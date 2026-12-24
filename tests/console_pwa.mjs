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

test("the service worker installs and activates, and never touches a request or a cache", async () => {
  const source = read("pwa/sw.js");
  const listeners = new Map();
  let skipped = 0;
  let claimed = 0;
  const self = {
    addEventListener: (type, listener) => listeners.set(type, listener),
    skipWaiting: async () => { skipped += 1; },
    clients: { claim: async () => { claimed += 1; } },
  };
  // No `fetch`, `caches` or `importScripts` exist here: using one throws.
  vm.runInNewContext(source, { self });
  assert.deepEqual([...listeners.keys()].sort(), ["activate", "install", "notificationclick", "push", "pushsubscriptionchange"]);
  const waits = [];
  const event = { waitUntil: (promise) => waits.push(promise) };
  listeners.get("install")(event);
  listeners.get("activate")(event);
  await Promise.all(waits);
  assert.deepEqual([skipped, claimed], [1, 1]);
  assert.doesNotMatch(source, /onfetch|caches\b|importScripts/);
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
  assertInsets(rule("css/base.css", ".sidebar.is-menu-open .sidebar-drawer", "max-width: 900px"), ["top", "bottom"], "menu");
  assertInsets(rule("css/base.css", ".main", "max-width: 900px"), ["bottom"], "page end");
  assertInsets(rule("css/pages/chat.css", ".main--chat"), ["bottom"], "composer in the console view");
  assertInsets(rule("css/pages/chat-focus.css", "[data-chat-focus] .main--chat"), ["top"], "focus view header");
  assertInsets(rule("css/pages/chat.css", ".chat-sidebar[data-drawer-open]", "max-width: 640px"), ["top", "bottom", "left"], "chat list");
  assertInsets(rule("css/pages/chat-side-pane.css", ".chat-side-pane[data-drawer-open]", "max-width: 640px"), ["top", "bottom", "left", "right"], "side pane");
  assertInsets(rule("css/components.css", ".peek-root:not(.is-inline) .peek-panel"), ["top", "bottom", "right"], "side peek");
  assertInsets(rule("css/components/image-lightbox.css", ".image-lightbox-close"), ["top", "right"], "lightbox close");
});
