// Web Push in the Console: the service worker's notifications and clicks, turning them on and off for this device,
// what the settings show in each state, and that the page does not notify a second time.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { afterEach, test } from "node:test";
import vm from "node:vm";

import { installFakeDom, flush } from "./support/fake-dom.mjs";

const storage = () => {
  const items = new Map();
  return {
    items,
    getItem: (key) => items.get(key) ?? null,
    setItem: (key, value) => items.set(key, String(value)),
    removeItem: (key) => items.delete(key),
  };
};
installFakeDom();
globalThis.localStorage = storage();

const push = await import("../assets/console/js/core/push.js");
const { listenForNotificationClicks } = await import("../assets/console/js/core/service-worker.js");
const { pushSettingsSection } = await import("../assets/console/js/pages/chat/push-settings.js");
const { notifications } = await import("../assets/console/js/pages/chat/notifications.js");
const { NOTIFY_TITLES } = await import("../assets/console/js/core/desktop-bridge.js");

afterEach(() => {
  delete globalThis.window.ipc;
  delete globalThis.Notification;
  globalThis.localStorage.items.clear();
});

const source = readFileSync(new URL("../assets/console/pwa/sw.js", import.meta.url), "utf8");
const ORIGIN = "https://host.test";
const idOf = (endpoint) => createHash("sha256").update(endpoint).digest("hex").slice(0, 32);
/** Values made inside the worker's realm, as plain ones. */
const plain = (value) => JSON.parse(JSON.stringify(value));

/** The service worker run alone, with the windows and the registration it may use. */
function worker({ windows = [], show, fetch, subscription } = {}) {
  const listeners = new Map();
  const shown = [];
  const opened = [];
  const self = {
    location: new URL(`${ORIGIN}/admin/sw.js`),
    addEventListener: (type, listener) => listeners.set(type, listener),
    registration: {
      showNotification: show ?? (async (title, options) => { shown.push([title, options]); }),
      pushManager: { subscribe: async () => subscription },
    },
    clients: {
      matchAll: async () => windows,
      openWindow: async (url) => { opened.push(url); },
    },
  };
  vm.runInNewContext(source, {
    self, URL, TextEncoder, crypto: globalThis.crypto, atob: globalThis.atob, ...(fetch && { fetch }),
  });
  const dispatch = async (type, event) => {
    const waits = [];
    listeners.get(type)({ ...event, waitUntil: (promise) => waits.push(promise) });
    assert.ok(waits.length, `${type} keeps the worker alive`);
    await Promise.all(waits);
  };
  return { dispatch, shown, opened };
}

const data = (value) => ({ json: () => (typeof value === "string" ? JSON.parse(value) : value) });

test("a push shows one notification with the fixed text of its kind and the conversation's title", async () => {
  for (const [kind, title] of Object.entries(NOTIFY_TITLES)) {
    const { dispatch, shown } = worker();
    await dispatch("push", { data: data({ kind, conversation_key: "chat:a", conversation_title: "Release", tag: "t1" }) });
    assert.equal(shown.length, 1, kind);
    assert.equal(shown[0][0], title);
    const options = plain(shown[0][1]);
    assert.equal(options.body, "Release");
    assert.equal(options.tag, "t1");
    assert.equal(options.renotify, true);
    assert.deepEqual(options.data, { conversationKey: "chat:a" });
  }
  const { dispatch, shown } = worker();
  await dispatch("push", { data: data({ kind: "test", tag: "t2" }) });
  assert.equal(shown[0][0], "Notifications are working");
  // Whatever else a message carries is never shown.
  await dispatch("push", { data: data({ kind: "approval", title: "rm -rf", body: "the prompt" }) });
  assert.equal(shown[1][0], NOTIFY_TITLES.approval);
  assert.equal(shown[1][1].body, "");
});

test("a push that cannot be read still shows a notification", async () => {
  for (const event of [{ data: null }, { data: data("{nonsense") }, { data: data(null) },
    { data: data({ kind: "toString" }) }, { data: data(7) }]) {
    const { dispatch, shown } = worker();
    await dispatch("push", event);
    assert.equal(shown.length, 1);
    assert.equal(shown[0][0], "Something needs your attention");
  }
  const calls = [];
  const { dispatch } = worker({ show: async (...args) => { calls.push(args); if (calls.length === 1) throw new TypeError("bad"); } });
  await dispatch("push", { data: data({ kind: "approval" }) });
  assert.equal(calls.length, 2);
  assert.equal(calls[1][0], "Something needs your attention");
});

function consoleWindow(url, state = {}) {
  const window = {
    url, focused: false, visibilityState: "hidden", ...state, messages: [], focuses: 0,
    postMessage(message) { window.messages.push(message); },
    async focus() { window.focuses += 1; },
  };
  return window;
}

