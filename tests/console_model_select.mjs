// The model select of the Console's forms: what its field says, the list it opens, the keys, and what a form reads.
import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "./support/fake-dom.mjs";

const { document, body } = installFakeDom();
document.documentElement.clientWidth = 1280;
document.documentElement.clientHeight = 800;

const load = (module) => import(new URL(`../assets/console/js/${module}`, import.meta.url));
const { el } = await load("core/dom.js");
const { api } = await load("core/api.js");
const { modelEffortInput } = await load("components/model-label.js");
const { modelSelect, popupPlacement } = await load("pages/chat/model-select.js");
const { openProjectDialog } = await load("pages/chat/project-dialog.js");

const model = (ref, label, extra = {}) => ({
  model_ref: ref, label, provider: ref.split("/")[0], latest_in_family: true, efforts: [], places: {}, ...extra,
});
const catalog = {
  models: [
    model("claude/opus", "Opus 5.5", { efforts: ["low", "high"] }),
    model("claude/opus-old", "Opus 4.8", { latest_in_family: false }),
    model("codex/sol", "GPT Sol", { efforts: ["medium"] }),
    model("codex/luna", "GPT Luna"),
  ],
  unsupported_models: [model("codex/dropped", "GPT Dropped", { supported: false })],
  combos: [{ name: "fallback" }],
};

const mounted = [];
function mount(t, value, withCatalog = catalog) {
  const picker = modelSelect({ catalog: withCatalog, value, label: "Default model" });
  const form = el("form", {}, picker.node);
  body.append(form);
  mounted.push(form);
  t.after(() => form.remove());
  return { picker, form };
}

const byClass = (root, name) => [...["div", "span", "button", "p"].flatMap((tag) => root.all(tag))]
  .filter((node) => String(node.className).split(" ").includes(name));
const popup = (picker) => byClass(picker.node, "model-select-popup")[0];
const rows = (picker) => popup(picker).all("button").filter((node) => node.getAttribute("role") === "radio");
const names = (picker) => rows(picker).map((node) => node.children[0].textContent);
const rowNamed = (picker, name) => rows(picker).find((node) => node.children[0].textContent === name);
const checked = (picker) => rows(picker).filter((node) => node.getAttribute("aria-checked") === "true")
  .map((node) => node.children[0].textContent);
const folds = (picker) => popup(picker).all("button").filter((node) => node.getAttribute("data-group") != null);
const openGroups = (picker) => folds(picker).filter((node) => node.getAttribute("aria-expanded") === "true")
  .map((node) => node.getAttribute("data-group"));
const field = (picker) => picker.trigger.children.filter((node) => node.tag === "span").map((node) => node.textContent);
const search = async (picker, text) => {
  const input = popup(picker).all("input")[0];
  input.value = text;
  await input.fire("input", { bubbles: true, stopPropagation() { this.stopped = true; } });
};
const keyEvent = (name, target) => ({
  key: name, target, bubbles: true, prevented: false,
  preventDefault() { this.prevented = true; }, stopPropagation() { this.stopped = true; },
});

test("the closed field names the model and its provider, and says Default for none", (t) => {
  const cases = [
    [null, ["Default"]],
    ["claude/opus", ["Opus 5.5", "Claude Code"]],
    ["fallback", ["fallback", "Combo"]],
    ["codex/dropped", ["GPT Dropped", "Codex", "· Not offered"]],
    ["codex/gone", ["codex/gone", "· Not available"]],
  ];
  for (const [value, expected] of cases) {
    const { picker } = mount(t, value);
    assert.deepEqual(field(picker), expected, String(value));
    assert.equal(picker.input.value, value ?? "", "the stored value is kept as it is");
    assert.equal(picker.trigger.getAttribute("aria-haspopup"), "dialog");
    assert.equal(picker.trigger.getAttribute("aria-expanded"), "false");
    assert.match(picker.trigger.getAttribute("aria-label"), /^Default model: /);
  }
  const { picker } = mount(t, "codex/gone", { aliases: [] });
  assert.deepEqual(field(picker), ["codex/gone"], "a catalog still loading calls nothing missing");
});

