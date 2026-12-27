import assert from "node:assert/strict";
import { test } from "node:test";
import { api, ApiError } from "../assets/console/js/core/api.js";
import { renderSettings } from "../assets/console/js/pages/settings/index.js";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

const release = "https://github.com/waigoma-labs/kotoyose/releases/tag/v2.4.1";
// The (i) of a row, hidden while it has nothing to say, is not one of the page's actions.
const buttons = (root) => root.all("button").filter((button) => !button.hidden);
const click = (root, label) => root.all("button").find((button) => button.textContent === label).click();

async function mount(t, state = {}) {
  const { body } = installFakeDom();
  const view = {
    supported: true, supervised: true, running: { version: "2.4.0" },
    latest: { version: "v2.4.1", url: release }, phase: "available", running_turns: 0,
    ...state,
  };
  const calls = [];
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(api, "hostUpdate", async () => {
    calls.push(["get"]);
    return { ...view };
  });
  for (const [name, phase] of [
    ["Check", "available"], ["Download", "downloading"], ["Apply", "waiting"], ["Cancel", "ready"],
  ]) {
    t.mock.method(api, `hostUpdate${name}`, async (...args) => {
      calls.push([name, ...args]);
      if (view.interrupting && (name === "Apply" || name === "Cancel")) {
        throw new ApiError(409, "The host update is busy.");
      }
      if (name === "Apply") view.interrupting = args[0];
      view.phase = phase;
    });
  }
  const cleanup = await renderSettings(body, { rest: ["updates"], refreshHost: () => calls.push(["refresh"]) });
  t.after(cleanup);
  await flush();
  return { body, calls, view, cleanup, tick: async (ms = 1000) => { t.mock.timers.tick(ms); await flush(); } };
}

test("shows_running_and_latest_versions", async (t) => {
  const { body } = await mount(t, { checked_at: new Date(Date.now() - 180000).toISOString(), check_error: "Check unavailable" });
  assert.match(body.textContent, /Version 2\.4\.1 is available2\.4\.0 · Checked 3 minutes ago · What's new/);
  assert.equal(body.all("a").find((a) => a.textContent === "What's new").getAttribute("href"), release);
  assert.equal(body.all("p").find((p) => p.textContent === "Check unavailable").getAttribute("role"), "status");
});

test("check_now_posts_check_and_rerenders", async (t) => {
  const { body, calls, view } = await mount(t, { phase: "idle", latest: null });
  view.latest = { version: "2.4.1", url: release };
  const check = api.hostUpdateCheck;
  const original = check.mock.calls.length;
  let finishCheck;
  check.mock.mockImplementationOnce(() => new Promise((resolve) => {
    finishCheck = () => { view.phase = "available"; resolve(); };
  }));
  const checking = click(body, "Check now");
  assert.match(body.textContent, /Checking…/);
  finishCheck();
  await checking;
  assert.equal(check.mock.calls.length, original + 1);
  assert.equal(calls.filter(([name]) => name === "refresh").length, 1);
  assert.match(body.textContent, /Update to 2\.4\.1/);
});

test("download_shows_progress_then_ready", async (t) => {
  const { body, calls, view, tick } = await mount(t, { progress: { bytes: 40, total: 100 } });
  await click(body, "Update to 2.4.1");
  assert.ok(calls.some(([name]) => name === "Download"));
  assert.match(body.textContent, /Downloading version 2\.4\.1/);
  assert.equal(body.all("progress")[0].getAttribute("value"), "40");
  assert.equal(body.all("progress")[0].getAttribute("max"), "100");
  view.phase = "ready";
  await tick();
  assert.equal(body.all("progress").length, 0);
  assert.match(body.textContent, /Version 2\.4\.1 is ready to install/);
  assert.match(body.textContent, /Restart now/);
});

test("ready_with_running_turns_offers_wait_or_interrupt", async (t) => {
  const { body, calls } = await mount(t, { phase: "ready", running_turns: 2 });
  assert.match(body.textContent, /2 chats or commands are running\. Stopped chats can continue; commands cannot\./);
  assert.match(body.textContent, /Stop chats and restart now/);
  await click(body, "Restart when chats finish");
  assert.deepEqual(calls.find(([name]) => name === "Apply"), ["Apply", false]);
});

test("waiting_offers_interrupt_and_cancel", async (t) => {
  const { body, calls } = await mount(t, { phase: "waiting", running_turns: 2 });
  assert.match(body.textContent, /Waiting for 2 chats or commands to finish…/);
  assert.ok(body.all("button").some((button) => button.textContent === "Stop chats and restart now"));
  await click(body, "Cancel");
  assert.ok(calls.some(([name]) => name === "Cancel"));
  assert.match(body.textContent, /Restart when chats finish|Restart$/);
});

test("a stale interrupt action receives 409 and shows the interrupting state", async (t) => {
  const { body, view } = await mount(t, { phase: "waiting", running_turns: 2 });
  view.interrupting = true;
  await click(body, "Stop chats and restart now");
  assert.match(body.textContent, /The host update is busy\./);
  assert.match(body.textContent, /Stopping chats…/);
  assert.equal(buttons(body).length, 0);
});

test("installing has no buttons and a failed swap appears without a health probe", async (t) => {
  const fetch = t.mock.method(globalThis, "fetch", async () => assert.fail("Unexpected health probe"));
  const { body, view, tick } = await mount(t, { phase: "waiting" });
  view.phase = "installing";
  await tick();
  assert.match(body.textContent, /Installing the update…/);
  assert.equal(buttons(body).length, 0);
  api.hostUpdate.mock.mockImplementationOnce(async () => { throw new ApiError(0, "Temporary network failure"); });
  await tick();
  assert.match(body.textContent, /Installing the update…/);
  view.phase = "failed";
  view.error = "Could not install the host update.";
  await tick();
  assert.match(body.textContent, /Could not install the host update\./);
  assert.equal(fetch.mock.calls.length, 0);
});

test("ready_idle_offers_restart_now", async (t) => {
  const { body, calls } = await mount(t, { phase: "ready" });
  assert.deepEqual(buttons(body).map((b) => b.textContent), ["Restart now"]);
  await click(body, "Restart now");
  assert.deepEqual(calls.find(([name]) => name === "Apply"), ["Apply", false]);
});

test("restarting_polls_health_then_reloads", async (t) => {
  let reloads = 0;
  let probes = 0;
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(url, "/health");
    assert.equal(options.credentials, "omit");
    if (++probes === 2) throw new Error("Offline");
    return { ok: true };
  });
  globalThis.location = { reload: () => { reloads += 1; } };
  const { body, tick } = await mount(t, { phase: "restarting" });
  assert.match(body.textContent, /Restarting… this page comes back by itself\./);
  assert.equal(reloads, 0);
  await tick();
  assert.equal(reloads, 0);
  await tick();
  assert.equal(reloads, 1);
});