const click = (conversationKey) => {
  const notification = { data: { conversationKey }, closed: false, close() { this.closed = true; } };
  return { notification };
};

test("pressing a notification brings an open Console to that conversation without reloading it", async () => {
  const login = consoleWindow(`${ORIGIN}/admin/login`);
  const elsewhere = consoleWindow("https://evil.test/admin/ui");
  const hidden = consoleWindow(`${ORIGIN}/admin/ui#/chat`);
  const front = consoleWindow(`${ORIGIN}/admin/ui#/settings`, { visibilityState: "visible" });
  const { dispatch, opened } = worker({ windows: [login, elsewhere, hidden, front] });
  const event = click("chat:a/b");
  await dispatch("notificationclick", event);
  assert.equal(event.notification.closed, true);
  assert.equal(front.focuses, 1);
  assert.deepEqual(plain(front.messages), [{ type: "kotoyose:open", hash: "#/chat/chat%3Aa%2Fb" }]);
  assert.deepEqual([login.focuses, elsewhere.focuses, hidden.focuses], [0, 0, 0]);
  assert.deepEqual(opened, []);
  // Without a conversation (the test notification) the window is only brought forward.
  await dispatch("notificationclick", click(""));
  assert.equal(front.focuses, 2);
  assert.equal(front.messages.length, 1);
});

test("without an open Console the notification opens one on its own origin only", async () => {
  const { dispatch, opened } = worker({ windows: [consoleWindow(`${ORIGIN}/admin/login`)] });
  await dispatch("notificationclick", click("https://evil.test/#x"));
  await dispatch("notificationclick", click(undefined));
  assert.deepEqual(opened, ["/admin/ui#/chat/https%3A%2F%2Fevil.test%2F%23x", "/admin/ui#/chat"]);
});

test("a replaced subscription is registered again and the old one removed", async () => {
  const calls = [];
  const fetch = async (path, init = {}) => {
    calls.push([init.method ?? "GET", path, init]);
    return { ok: true, json: async () => ({}) };
  };
  const fresh = { endpoint: "https://fcm.googleapis.com/new", toJSON: () => ({ endpoint: "https://fcm.googleapis.com/new" }) };
  const { dispatch } = worker({ fetch, subscription: fresh });
  await dispatch("pushsubscriptionchange", {
    oldSubscription: { endpoint: "https://fcm.googleapis.com/old", options: { applicationServerKey: new Uint8Array([4]) } },
    newSubscription: null,
  });
  assert.deepEqual(calls.map(([method, path]) => [method, path]), [
    ["POST", "/admin/push/subscriptions"],
    ["DELETE", `/admin/push/subscriptions/${idOf("https://fcm.googleapis.com/old")}`],
  ]);
  for (const [, , init] of calls) {
    assert.equal(init.credentials, "same-origin");
    assert.equal(init.headers["X-Kotoyose-Admin"], "1");
  }
});

test("the page follows the worker's request to open a conversation, and nothing else", () => {
  let receive;
  let started = false;
  const env = {
    location: { hash: "#/settings" },
    navigator: { serviceWorker: { addEventListener: (_type, fn) => { receive = fn; }, startMessages: () => { started = true; } } },
  };
  listenForNotificationClicks(env);
  assert.equal(started, true);
  for (const message of [null, { type: "other", hash: "#/chat/x" }, { type: "kotoyose:open", hash: "https://evil.test/" },
    { type: "kotoyose:open", hash: 3 }]) {
    receive({ data: message });
  }
  assert.equal(env.location.hash, "#/settings");
  receive({ data: { type: "kotoyose:open", hash: "#/chat/chat%3Aa" } });
  assert.equal(env.location.hash, "#/chat/chat%3Aa");
});

// ---- This device ----

const KEY = Buffer.from([4, ...Array(64).fill(1)]).toString("base64url");
const ENDPOINT = "https://fcm.googleapis.com/fcm/send/this";