test("the list opens on the chosen model's provider, with Default first and Combos apart", async (t) => {
  const { picker } = mount(t, "claude/opus-old");
  await picker.trigger.click();
  assert.equal(picker.trigger.getAttribute("aria-expanded"), "true");
  assert.equal(popup(picker).getAttribute("role"), "dialog");
  assert.equal(picker.trigger.getAttribute("aria-controls"), popup(picker).getAttribute("id"));
  assert.deepEqual(folds(picker).map((node) => node.getAttribute("data-group")), ["claude", "codex", "Combos"]);
  assert.deepEqual(openGroups(picker), ["claude", "Combos"]);
  // The chosen model is an older one, so Older is open.
  assert.deepEqual(names(picker), ["Default", "Opus 5.5", "Opus 4.8", "fallback"]);
  assert.deepEqual(checked(picker), ["Opus 4.8"]);

  await search(picker, "gpt");
  assert.deepEqual(names(picker), ["GPT Sol", "GPT Luna"], "a search opens every group with a match");
  await search(picker, "zzz");
  assert.deepEqual(names(picker), []);
  assert.match(popup(picker).textContent, /No matches/);
});

test("each opening starts from the chosen model again", async (t) => {
  const { picker } = mount(t, "claude/opus");
  await picker.trigger.click();
  await folds(picker).find((node) => node.getAttribute("data-group") === "codex").click();
  assert.deepEqual(openGroups(picker), ["claude", "codex", "Combos"]);
  await picker.trigger.click();
  assert.equal(popup(picker), undefined);
  await picker.trigger.click();
  assert.deepEqual(openGroups(picker), ["claude", "Combos"]);
});

test("a stored model the list does not offer stays listed and checked", async (t) => {
  const gone = mount(t, "codex/gone").picker;
  await gone.trigger.click();
  assert.deepEqual(checked(gone), ["codex/gone"]);
  assert.equal(rowNamed(gone, "codex/gone").getAttribute("disabled"), "");
  assert.match(rowNamed(gone, "codex/gone").textContent, /Not available/);

  const dropped = mount(t, "codex/dropped").picker;
  await dropped.trigger.click();
  assert.deepEqual(checked(dropped), ["GPT Dropped"]);
  assert.equal(rowNamed(dropped, "GPT Dropped").getAttribute("disabled"), null, "it still runs");
});

test("a pick sets the value, fires change once, closes and returns to the field", async (t) => {
  const { picker, form } = mount(t, null);
  const effort = modelEffortInput(catalog, picker.input, null);
  const heard = [];
  for (const type of ["input", "change"]) form.addEventListener(type, (event) => heard.push([type, picker.input.value, event.bubbles]));
  await picker.trigger.click();
  await search(picker, "opus");
  assert.deepEqual(heard, [], "typing in the search is not an edit of the form");
  await rowNamed(picker, "Opus 5.5").click();
  assert.deepEqual(heard, [["input", "claude/opus", true], ["change", "claude/opus", true]]);
  assert.equal(popup(picker), undefined);
  assert.equal(document.activeElement, picker.trigger);
  assert.deepEqual(field(picker), ["Opus 5.5", "Claude Code"]);
  assert.deepEqual(effort.all("option").map((node) => node.textContent), ["default", "low", "high"]);

  await picker.trigger.click();
  await rowNamed(picker, "Opus 5.5").click();
  assert.equal(heard.length, 2, "the same model again changes nothing");

  await picker.trigger.click();
  await rowNamed(picker, "fallback").click();
  assert.equal(picker.input.value, "fallback");
  await picker.trigger.click();
  await rowNamed(picker, "Default").click();
  assert.equal(picker.input.value, "");
});

test("the keyboard opens with ↓, moves with the arrows and Escape closes only the popup", async (t) => {
  const { picker, form } = mount(t, "claude/opus");
  const escaped = [];
  form.addEventListener("keydown", (event) => escaped.push(event.key));
  const down = keyEvent("ArrowDown", picker.trigger);
  await picker.trigger.fire("keydown", down);
  assert.equal(down.prevented, true);
  const box = popup(picker).all("input")[0];
  assert.equal(document.activeElement, box, "a keyboard user starts in the search box");

  await popup(picker).fire("keydown", keyEvent("ArrowDown", box));
  assert.equal(document.activeElement.textContent, "Default");
  await popup(picker).fire("keydown", keyEvent("ArrowDown", document.activeElement));
  assert.equal(document.activeElement.getAttribute("data-group"), "claude");

  const escape = keyEvent("Escape", document.activeElement);
  await document.activeElement.fire("keydown", escape);
  assert.equal(escape.prevented, true, "the dialog around the field stays open");
  assert.equal(popup(picker), undefined);
  assert.equal(document.activeElement, picker.trigger);
  assert.equal(picker.trigger.getAttribute("aria-expanded"), "false");
  assert.ok(!escaped.includes("Escape"));
});

