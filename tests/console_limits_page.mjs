// Settings > Limits: MiB / bytes conversion, client-side bounds, saving, and the server's 422 shown inline.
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
const { renderLimits } = await load("pages/limits/index.js");
const { mibText, mibToBytes, parseLimits } = await load("pages/limits/model.js");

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

async function mount(overrides = {}) {
  Object.assign(api, original, { skillLimits: async () => limits, autoWakeSettings: async () => autoWake }, overrides);
  const main = el("main");
  document.body.replaceChildren(main);
  await renderLimits(main, { refresh: async () => {} });
  await flush();
  return main;
}
const input = (main, label) => {
  const found = main.all("input").find((node) => node.attributes["aria-label"] === label);
  assert.ok(found, `Missing input: ${label}`);
  return found;
};
const button = (main, label) => {
  const found = main.all("button").find((node) => node.textContent === label);
  assert.ok(found, `Missing button: ${label}`);
  return found;
};
const submit = (main) => main.all("form")[0].fire("submit", { preventDefault() {} });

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

test("the page shows both limits in MiB with the default and the range", async () => {
  const main = await mount();
  assert.match(main.textContent, /Skill file size/);
  assert.match(main.textContent, /Skill total size/);
  assert.equal(input(main, "Skill file size (MiB)").value, "2");
  assert.equal(input(main, "Skill total size (MiB)").value, "16");
  assert.match(main.textContent, /Default 2 MiB · allowed 0\.0625 MiB to 64 MiB/);
  assert.match(main.textContent, /Default 16 MiB · up to 256 MiB/);
});

test("Save sends bytes, decimals allowed, and reports success", async () => {
  const sent = [];
  const main = await mount({
    saveSkillLimits: async (body) => { sent.push(body); return { ...limits, ...body }; },
  });
  const file = input(main, "Skill file size (MiB)");
  file.value = "0.5";
  await file.fire("input", { bubbles: true });
  await submit(main);
  await flush();
  assert.deepEqual(sent, [{ file_bytes: MIB / 2, skill_bytes: 16 * MIB }]);
  assert.match(main.textContent, /Saved\./);
});

test("a value outside the range is refused before the request", async () => {
  let calls = 0;
  const main = await mount({ saveSkillLimits: async () => { calls += 1; return limits; } });
  input(main, "Skill file size (MiB)").value = "100";
  await submit(main);
  assert.equal(calls, 0);
  assert.match(main.textContent, /file size must be between/);
});

test("the server's 422 message is shown inline and the form stays editable", async () => {
  const main = await mount({
    saveSkillLimits: async () => { throw new Error("settings.skill_limits.skill_bytes must be at least file_bytes"); },
  });
  await submit(main);
  await flush();
  assert.match(main.textContent, /skill_bytes must be at least file_bytes/);
  assert.equal(button(main, "Save limits").disabled, false);
});

test("Use defaults restores the default values without saving", async () => {
  const main = await mount({ skillLimits: async () => ({ ...limits, file_bytes: 8 * MIB, skill_bytes: 64 * MIB }) });
  assert.equal(input(main, "Skill file size (MiB)").value, "8");
  await button(main, "Use defaults").fire("click");
  assert.equal(input(main, "Skill file size (MiB)").value, "2");
  assert.equal(input(main, "Skill total size (MiB)").value, "16");
});

test("a load failure is shown with a Retry button", async () => {
  const main = await mount({ skillLimits: async () => { throw new Error("boom"); } });
  assert.match(main.textContent, /Could not load the limits: boom/);
  button(main, "Retry");
});

// The Auto-wake limit card is the last form on the page.
const submitAutoWake = (main) => main.all("form").at(-1).fire("submit", { preventDefault() {} });

test("the auto-wake card shows the saved count, the Limits default and the range", async () => {
  const main = await mount({
    autoWakeSettings: async () => ({ value: 45, configured: true, default: 30, bounds: { min: 0, max: 200 } }),
  });
  await flush();
  assert.equal(input(main, "Auto-wake limit").value, "45");
  assert.match(main.textContent, /Default 30 · allowed 0 to 200/);
});