test("restarting_reloads_when_health_reports_a_new_version", async (t) => {
  let reloads = 0;
  globalThis.location = { reload: () => { reloads += 1; } };
  const health = t.mock.method(globalThis, "fetch", async () => ({
    ok: true, json: async () => ({ version: "2.4.1" }),
  }));
  await mount(t, { phase: "restarting" });
  assert.equal(health.mock.calls.length, 1);
  assert.equal(reloads, 1);
});

test("waiting_reloads_if_the_host_has_already_restarted", async (t) => {
  let reloads = 0;
  globalThis.location = { reload: () => { reloads += 1; } };
  const { body, view, tick } = await mount(t, { phase: "waiting" });
  view.phase = "idle";
  await tick();
  assert.equal(reloads, 1);
  assert.match(body.textContent, /Waiting for/);
});

test("waiting_reloads_on_401_without_redirecting_to_sign_in_first", async (t) => {
  let reloads = 0;
  globalThis.location = { reload: () => { reloads += 1; } };
  const { tick } = await mount(t, { phase: "waiting" });
  api.hostUpdate.mock.mockImplementationOnce(async ({ redirectOnUnauthorized }) => {
    assert.equal(redirectOnUnauthorized, false);
    throw new ApiError(401, "Authentication required");
  });
  await tick();
  assert.equal(reloads, 1);
});

test("interrupt_and_restart_posts_while_a_poll_is_pending", async (t) => {
  const { body, calls, view, tick } = await mount(t, { phase: "waiting", running_turns: 2 });
  let finishPoll;
  let signal;
  api.hostUpdate.mock.mockImplementationOnce((options) => {
    signal = options.signal;
    return new Promise((resolve) => { finishPoll = resolve; });
  });
  await tick();
  await click(body, "Stop chats and restart now");
  assert.deepEqual(calls.find(([name]) => name === "Apply"), ["Apply", true]);
  assert.equal(signal.aborted, true);
  finishPoll({ ...view, running_turns: 9 });
  await flush();
  assert.match(body.textContent, /Stopping chats…/);
  assert.equal(buttons(body).length, 0);
});

test("restart_deadline_reloads_even_when_health_hangs", async (t) => {
  let reloads = 0;
  t.mock.method(globalThis, "fetch", () => new Promise(() => {}));
  const { tick } = await mount(t, { phase: "restarting" });
  globalThis.location = { reload: () => { reloads += 1; } };
  await tick(90000);
  assert.equal(reloads, 1);
});