test("a press outside closes the popup; focus handed to the dialog around it does not", async (t) => {
  const { picker, form } = mount(t, null);
  const other = el("input");
  form.append(other);
  await picker.trigger.click();
  await picker.node.fire("focusout", { relatedTarget: form });
  assert.ok(popup(picker), "a press on the label or the scrim is answered by its click");
  await picker.node.fire("focusout", { relatedTarget: other });
  assert.equal(popup(picker), undefined);

  await picker.trigger.click();
  await document.fire("pointerdown", { target: popup(picker) });
  assert.ok(popup(picker));
  await document.fire("pointerdown", { target: other });
  assert.equal(popup(picker), undefined);

  await picker.trigger.click();
  await byClass(picker.node, "model-select-scrim")[0].click();
  assert.equal(popup(picker), undefined);
  assert.equal(document.activeElement, picker.trigger);
});

test("on touch, opening does not focus the search box", async (t) => {
  globalThis.matchMedia = () => ({ matches: true });
  t.after(() => { delete globalThis.matchMedia; });
  const { picker } = mount(t, null);
  await picker.trigger.click();
  assert.equal(document.activeElement, popup(picker));
});

test("the popup goes below a field with room, else above, else over it", () => {
  const anchor = (top, extra = {}) => ({ left: 400, width: 200, top, bottom: top + 32, ...extra });
  const viewport = { width: 1280, height: 800 };
  assert.deepEqual(popupPlacement(anchor(100), viewport), { left: 400, width: 248, top: 136, bottom: null, maxHeight: 380 });
  assert.deepEqual(popupPlacement(anchor(600), viewport), { left: 400, width: 248, top: null, bottom: 204, maxHeight: 380 });
  assert.equal(popupPlacement(anchor(100, { left: 1200, width: 300 }), viewport).left, 1280 - 8 - 300);
  assert.deepEqual(popupPlacement(anchor(200), { width: 900, height: 420 }),
    { left: 400, width: 248, top: null, bottom: 8, maxHeight: 380 }, "188px above and 176px below are too little");
});

test("the project form saves a model ref, a combo name or nothing, and keeps a missing model", async (t) => {
  const putProject = api.putProject;
  const saved = [];
  api.putProject = async (name, value) => {
    saved.push(value);
    return { project: { name, ...value }, created: false };
  };
  t.after(() => { api.putProject = putProject; });
  const save = async (stored, pick) => {
    const root = el("main");
    body.append(root);
    const close = openProjectDialog(root, {
      catalog: { ...catalog, places: [{ name: "host", roots: ["/"] }] }, trigger: null, onSave() {},
      project: { name: "work", place: "host", folder: "/work", model: stored },
    });
    t.after(() => { close(); root.remove(); });
    const trigger = root.all("button").find((node) => String(node.className).includes("model-select-trigger"));
    const label = root.all("label").find((node) => node.textContent === "Default model");
    assert.equal(label.getAttribute("for"), trigger.getAttribute("id"), "the label names the field");
    if (pick) {
      await trigger.click();
      const input = root.all("input").find((node) => node.getAttribute("type") === "search");
      input.value = pick;
      await input.fire("input", {});
      await root.all("button").find((node) => node.getAttribute("role") === "radio" && node.textContent === pick).click();
    }
    await root.all("form")[0].fire("submit", { preventDefault() {} });
    assert.equal(trigger.disabled, true, "a saved form no longer changes");
    return saved.at(-1).model;
  };
  assert.equal(await save(null, "Opus 5.5"), "claude/opus");
  assert.equal(await save("claude/opus", "fallback"), "fallback");
  assert.equal(await save("claude/opus", "Default"), null);
  assert.equal(await save("codex/gone", null), "codex/gone");
});
