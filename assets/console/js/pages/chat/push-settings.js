// "Notifications on this device" in Chat settings: Web Push on or off here, a test, and the registered devices.

import { api as hostApi } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { push, pushSupport } from "../../core/push.js";
import { settingRow, settingSection } from "./settings-form.js";

const REASONS = {
  insecure: "Notifications need HTTPS. Open Kotoyose through an https:// address.",
  "ios-install": "On iPhone and iPad, first add Kotoyose to the Home Screen (Share, then Add to Home Screen) "
    + "and open it from that icon.",
  unsupported: "This browser does not support push notifications.",
  denied: "Notifications are blocked for this site. Allow them in the browser or system settings, then reload.",
};

const day = (value) => {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "" : date.toLocaleDateString();
};

/**
 * The section, or null inside the desktop app (it has notifications of its own). Permission is only asked for when
 * "Turn on" is pressed.
 */
export function pushSettingsSection({ client = push, api = hostApi, env = globalThis } = {}) {
  if (pushSupport(env) === "desktop") return null;
  let on = false;
  let current = null;
  let devices = [];
  let busy = true;

  const status = el("p", { class: "hint chat-push-status", role: "status" }, "Checking…");
  const toggle = el("button", { type: "button", class: "btn", onclick: () => run(switchOnOrOff) }, "Turn on");
  const test = el("button", {
    type: "button", class: "btn btn-ghost",
    onclick: () => run(async () => {
      await api.webPushTest(current);
      return "Test notification sent.";
    }),
  }, "Send test notification");
  const list = el("ul", { class: "chat-push-devices" });

  // `enable` asks for permission before it waits for anything, so it still counts as this press.
  async function switchOnOrOff() {
    if (on) {
      await client.disable();
      return null;
    }
    const result = await client.enable();
    return result.on ? null : "Permission to notify was not given.";
  }

  function draw(note) {
    const reason = pushSupport(env);
    toggle.textContent = on ? "Turn off" : "Turn on";
    toggle.disabled = busy || (!on && Boolean(reason));
    test.disabled = busy || !on;
    status.textContent = note ?? REASONS[reason] ?? (on ? "On for this device." : "Off for this device.");
    list.replaceChildren(...(devices.length ? devices.map(row) : [el("li", { class: "hint" }, "No devices.")]));
  }

  function row(device) {
    const here = device.id === current ? " · This device" : "";
    return el("li", {},
      el("span", {}, `${device.device}${here}`, el("span", { class: "hint" }, `Added ${day(device.created_at)}`)),
      el("button", {
        type: "button", class: "btn btn-ghost", disabled: busy, "aria-label": `Remove ${device.device}`,
        onclick: () => run(async () => {
          if (device.id === current) await client.disable();
          else await api.webPushRemove(device.id);
          return null;
        }),
      }, "Remove"));
  }

  async function refresh() {
    devices = (await api.webPushDevices({ redirectOnUnauthorized: false })).subscriptions;
    current = pushSupport(env) ? null : await client.currentDevice();
    on = devices.some((device) => device.id === current);
  }

  /** One action at a time; its message, or what went wrong, stays in the status line. */
  async function run(action) {
    busy = true;
    toggle.disabled = test.disabled = true;
    let note = null;
    try {
      note = await action();
    } catch (error) {
      note = error?.message || "Something went wrong.";
    }
    try {
      await refresh();
    } catch (error) {
      note ??= error?.message || "Could not load the devices.";
    }
    busy = false;
    draw(note);
  }

  void run(async () => null);

  return settingSection("Notifications on this device", [
    settingRow({
      label: "Push notifications",
      help: "Approvals, questions and finished replies, even when Kotoyose is closed. A notification shows the "
        + "conversation's title, never its messages.",
      control: el("div", { class: "chat-push-actions" }, toggle, test),
    }),
    status,
    settingRow({ label: "Devices", control: list }),
  ]);
}
