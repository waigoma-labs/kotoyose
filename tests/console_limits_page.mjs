// Settings > Limits (conversion, bounds, saving, the server's message) and Settings > Advanced: what this computer offers.
import assert from "node:assert/strict";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.requestAnimationFrame = (callback) => callback();
globalThis.location = { hash: "" };

const root = process.argv[2] || join(process.cwd(), "assets/console");
const load = (module) => import(pathToFileURL(join(root, "js", module)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const { renderAdvanced } = await load("pages/settings/advanced.js");
const { renderLimits } = await load("pages/settings/limits.js");
const { mibText, mibToBytes, parseLimits } = await load("pages/settings/limits-model.js");

const MIB = 1024 * 1024;
const bounds = {
  file_bytes: { min: 65536, max: 64 * MIB },
  skill_bytes: { min: 2 * MIB, max: 256 * MIB },
};
const limits = {
  file_bytes: 2 * MIB, skill_bytes: 16 * MIB,
  defaults: { file_bytes: 2 * MIB, skill_bytes: 16 * MIB }, bounds,
};
const autoWake = { value: 30, configured: false, default: 30, bounds: { min: 0, max: 200 } };
const original = { ...api };
const flush = () => new Promise((resolve) => setImmediate(resolve));

const turnLimit = { seconds: 3600, default: 3600, bounds: { min: 1, max: 86400 } };
const TIMES = "How often an agent can continue on its own";
const SIZE = "Largest skill you can import";
const MINUTES = "Longest time for one reply";

async function mount(overrides = {}) {
  Object.assign(api, original, {
    skillLimits: async () => limits, autoWakeSettings: async () => autoWake, turnTimeout: async () => turnLimit,
    storageSettings: async () => ({ managed: true, current: { kind: "sqlite", path: "/k.db" } }),
    machine: async () => ({ platform: "linux", arch: "x86_64", isolation: { bwrap: true, landlock: true, enabled: true },
      drivers: { "claude.agent-sdk": { installed: true, cli_version: "2.1.0", cli_binary: "/usr/bin/claude" } } }),
  }, overrides);
  const main = el("main");
  document.body.replaceChildren(main);
  renderLimits(main);
  renderAdvanced(main);
  await flush();
  return main;
}
const rowOf = (main, title) => main.all("section").find((node) => node.getAttribute("aria-label") === title && node.className.includes("setting-row"));
const input = (row, label) => {
  const found = row.all("input").find((node) => node.attributes["aria-label"] === label);
  assert.ok(found, `Missing input: ${label}`);
  return found;
};
const button = (row, label) => row.all("button").find((node) => node.textContent === label);
const opener = (row) => row.all("button").find((node) => /^(Open|Close): /.test(node.getAttribute("aria-label") ?? ""));
const side = (row) => row.all("div").find((node) => node.className === "setting-row-side").textContent;
const submit = async (row) => { await row.all("form")[0].fire("submit", { preventDefault() {} }); await flush(); };

test("MiB text converts to whole bytes and back", () => {
  assert.equal(mibText(2 * MIB), "2");
  assert.equal(mibText(MIB / 2), "0.5");
  assert.equal(mibToBytes("2"), 2 * MIB);
  assert.equal(mibToBytes(" 0.5 "), MIB / 2);
  for (const bad of ["", "abc", "-1", "0", "1e3", "1,5"]) assert.equal(mibToBytes(bad), null, bad);
});

test("parseLimits checks the bounds the server reports", () => {
  assert.deepEqual(parseLimits("4", "32", bounds), { file_bytes: 4 * MIB, skill_bytes: 32 * MIB });
  assert.match(parseLimits("0.01", "16", bounds).error, /file size must be between 0\.0625 MiB and 64 MiB/);
  assert.match(parseLimits("4", "3", bounds).error, /total size must be between the file size \(4 MiB\)/);
  assert.match(parseLimits("2", "300", bounds).error, /256 MiB/);
  assert.match(parseLimits("x", "16", bounds).error, /number of MiB/);
});

test("each limit shows its value, and opens its form in place", async () => {
  const main = await mount();
  assert.deepEqual([MINUTES, TIMES, SIZE].map((title) => side(rowOf(main, title))),
    ["60 minutes", "30 times", "2 MiB per file · 16 MiB total"]);
  const row = rowOf(main, SIZE);
  const panel = row.all("div").find((node) => node.className === "setting-panel");
  assert.equal(panel.hidden, true);
  await opener(row).click();
  assert.equal(panel.hidden, false);
  assert.equal(input(row, "One file (MiB)").value, "2");
  assert.match(row.textContent, /0\.0625 MiB to 64 MiB\. Default 2 MiB\./);
  input(row, "One file (MiB)").value = "9";
  await opener(row).click();
  await opener(row).click();
  assert.equal(input(row, "One file (MiB)").value, "9", "closing keeps what was typed");
});

test("Save sends the value, closes the form and shows it", async () => {
  const sent = [];
  const main = await mount({
    saveSkillLimits: async (body) => { sent.push(body); return { ...limits, ...body }; },
    saveAutoWakeSettings: async (body) => { sent.push(body); return { ...autoWake, value: body.value ?? 30 }; },
    saveTurnTimeout: async (body) => { sent.push(body); return { ...turnLimit, ...body }; },
  });
  const size = rowOf(main, SIZE);
  input(size, "One file (MiB)").value = "0.5";
  await submit(size);
  const times = rowOf(main, TIMES);
  input(times, "Times in a row").value = "0";
  await submit(times);
  const minutes = rowOf(main, MINUTES);
  input(minutes, "Minutes").value = "90";
  await submit(minutes);
  assert.deepEqual(sent, [{ file_bytes: MIB / 2, skill_bytes: 16 * MIB }, { value: 0 }, { seconds: 5400 }]);
  assert.equal(side(size), "0.5 MiB per file · 16 MiB total");
  assert.equal(side(times), "Never");
  assert.match(minutes.textContent, /Saved\.$/);
  assert.equal(document.activeElement, opener(minutes));
});

test("Use default sends the default at once", async () => {
  const sent = [];
  const main = await mount({
    autoWakeSettings: async () => ({ ...autoWake, value: 45 }), skillLimits: async () => ({ ...limits, file_bytes: 8 * MIB }),
    saveAutoWakeSettings: async (body) => { sent.push(body); return autoWake; },
    saveSkillLimits: async (body) => { sent.push(body); return limits; },
  });
  for (const title of [TIMES, SIZE]) await button(rowOf(main, title), "Use default").click();
  await flush();
  assert.deepEqual(sent, [{ value: null }, limits.defaults]);
  assert.equal(side(rowOf(main, TIMES)), "30 times");
});

test("a value outside the range is refused before the request, and a refused one stays editable", async () => {
  let calls = 0;
  const main = await mount({ saveAutoWakeSettings: async () => { calls += 1; throw new Error("value must be an integer from 0 to 200"); } });
  const row = rowOf(main, TIMES);
  input(row, "Times in a row").value = "201";
  await submit(row);
  assert.equal(calls, 0);
  assert.match(row.textContent, /Enter a whole number from 0 to 200\./);
  input(row, "Times in a row").value = "200";
  await submit(row);
  assert.match(row.textContent, /value must be an integer from 0 to 200/);
  assert.equal(button(row, "Save").disabled, false);
});

test("while a save is in flight, Save and Use default send nothing more", async () => {
  const sent = [];
  let finish;
  const main = await mount({ saveAutoWakeSettings: (body) => { sent.push(body); return new Promise((resolve) => { finish = () => resolve(autoWake); }); } });
  const row = rowOf(main, TIMES);
  void row.all("form")[0].fire("submit", { preventDefault() {} });
  void row.all("form")[0].fire("submit", { preventDefault() {} });
  void button(row, "Use default").click();
  assert.deepEqual(sent, [{ value: 30 }]);
  finish();
  await flush();
  assert.match(row.textContent, /Saved\./);
});

test("a limit that cannot be loaded leaves the others, with a Retry in its row", async () => {
  const main = await mount({ skillLimits: async () => { throw new Error("boom"); } });
  assert.match(rowOf(main, SIZE).textContent, /Could not load the setting: boom/);
  assert.ok(button(rowOf(main, SIZE), "Retry"));
  assert.ok(opener(rowOf(main, TIMES)));
});

test("this computer shows its tools and sandbox, and reloads the settings file", async () => {
  let reloads = 0;
  const main = await mount({ reloadConfig: async () => { reloads += 1; } });
  const tools = rowOf(main, "Installed AI tools");
  assert.match(tools.textContent, /^Installed AI toolsClaude Code/);
  assert.match(tools.textContent, /Claude Code2\.1\.0\/usr\/bin\/claude/);
  assert.match(tools.textContent, /CodexNot installed/);
  assert.match(side(rowOf(main, "Sandbox")), /^Ready/);
  const reload = rowOf(main, "Reload the settings file");
  await button(reload, "Reload").click();
  assert.equal(reloads, 1);
  assert.match(reload.textContent, /Reloaded\.$/);
});