/** A browser that can receive Web Push, and a Host that keeps the registered devices. */
function device({ permission = "default", answer = "granted", agent = "Android", standalone = false, secure = true,
  supported = true, others = [] } = {}) {
  const log = [];
  let subscription = null;
  const make = (key = KEY) => {
    subscription = {
      endpoint: ENDPOINT,
      options: { applicationServerKey: new Uint8Array(Buffer.from(key, "base64url")).buffer },
      toJSON: () => ({ endpoint: ENDPOINT, keys: {} }),
      unsubscribe: async () => { log.push("unsubscribe"); subscription = null; return true; },
    };
    return subscription;
  };
  const registration = {
    pushManager: {
      getSubscription: async () => subscription,
      subscribe: async (options) => { log.push(["subscribe", options.userVisibleOnly]); return make(); },
    },
  };
  const NotificationApi = {
    permission,
    requestPermission: async () => { log.push("permission"); NotificationApi.permission = answer; return answer; },
  };
  const env = {
    isSecureContext: secure,
    localStorage: storage(),
    Notification: supported ? NotificationApi : undefined,
    PushManager: supported ? function PushManager() {} : undefined,
    matchMedia: () => ({ matches: standalone }),
    navigator: {
      userAgent: agent,
      maxTouchPoints: 0,
      serviceWorker: supported
        ? { register: async () => registration, ready: Promise.resolve(registration), getRegistration: async () => registration }
        : undefined,
    },
  };
  const devices = others.map((id) => ({ id, device: "Firefox on Linux", created_at: "2026-12-01T00:00:00Z", last_success_at: null }));
  const api = {
    failing: new Set(),
    async call(name, result) {
      log.push(name);
      if (api.failing.has(name)) throw new Error(`${name} failed`);
      return result();
    },
    webPushKey: () => api.call("key", () => ({ public_key: KEY })),
    webPushDevices: () => api.call("devices", () => ({ subscriptions: [...devices] })),
    webPushSubscribe: (body) => api.call("register", () => {
      const row = { id: idOf(body.endpoint), device: "Chrome on Android", created_at: "2026-12-24T00:00:00Z", last_success_at: null };
      devices.push(row);
      return row;
    }),
    webPushRemove: (id) => api.call(`remove ${id}`, () => {
      const at = devices.findIndex((row) => row.id === id);
      if (at >= 0) devices.splice(at, 1);
      return { deleted: at >= 0 };
    }),
    webPushTest: (id) => api.call(`test ${id}`, () => ({ sent: true })),
  };
  const client = push.createPushClient({ env, api });
  return { env, api, client, log, devices, make, subscription: () => subscription, flag: () => env.localStorage.getItem(push.PUSH_DEVICE_KEY) };
}

test("why notifications cannot be turned on is told apart", () => {
  const ios = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)";
  assert.equal(push.pushSupport(device().env), null);
  assert.equal(push.pushSupport(device({ secure: false }).env), "insecure");
  // iOS offers push only to a Home Screen app; in a tab the browser has no PushManager at all.
  assert.equal(push.pushSupport(device({ agent: ios, supported: false }).env), "ios-install");
  assert.equal(push.pushSupport(device({ agent: ios, standalone: true }).env), null);
  const iPad = device({ agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)" }).env;
  assert.equal(push.pushSupport(iPad), null);
  iPad.navigator.maxTouchPoints = 5;
  assert.equal(push.pushSupport(iPad), "ios-install");
  assert.equal(push.pushSupport(device({ supported: false }).env), "unsupported");
  assert.equal(push.pushSupport(device({ permission: "denied" }).env), "denied");
  globalThis.window.ipc = { postMessage() {} };
  assert.equal(push.pushSupport(device().env), "desktop");
});

test("turning on asks for permission first, then subscribes and registers this device", async () => {
  const it = device();
  assert.deepEqual(await it.client.enable(), { on: true });
  assert.deepEqual(it.log, ["permission", "key", ["subscribe", true], "register"]);
  assert.equal(it.flag(), idOf(ENDPOINT));
  assert.equal(await it.client.currentDevice(), idOf(ENDPOINT));
});

test("a refused permission or a failed registration leaves this device off", async () => {
  for (const answer of ["denied", "default"]) {
    const it = device({ answer });
    assert.deepEqual(await it.client.enable(), { on: false, permission: answer });
    assert.deepEqual(it.log, ["permission"]);
    assert.equal(it.flag(), null);
  }
  const it = device();
  it.api.failing.add("register");
  await assert.rejects(it.client.enable(), /register failed/);
  assert.equal(it.subscription(), null);
  assert.equal(it.flag(), null);
});

test("turning off and signing out take the device off both the Host and the browser", async () => {
  const it = device();
  await it.client.enable();
  await it.client.signOut();
  assert.equal(it.subscription(), null);
  assert.equal(it.flag(), null);
  assert.deepEqual(it.devices, []);

  // The Host cannot be reached: the browser still stops receiving.
  const offline = device();
  await offline.client.enable();
  offline.api.failing.add(`remove ${idOf(ENDPOINT)}`);
  await offline.client.signOut();
  assert.equal(offline.subscription(), null);
  assert.equal(offline.flag(), null);

  // A browser that never answers does not keep the sign-out waiting.
  const stuck = device();
  stuck.env.navigator.serviceWorker.getRegistration = () => new Promise(() => {});
  await push.createPushClient({ env: stuck.env, api: stuck.api, signOutTimeout: 5 }).signOut();

  // Nothing to remove: nothing is asked of the Host.
  const unused = device();
  await unused.client.signOut();
  assert.deepEqual(unused.log, []);
});

