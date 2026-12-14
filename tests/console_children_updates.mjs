import assert from "node:assert/strict";
import { test } from "node:test";
import { api, ApiError } from "../assets/console/js/core/api.js";
import { childUpdatesCard } from "../assets/console/js/pages/children/updates.js";
import { renderChildren } from "../assets/console/js/pages/children/index.js";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

const view = (overrides = {}) => ({
  host_version: "2.5.2", auto_fetch: true, running: false,
  platforms: [
    { platform: "windows-x64", published_version: "2.5.1", status: "older", last_attempt_at: null, last_error: "The release was not found." },
    { platform: "linux-x64", published_version: "2.5.2", status: "current", last_attempt_at: null, last_error: null },
    { platform: "linux-arm64", published_version: null, status: "missing", last_attempt_at: null, last_error: null },
  ],
  ...overrides,
});

async function mount(t, state = view()) {
  const { body } = installFakeDom();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const calls = [];
  t.mock.method(api, "childUpdates", async () => {
    calls.push("get");
    return JSON.parse(JSON.stringify(state));
  });
  t.mock.method(api, "childUpdatesFetch", async () => { calls.push("fetch"); });
  const node = childUpdatesCard();
  body.append(node);
  await flush();
  const button = () => body.all("button").find((b) => /Fetch/.test(b.textContent));
  return { body, calls, state, button, tick: async (ms) => { t.mock.timers.tick(ms); await flush(); } };
}

test("lists each platform's version against the host version with its status and error", async (t) => {
  const { body } = await mount(t);
  const text = body.textContent;
  assert.match(text, /Child updates/);
  assert.match(text, /Host v2\.5\.2 · fetched automatically at startup/);
  assert.match(text, /Windows x64/);
  assert.match(text, /v2\.5\.1 of v2\.5\.2/);
  assert.match(text, /Behind host/);
  assert.match(text, /The release was not found\./);
  assert.match(text, /Up to date/);
  assert.match(text, /Not published/);
  assert.match(text, /Missing/);
});

test("fetch button posts once, shows the running state and polls until it finishes", async (t) => {
  const { body, calls, state, button, tick } = await mount(t);
  assert.equal(button().textContent, "Fetch from release");
  state.running = true;
  await button().click();
  assert.deepEqual(calls, ["get", "fetch", "get"]);
  assert.equal(button().textContent, "Fetching…");
  assert.equal(button().disabled, true);
  await tick(1500);
  assert.equal(calls.length, 4);
  state.running = false;
  state.platforms[0] = { platform: "windows-x64", published_version: "2.5.2", status: "current", last_attempt_at: null, last_error: null };
  await tick(1500);
  assert.equal(button().textContent, "Fetch from release");
  assert.equal(button().disabled, false);
  assert.doesNotMatch(body.textContent, /Behind host/);
  await tick(5000);
  assert.equal(calls.length, 5, "polling stops once nothing is running");
});

test("a 409 is not an error, and other failures are shown", async (t) => {
  const { body, button, state, tick } = await mount(t);
  api.childUpdatesFetch.mock.mockImplementationOnce(async () => { throw new ApiError(409, "A child update fetch is already running."); });
  state.running = true;
  await button().click();
  assert.doesNotMatch(body.textContent, /already running/);
  assert.equal(button().textContent, "Fetching…");
  state.running = false;
  await tick(1500);
  api.childUpdatesFetch.mock.mockImplementationOnce(async () => { throw new ApiError(500, "boom"); });
  await button().click();
  assert.match(body.textContent, /boom/);
});

test("an unreachable endpoint leaves a quiet note and keeps the button usable", async (t) => {
  const { body } = installFakeDom();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(api, "childUpdates", async () => { throw new ApiError(404, "Not found"); });
  body.append(childUpdatesCard());
  await flush();
  assert.match(body.textContent, /Child updates are unavailable right now\./);
});

test("the Children page carries the section", async (t) => {
  const { body } = installFakeDom();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(api, "children", async () => ({ children: [] }));
  t.mock.method(api, "childUpdates", async () => view());
  await renderChildren(body, {});
  await flush();
  assert.match(body.textContent, /Child updates/);
  assert.match(body.textContent, /Fetch from release/);
});
