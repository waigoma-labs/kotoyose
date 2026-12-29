// Web Push on this device: whether it can be turned on, turning it on and off, and keeping the browser's
// subscription and the Host's list of devices in agreement. The service worker (pwa/sw.js) shows what arrives.

import { api as hostApi } from "./api.js";
import { hasDesktopIpc } from "./desktop-bridge.js";
import { t } from "./i18n.js";
import { registerServiceWorker } from "./service-worker.js";

/** The id of this browser's registration while push is on (localStorage, so every tab sees it). */
export const PUSH_DEVICE_KEY = "kotoyose.push.device";
const SCOPE = "/admin/";
const ID_LENGTH = 32;
const SIGN_OUT_TIMEOUT_MS = 3000;
const QUIET = Object.freeze({ redirectOnUnauthorized: false });

function isIos(env) {
  const agent = env.navigator?.userAgent ?? "";
  // iPadOS asks for desktop sites and calls itself a Mac; a Mac has no touch screen.
  return /iPhone|iPad|iPod/.test(agent) || (/Macintosh/.test(agent) && env.navigator.maxTouchPoints > 1);
}

const isHomeScreenApp = (env) => env.navigator?.standalone === true
  || env.matchMedia?.("(display-mode: standalone)")?.matches === true;

/**
 * Why notifications cannot be turned on here: `desktop` (the desktop app has its own), `insecure` (no HTTPS),
 * `ios-install` (iOS offers push only to a Home Screen app), `unsupported`, `denied`; null when they can.
 */
export function pushSupport(env = globalThis) {
  if (hasDesktopIpc()) return "desktop";
  if (!env.isSecureContext) return "insecure";
  if (isIos(env) && !isHomeScreenApp(env)) return "ios-install";
  if (!env.navigator?.serviceWorker || !env.PushManager || !env.Notification) return "unsupported";
  return env.Notification.permission === "denied" ? "denied" : null;
}

function readDevice(env) {
  try {
    return env.localStorage?.getItem(PUSH_DEVICE_KEY) || null;
  } catch {
    return null;
  }
}

function writeDevice(env, id) {
  try {
    if (id) env.localStorage.setItem(PUSH_DEVICE_KEY, id);
    else env.localStorage.removeItem(PUSH_DEVICE_KEY);
  } catch {
    // Private mode or blocked storage: the page may then notify next to the push.
  }
}

/** Whether this browser receives push, so the page must not show a notification of its own as well. */
export function pushShowsHere(env = globalThis) {
  return !hasDesktopIpc() && env.Notification?.permission === "granted" && readDevice(env) !== null;
}

/** The Host's id of a subscription: the start of the endpoint's SHA-256 (the same rule as the Host and sw.js). */
async function deviceId(endpoint) {
  const digest = await globalThis.crypto.subtle.digest("SHA-256", new TextEncoder().encode(endpoint));
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("").slice(0, ID_LENGTH);
}

const keyBytes = (text) => Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));

function madeWith(subscription, key) {
  const used = subscription.options?.applicationServerKey;
  if (!used) return true;
  const bytes = new Uint8Array(used);
  const wanted = keyBytes(key);
  return bytes.length === wanted.length && wanted.every((byte, i) => bytes[i] === byte);
}

export function createPushClient({ env = globalThis, api = hostApi, signOutTimeout = SIGN_OUT_TIMEOUT_MS } = {}) {
  async function subscription() {
    const registration = await env.navigator?.serviceWorker?.getRegistration(SCOPE);
    return (await registration?.pushManager?.getSubscription()) ?? null;
  }

  async function subscribe() {
    if (!await registerServiceWorker(env)) throw new Error(t("The notification service could not be installed."));
    const registration = await env.navigator.serviceWorker.ready;
    const { public_key: key } = await api.webPushKey();
    let current = await registration.pushManager.getSubscription();
    // Made for another key (the Host's key was replaced): the push service would refuse the Host.
    if (current && !madeWith(current, key)) {
      await current.unsubscribe();
      current = null;
    }
    current ??= await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: keyBytes(key) });
    try {
      const row = await api.webPushSubscribe(current.toJSON());
      writeDevice(env, row.id);
    } catch (error) {
      await current.unsubscribe().catch(() => {});
      throw error;
    }
  }

  /** Takes this device off the Host and the browser. Either side failing does not keep the other. */
  async function disable() {
    const known = readDevice(env);
    writeDevice(env, null);
    // Caught at once: it is only awaited after the browser has answered.
    const remove = (id) => api.webPushRemove(id, QUIET).catch(() => {});
    const removals = known ? [remove(known)] : [];
    const current = await subscription().catch(() => null);
    if (current) {
      const id = await deviceId(current.endpoint);
      if (id !== known) removals.push(remove(id));
      removals.push(current.unsubscribe());
    }
    await Promise.allSettled(removals);
  }

  return {
    disable,

    /** The Host's id of this browser's subscription, or null. */
    async currentDevice() {
      const current = await subscription();
      return current ? deviceId(current.endpoint) : null;
    },

    /** Must be called straight from a press: browsers only ask for permission then. */
    async enable() {
      const permission = await env.Notification.requestPermission();
      if (permission !== "granted") return { on: false, permission };
      await subscribe();
      return { on: true };
    },

    /** Before signing out: a signed out device must get no more titles. Never rejects and never hangs. */
    async signOut() {
      let timer;
      const late = new Promise((resolve) => { timer = setTimeout(resolve, signOutTimeout); });
      await Promise.race([disable().catch(() => {}), late]);
      clearTimeout(timer);
    },

    /**
     * At start: a device removed from elsewhere is turned off here, and a subscription the browser dropped or
     * replaced is registered again. Changes nothing when the Host cannot be asked. Never rejects.
     */
    async reconcile() {
      try {
        const blocked = pushSupport(env);
        if (blocked && blocked !== "denied") return;
        if (!await registerServiceWorker(env)) return;
        const current = await subscription();
        const known = readDevice(env);
        if (!current && !known) return;
        if (env.Notification.permission !== "granted") {
          await disable();
          return;
        }
        const { subscriptions } = await api.webPushDevices(QUIET);
        const listed = (id) => subscriptions.some((device) => device.id === id);
        const id = current ? await deviceId(current.endpoint) : null;
        if (id && listed(id)) {
          writeDevice(env, id);
        } else if (known && known !== id && listed(known)) {
          await subscribe();
          if (readDevice(env) !== known) await api.webPushRemove(known, QUIET);
        } else {
          await disable();
        }
      } catch {
        // Tried again at the next start.
      }
    },
  };
}

/** This page's client. */
export const push = createPushClient();