test("at start the browser and the Host are brought back into agreement", async () => {
  const unused = device();
  await unused.client.reconcile();
  assert.deepEqual(unused.log, []);

  // Removed from another device.
  const removed = device({ permission: "granted" });
  await removed.client.enable();
  removed.devices.length = 0;
  await removed.client.reconcile();
  assert.equal(removed.subscription(), null);
  assert.equal(removed.flag(), null);

  // The browser dropped the subscription: subscribe again.
  const dropped = device({ permission: "granted" });
  await dropped.client.enable();
  await dropped.subscription().unsubscribe();
  await dropped.client.reconcile();
  assert.ok(dropped.subscription());
  assert.equal(dropped.flag(), idOf(ENDPOINT));

  // Permission taken back.
  const revoked = device({ permission: "granted" });
  await revoked.client.enable();
  revoked.env.Notification.permission = "default";
  await revoked.client.reconcile();
  assert.equal(revoked.flag(), null);
  assert.deepEqual(revoked.devices, []);

  // The Host cannot be asked: nothing changes.
  const offline = device({ permission: "granted" });
  await offline.client.enable();
  offline.api.failing.add("devices");
  await offline.client.reconcile();
  assert.ok(offline.subscription());
  assert.equal(offline.flag(), idOf(ENDPOINT));
});

test("a device that receives push gets no second notification from the page", () => {
  const made = [];
  class NotificationCtor {
    static permission = "granted";
    constructor(title) { made.push(title); }
  }
  globalThis.Notification = NotificationCtor;
  notifications.show("Reply ready", { kind: "completed" });
  globalThis.localStorage.setItem(push.PUSH_DEVICE_KEY, "abc");
  notifications.show("Reply ready", { kind: "completed" });
  assert.deepEqual(made, ["Reply ready"]);
  // Push cannot arrive without the permission, so the page keeps its own way.
  NotificationCtor.permission = "default";
  assert.equal(push.pushShowsHere(), false);
});

// ---- The settings ----

const text = (node) => node.textContent;
const button = (node, name) => node.all("button").find((b) => (b.getAttribute("aria-label") || b.textContent) === name);

async function settings(options) {
  const it = device(options);
  const node = pushSettingsSection({ client: it.client, api: it.api, env: it.env });
  await flush();
  await flush();
  return { it, node };
}

async function press(node, name) {
  const target = button(node, name);
  assert.ok(target, `button ${name}: ${text(node)}`);
  await target.fire("click");
  await flush();
  await flush();
}

test("the settings say why notifications cannot be turned on here", async () => {
  for (const [options, reason] of [
    [{ secure: false }, /HTTPS/],
    [{ agent: "iPhone", supported: false }, /Home Screen/],
    [{ permission: "denied" }, /blocked/],
    [{ supported: false }, /does not support/],
  ]) {
    const { node } = await settings({ ...options, others: ["other"] });
    assert.match(text(node), /Notifications on this device/);
    assert.match(text(node), reason);
    assert.equal(button(node, "Turn on").disabled, true);
    assert.equal(button(node, "Send test notification").disabled, true);
    // Other devices can still be removed.
    assert.ok(button(node, "Remove Firefox on Linux"));
  }
});

test("the settings turn notifications on and off, send a test and remove devices", async () => {
  const { it, node } = await settings({ others: ["other"] });
  assert.deepEqual(it.log, ["devices"], "nothing is asked for until a button is pressed");
  assert.equal(button(node, "Send test notification").disabled, true);
  await press(node, "Turn on");
  assert.match(text(node), /On for this device/);
  assert.match(text(node), /Chrome on Android · This device/);
  await press(node, "Send test notification");
  assert.ok(it.log.includes(`test ${idOf(ENDPOINT)}`));
  assert.match(text(node), /Test notification sent/);
  await press(node, "Remove Firefox on Linux");
  assert.doesNotMatch(text(node), /Firefox/);
  await press(node, "Turn off");
  assert.match(text(node), /Off for this device/);
  assert.match(text(node), /No devices/);
  assert.equal(it.subscription(), null);
});

test("a failure is shown and the settings stay usable", async () => {
  const { it, node } = await settings();
  it.api.failing.add("register");
  await press(node, "Turn on");
  assert.match(text(node), /register failed/);
  assert.equal(button(node, "Turn on").disabled, false);
});

test("the desktop app has no push settings", () => {
  globalThis.window.ipc = { postMessage() {} };
  assert.equal(pushSettingsSection({ client: device().client, api: {}, env: device().env }), null);
});

test("signing out removes this device before the session ends", () => {
  const main = readFileSync(new URL("../assets/console/js/main.js", import.meta.url), "utf8");
  assert.match(main, /await push\.signOut\(\);[\s\S]*await api\.logout\(\);/);
  assert.match(main, /^listenForNotificationClicks\(\);$/m);
  assert.match(main, /^void push\.reconcile\(\);$/m);
});
