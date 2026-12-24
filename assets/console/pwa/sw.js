// The Console's service worker, served as /admin/sw.js. It installs, takes over and receives Web Push: it handles no
// requests and stores nothing, so every page, API call and stream goes to the Host as without it, and no conversation
// stays on the device.
self.addEventListener("install", (event) => { event.waitUntil(self.skipWaiting()); });
self.addEventListener("activate", (event) => { event.waitUntil(self.clients.claim()); });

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
