// The Console's service worker, served as /admin/sw.js. It receives Web Push, and keeps the program of the Console (its
// page, scripts and styles) on the device so that it opens without waiting for the line. It keeps nothing else: every API
// call and stream goes to the Host as without it, and no conversation stays on the device.
const SHELL = "kotoyose-shell";
const PAGE = "/admin/ui";
const ASSETS = "/admin/ui/console/";

self.addEventListener("install", (event) => { event.waitUntil(self.skipWaiting()); });
self.addEventListener("activate", (event) => {
  // The page that installed this one was opened without it: keep the program now, so that the very next opening is quick.
  event.waitUntil(Promise.all([self.clients.claim(), readPage().then(keepPage).catch(() => {})]));
});

// ---- The program ----

const assetsOf = (html) => [...new Set(html.match(/\/admin\/ui\/console\/[^"]+/g) ?? [])];

const readPage = () => fetch(PAGE, { credentials: "same-origin", redirect: "manual", cache: "no-cache" });

/** The kept page, only while everything it needs to start is kept too: the Host has the files of one version only. */
async function keptPage() {
  const cache = await caches.open(SHELL);
  const page = await cache.match(PAGE);
  if (!page) return null;
  const files = await Promise.all(assetsOf(await page.clone().text()).map((path) => cache.match(path)));
  return files.every(Boolean) ? page : null;
}

/** Keeps the Host's page and its files if they differ from the kept ones. Returns the page's text once it is kept. */
async function keepPage(response) {
  const cache = await caches.open(SHELL);
  // Signed out (sent to the login page), or an error: the next opening asks the Host.
  if (!response.ok || response.redirected || response.type === "opaqueredirect") {
    if (response.type === "opaqueredirect" || response.redirected) await caches.delete(SHELL);
    return null;
  }
  const html = await response.clone().text();
  const before = await cache.match(PAGE);
  if (before && (await before.text()) === html && await keptPage()) return html;
  const paths = assetsOf(html);
  if (!paths.length) return null;
  await cache.addAll(paths);
  await cache.put(PAGE, response);
  const version = paths[0].slice(0, paths[0].indexOf("/", ASSETS.length) + 1);
  for (const request of await cache.keys()) {
    const { pathname } = new URL(request.url);
    if (pathname.startsWith(ASSETS) && !pathname.startsWith(version)) await cache.delete(request);
  }
  return html;
}

async function openPage(event) {
  const kept = await keptPage().catch(() => null);
  if (!kept) {
    const response = await fetch(event.request);
    event.waitUntil(keepPage(response.clone()).catch(() => {}));
    return response;
  }
  // The kept one opens at once; a newer one is fetched meanwhile, and the window that shows the old one is told.
  // Compared with what this window got, not with what is kept by now: another window, or an updated service worker, may
  // have kept the newer one first.
  const shown = kept.clone().text();
  event.waitUntil((async () => {
    const newest = await keepPage(await readPage());
    if (!newest || newest === await shown) return;
    const client = event.resultingClientId ? await self.clients.get(event.resultingClientId) : null;
    client?.postMessage({ type: "kotoyose:program" });
  })().catch(() => {}));
  return kept;
}

async function openAsset(request) {
  const cache = await caches.open(SHELL);
  const kept = await cache.match(request);
  if (kept) return kept;
  const response = await fetch(request);
  // Only beside a kept page of the same version: a file of another one would never be used.
  if (response.ok && await cache.match(PAGE)) await cache.put(request, response.clone()).catch(() => {});
  return response;
}

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (request.mode === "navigate" && url.pathname === PAGE && !url.search) event.respondWith(openPage(event));
  else if (url.pathname.startsWith(ASSETS)) event.respondWith(openAsset(request));
});

// ---- Web Push ----

// The fixed text of each kind (the same as core/desktop-bridge.js). A push carries no other words than the
// conversation's title: never a prompt, a reply or what an approval is about.
const TITLES = {
  approval: "Approval needed",
  question: "The agent has a question",
  completed: "Reply ready",
  failed: "Turn failed",
  test: "Notifications are working",
};
const FALLBACK = "Something needs your attention";
const ICON = "/admin/icons/icon-192.png";

const text = (value, max) => (typeof value === "string" ? value.slice(0, max) : "");

/** `[title, options]` of the notification; the fixed fallback for a push that cannot be read. */
function notificationOf(data) {
  let message = null;
  try {
    message = data?.json();
  } catch {
    // Every push must show a notification (iOS takes the permission away otherwise).
  }
  const title = Object.hasOwn(TITLES, message?.kind ?? "") ? TITLES[message.kind] : FALLBACK;
  const tag = text(message?.tag, 64);
  return [title, {
    body: text(message?.conversation_title, 120),
    icon: ICON,
    data: { conversationKey: text(message?.conversation_key, 512) },
    // One per conversation and kind; a newer one still alerts.
    ...(tag && { tag, renotify: true }),
  }];
}

self.addEventListener("push", (event) => {
  const [title, options] = notificationOf(event.data);
  event.waitUntil(self.registration.showNotification(title, options)
    .catch(() => self.registration.showNotification(FALLBACK)));
});

/** Brings an open Console to `hash` without loading it again, or opens one. Only ever this origin's /admin/ui. */
async function openConsole(hash) {
  const windows = (await self.clients.matchAll({ type: "window", includeUncontrolled: true })).filter((client) => {
    const url = new URL(client.url);
    return url.origin === self.location.origin && url.pathname === "/admin/ui";
  });
  const open = windows.find((client) => client.focused)
    ?? windows.find((client) => client.visibilityState === "visible")
    ?? windows[0];
  if (!open) {
    await self.clients.openWindow(`/admin/ui${hash ?? "#/chat"}`);
    return;
  }
  await open.focus();
  if (hash) open.postMessage({ type: "kotoyose:open", hash });
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const key = event.notification.data?.conversationKey;
  event.waitUntil(openConsole(typeof key === "string" && key ? `#/chat/${encodeURIComponent(key)}` : null));
});

async function host(method, path, body) {
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers: { "X-Kotoyose-Admin": "1", ...(body && { "Content-Type": "application/json" }) },
    ...(body && { body: JSON.stringify(body) }),
  });
  if (!response.ok) throw new Error(`${path}: ${response.status}`);
  return response.json();
}

/** The Host's id of a subscription (the same rule as core/push.js). */
async function deviceId(endpoint) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(endpoint));
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("").slice(0, 32);
}

const keyBytes = (value) => Uint8Array.from(atob(value.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));

/** The browser replaced the subscription: register the new one. Without a session the page does it at next start. */
async function resubscribe({ oldSubscription, newSubscription }) {
  const applicationServerKey = oldSubscription?.options?.applicationServerKey
    ?? keyBytes((await host("GET", "/admin/push/key")).public_key);
  const subscription = newSubscription
    ?? await self.registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey });
  await host("POST", "/admin/push/subscriptions", subscription.toJSON());
  if (oldSubscription && oldSubscription.endpoint !== subscription.endpoint) {
    await host("DELETE", `/admin/push/subscriptions/${await deviceId(oldSubscription.endpoint)}`);
  }
}

self.addEventListener("pushsubscriptionchange", (event) => {
  event.waitUntil(resubscribe(event).catch(() => {}));
});
