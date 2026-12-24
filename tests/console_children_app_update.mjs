import assert from "node:assert/strict";
import { test } from "node:test";
import { api, ApiError } from "../assets/console/js/core/api.js";
import { renderChildren } from "../assets/console/js/pages/children/index.js";
import {
  ALLOW_NOTE, appUpdate, applySummary, hasActiveUpdate, readyCount,
} from "../assets/console/js/pages/children/app-update-model.js";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

const update = (overrides = {}) => ({
  eligibility: "ready", allowed: true, target: "2.7.0", phase: null, percent: null, reason: null, ...overrides,
});
const child = (name, overrides = {}) => ({
  name, version: "2.6.0", connected: true, state: "online", update: update(overrides),
});

test("a row offers the update, shows how far it got, or says why it cannot", () => {
  const of = (overrides) => appUpdate(child("desk", overrides));
  assert.equal(of().action, "Update to v2.7.0");
  assert.equal(of({ eligibility: "up_to_date" }).chip.label, "Up to date");
  assert.equal(of({ eligibility: "up_to_date" }).action, null);
  assert.equal(of({ eligibility: "updating", phase: "waiting" }).chip.label, "Waiting for work to finish");
  const downloading = of({ eligibility: "updating", phase: "downloading", percent: 40 });
  assert.deepEqual([downloading.chip.label, downloading.percent, downloading.action], ["Downloading 40%", 40, null]);
  assert.equal(of({ eligibility: "offline", phase: "restarting" }).chip.label, "Restarting");
  assert.equal(of({ phase: "updated", eligibility: "up_to_date" }).chip.label, "Updated to v2.7.0");

  const failed = of({ phase: "failed", reason: "setup" });
  assert.match(failed.failure, /previous build is still installed/);
  assert.equal(failed.action, "Update to v2.7.0", "a failed update can be asked again");
  assert.ok(of({ phase: "failed", reason: "something-new" }).failure);

  assert.equal(of({ eligibility: "not_allowed", allowed: false }).note, ALLOW_NOTE);
  assert.equal(of({ eligibility: "up_to_date", allowed: false }).note, ALLOW_NOTE);
  assert.match(of({ eligibility: "app_too_old", allowed: null }).note, /Update it once on that machine/);
  assert.equal(of({ eligibility: "not_allowed", allowed: false }).action, null);
  assert.equal(appUpdate({ ...child("gone"), revoked: true }).action, null);
  assert.equal(appUpdate({ name: "never" }).chip, null);
});

test("Update all counts only the ready children, and the answer names why the others were left", () => {
  const children = [
    child("a"), child("b", { phase: "failed", reason: "setup" }), child("c", { eligibility: "offline" }),
    { ...child("d"), revoked: true },
  ];
  assert.equal(readyCount(children), 2);
  assert.equal(hasActiveUpdate(children), false);
  assert.equal(hasActiveUpdate([child("a", { phase: "deferred" })]), false);
  assert.equal(hasActiveUpdate([child("a", { phase: "waiting" })]), true);
  assert.equal(
    applySummary({ requested: [{ name: "a" }], skipped: [
      { name: "b", reason: "offline" }, { name: "c", reason: "not_allowed" }, { name: "d", reason: "offline" },
      { name: "e", reason: "up_to_date" }, { name: "f", reason: "no_package" }, { name: "g", reason: "app_too_old" },
    ] }),
    "Update requested for 1 child. Skipped: 2 offline, 1 not allowed, 1 up to date, 1 no package, 1 app too old.",
  );
});

async function mount(t, rows) {
  const { body } = installFakeDom();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const state = { rows };
  const calls = [];
  t.mock.method(api, "children", async () => {
    calls.push("list");
    return { children: JSON.parse(JSON.stringify(state.rows)) };
  });
  t.mock.method(api, "childUpdates", async () => ({ platforms: [] }));
  t.mock.method(api, "childEnrollmentDefaults", async () => ({}));
  t.mock.method(api, "updateChildApp", async (name) => { calls.push(`update ${name}`); });
  t.mock.method(api, "updateAllChildApps", async () => {
    calls.push("apply");
    return { requested: [{ name: "a" }], skipped: [{ name: "b", reason: "not_allowed" }] };
  });
  await renderChildren(body, {});
  await flush();
  const button = (label) => body.all("button").find((node) => node.textContent === label);
  const tick = async (ms) => { t.mock.timers.tick(ms); await flush(); };
  return { body, state, calls, button, tick };
}

test("a row's button asks for that child, and the list is read again while it moves", async (t) => {
  const { body, state, calls, button, tick } = await mount(t, [child("a")]);
  state.rows = [child("a", { eligibility: "updating", phase: "downloading", percent: 10 })];
  await button("Update to v2.7.0").click();
  await flush();
  assert.deepEqual(calls, ["list", "update a", "list"]);
  assert.match(body.textContent, /Downloading 10%/);
  assert.equal(body.all("progress").length, 1);
  state.rows = [child("a", { eligibility: "up_to_date", phase: "updated" })];
  await tick(1500);
  assert.match(body.textContent, /Updated to v2\.7\.0/);
  await tick(10000);
  assert.equal(calls.filter((call) => call === "list").length, 3, "polling stops once nothing moves");
});

test("Update all is disabled without a ready child", async (t) => {
  const { button } = await mount(t, [child("a", { eligibility: "not_allowed", allowed: false })]);
  assert.equal(button("Update all").disabled, true);
});

test("Update all asks once, with the number of children, then reports the result", async (t) => {
  const { body, calls, button } = await mount(t, [child("a"), child("b", { eligibility: "not_allowed", allowed: false })]);
  assert.match(body.textContent, /Let the Host update this app/);
  const cancelled = button("Update all").click();
  await flush();
  assert.match(document.body.textContent, /Update 1 child\?/);
  await button("Cancel").click();
  await cancelled;
  assert.equal(calls.includes("apply"), false);

  const confirmed = button("Update all").click();
  await flush();
  await button("Update").click();
  await confirmed;
  await flush();
  assert.equal(calls.filter((call) => call === "apply").length, 1);
  assert.match(body.textContent, /Update requested for 1 child\. Skipped: 1 not allowed\./);
});

test("a refused request is shown", async (t) => {
  const { body, button } = await mount(t, [child("a")]);
  api.updateChildApp.mock.mockImplementationOnce(async () => {
    throw new ApiError(409, "The child is offline.");
  });
  await button("Update to v2.7.0").click();
  await flush();
  assert.match(body.textContent, /The child is offline\./);
});