test("leaving_the_page_stops_update_polling", async (t) => {
  const { calls, cleanup, tick } = await mount(t, { phase: "checking" });
  cleanup();
  await tick();
  assert.deepEqual(calls, [["get"]]);
});

test("busy_action_shows_the_conflict_and_refreshes_the_current_phase", async (t) => {
  const { body, view, tick } = await mount(t);
  api.hostUpdateDownload.mock.mockImplementation(async () => {
    view.phase = "downloading";
    throw new ApiError(409, "The host update is busy.");
  });
  await click(body, "Update to 2.4.1");
  assert.match(body.textContent, /The host update is busy\./);
  assert.equal(body.all("progress").length, 1);
  await tick();
  assert.doesNotMatch(body.textContent, /The host update is busy\./);
});

test("installed_unsupervised_asks_for_manual_restart", async (t) => {
  const { body, view, tick } = await mount(t, { phase: "installing", supervised: false });
  view.phase = "installed";
  await tick();
  assert.match(body.textContent, /Version 2\.4\.1 is installed[^]*Restart Kotoyose to finish\./);
  assert.equal(buttons(body).length, 0);
});

test("failed_shows_error_and_retry", async (t) => {
  const { body, calls } = await mount(t, { phase: "failed", error: "Verification failed." });
  assert.match(body.textContent, /Verification failed\./);
  assert.ok(!body.all("button").some((button) => button.textContent === "Check now"));
  await click(body, "Try again");
  assert.ok(calls.some(([name]) => name === "Check"));
  assert.match(body.textContent, /Update to 2\.4\.1/);
});

test("unsupported_platform_shows_release_link", async (t) => {
  const { body } = await mount(t, { supported: false, latest: null });
  assert.match(body.textContent, /This installation cannot update itself\./);
  assert.equal(body.all("a").find((a) => /GitHub/.test(a.textContent)).getAttribute("href"), "https://github.com/waigoma-labs/kotoyose/releases");
  // Nothing to update from here; restarting does not depend on the platform.
  assert.deepEqual(buttons(body).map((b) => b.textContent), ["Restart"]);
});

test("restart_without_an_update_waits_and_can_be_cancelled", async (t) => {
  let reloads = 0;
  globalThis.location = { reload: () => { reloads += 1; } };
  const { body, view, calls } = await mount(t, {
    phase: "up_to_date", running_turns: 1, running: { version: "2.4.0", instance: "a" },
  });
  t.mock.method(api, "hostRestart", async (interrupt) => {
    calls.push(["Restart", interrupt]);
    Object.assign(view, { phase: "waiting", restart_only: true, interrupting: interrupt });
  });
  t.mock.method(api, "hostUpdateCancel", async () => {
    Object.assign(view, { phase: "up_to_date", restart_only: false });
  });
  assert.match(body.textContent, /1 chat or command is running\./, "said before anything is pressed");
  await click(body, "Restart when chats finish");
  assert.deepEqual(calls.find(([name]) => name === "Restart"), ["Restart", false]);
  assert.match(body.textContent, /Waiting for 1 chat or command to finish…/);
  assert.doesNotMatch(body.textContent, /ready to install/);
  await click(body, "Cancel");
  // The same process answered, so the page stays.
  assert.equal(reloads, 0);
  assert.match(body.textContent, /Restart when chats finish|Restart$/);
});

test("restart_with_nothing_running_reloads_on_the_new_process", async (t) => {
  let reloads = 0;
  globalThis.location = { reload: () => { reloads += 1; } };
  t.mock.method(globalThis, "fetch", async () => ({
    ok: true, json: async () => ({ version: "2.4.0", instance: "b" }),
  }));
  const { body, view, calls } = await mount(t, {
    phase: "idle", latest: null, running: { version: "2.4.0", instance: "a" },
  });
  t.mock.method(api, "hostRestart", async (interrupt) => {
    calls.push(["Restart", interrupt]);
    Object.assign(view, { phase: "restarting", restart_only: true });
  });
  await click(body, "Restart");
  await flush();
  assert.deepEqual(calls.find(([name]) => name === "Restart"), ["Restart", false]);
  // The restart fell between two probes; the new process id is enough.
  assert.equal(reloads, 1);
});

test("restart_is_disabled_without_a_supervisor", async (t) => {
  const { body } = await mount(t, { phase: "up_to_date", supervised: false });
  const restart = body.all("button").filter((b) => /Restart|Interrupt/.test(b.textContent));
  assert.equal(restart.length, 1);
  assert.ok(restart.every((b) => b.disabled));
  assert.match(body.textContent, /nothing would start Kotoyose again/);
});