test("Save sends the count, 0 included, and reports success", async () => {
  const sent = [];
  const main = await mount({
    saveAutoWakeSettings: async (body) => { sent.push(body); return { value: body.value, configured: true, default: 30, bounds: autoWake.bounds }; },
  });
  await flush();
  input(main, "Auto-wake limit").value = "0";
  await submitAutoWake(main);
  await flush();
  assert.deepEqual(sent, [{ value: 0 }]);
  assert.match(main.textContent, /Saved\. The new limit applies from the next wake\./);
});

test("Use default sends null and shows the default", async () => {
  const sent = [];
  const main = await mount({
    autoWakeSettings: async () => ({ value: 45, configured: true, default: 30, bounds: autoWake.bounds }),
    saveAutoWakeSettings: async (body) => { sent.push(body); return { value: 30, configured: false, default: 30, bounds: autoWake.bounds }; },
  });
  await flush();
  await button(main, "Use default").fire("click");
  await flush();
  assert.deepEqual(sent, [{ value: null }]);
  assert.equal(input(main, "Auto-wake limit").value, "30");
});

test("an auto-wake count outside 0 to 200 is refused before the request", async () => {
  let calls = 0;
  const main = await mount({ saveAutoWakeSettings: async () => { calls += 1; return autoWake; } });
  await flush();
  input(main, "Auto-wake limit").value = "201";
  await submitAutoWake(main);
  assert.equal(calls, 0);
  assert.match(main.textContent, /Enter a whole number from 0 to 200\./);
});

test("the server's error is shown inline and the auto-wake form stays editable", async () => {
  const main = await mount({
    saveAutoWakeSettings: async () => { throw new Error("value must be an integer from 0 to 200"); },
  });
  await flush();
  await submitAutoWake(main);
  await flush();
  assert.match(main.textContent, /value must be an integer from 0 to 200/);
  assert.equal(button(main, "Save limit").disabled, false);
});

test("an auto-wake load failure is shown with a Retry button", async () => {
  const main = await mount({ autoWakeSettings: async () => { throw new Error("boom"); } });
  await flush();
  assert.match(main.textContent, /Could not load the auto-wake limit: boom/);
  button(main, "Retry");
});

test("while a save is in flight, Save and Use default send nothing more", async () => {
  const sent = [];
  const finishers = [];
  const main = await mount({
    saveAutoWakeSettings: (body) => {
      sent.push(body);
      return new Promise((resolve) => { finishers.push(() => resolve({ value: body.value ?? 30, configured: body.value !== null, default: 30, bounds: autoWake.bounds })); });
    },
  });
  await flush();
  input(main, "Auto-wake limit").value = "10";
  await submitAutoWake(main);
  await submitAutoWake(main);
  await button(main, "Use default").fire("click");
  assert.deepEqual(sent, [{ value: 10 }], "one request only while the first is pending");
  finishers[0]();
  await flush();
  assert.equal(button(main, "Save limit").disabled, false);
});

test("while Use default is in flight, Save sends nothing more", async () => {
  const sent = [];
  const finishers = [];
  const main = await mount({
    autoWakeSettings: async () => ({ value: 45, configured: true, default: 30, bounds: autoWake.bounds }),
    saveAutoWakeSettings: (body) => {
      sent.push(body);
      return new Promise((resolve) => { finishers.push(() => resolve({ value: 30, configured: false, default: 30, bounds: autoWake.bounds })); });
    },
  });
  await flush();
  await button(main, "Use default").fire("click");
  await submitAutoWake(main);
  await button(main, "Use default").fire("click");
  assert.deepEqual(sent, [{ value: null }], "one request only while the first is pending");
  finishers[0]();
  await flush();
  assert.equal(input(main, "Auto-wake limit").value, "30");
});
