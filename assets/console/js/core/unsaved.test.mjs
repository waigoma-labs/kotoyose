// What counts as work that closing the window would lose: owners' checks, edited fields, open editors and dialogs.
import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import { _resetForTest, hasUnsavedWork, keepsUnsaved, watchEdits } from "./unsaved.js";

// Just the DOM the guard reads: comma lists of `tag`, `[attr]` and `tag[attr]` / `[attr="value"]`.
const matches = (node, selector) => selector.split(",").some((part) => {
  const [, tag, name, value] = part.trim().match(/^([a-z]*)(?:\[([a-z-]+)(?:="([^"]*)")?\])?$/);
  if (tag && node.tagName !== tag.toUpperCase()) return false;
  if (!name) return true;
  return name in node.attributes && (value === undefined || node.attributes[name] === value);
});

class Node_ {
  constructor(tag, attributes = {}, ...children) {
    Object.assign(this, { tagName: tag.toUpperCase(), attributes: { ...attributes }, children: [], parent: null, value: "", defaultValue: "" });
    for (const child of children) this.append(child);
  }
  append(child) { child.parent = this; this.children.push(child); return child; }
  remove() { this.parent.children = this.parent.children.filter((node) => node !== this); this.parent = null; }
  get isConnected() { return this.tagName === "BODY" || Boolean(this.parent?.isConnected); }
  getAttribute(name) { return this.attributes[name] ?? null; }
  closest(selector) {
    for (let node = this; node; node = node.parent) if (matches(node, selector)) return node;
    return null;
  }
  querySelectorAll(selector) {
    return this.children.flatMap((child) => [...(matches(child, selector) ? [child] : []), ...child.querySelectorAll(selector)]);
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
}
const node = (...args) => new Node_(...args);

function page() {
  const body = node("body");
  const listeners = {};
  const doc = {
    addEventListener: (name, listener) => { (listeners[name] ??= []).push(listener); },
    querySelectorAll: (selector) => body.querySelectorAll(selector),
    querySelector: (selector) => body.querySelector(selector),
  };
  const fire = (name, target) => { for (const listener of listeners[name] ?? []) listener({ target }); };
  /** The owner focuses a text field and types `value` into it. */
  const type = (field, value) => {
    fire("focusin", field);
    field.value = value;
    fire("input", field);
  };
  watchEdits(doc);
  return { body, doc, fire, type };
}

beforeEach(() => _resetForTest());

test("a page nothing was done on keeps nothing, and one that cannot be read counts as keeping something", () => {
  const { body, doc } = page();
  // Values the page filled in itself are not the owner's work.
  const field = body.append(node("input", { type: "text" }));
  field.value = "https://example.com";
  assert.equal(hasUnsavedWork(doc), false);
  assert.equal(hasUnsavedWork({}), true);
});

test("an owner's check counts until it is removed, and a check that fails counts too", () => {
  const { doc } = page();
  let holding = false;
  const release = keepsUnsaved(() => holding);
  assert.equal(hasUnsavedWork(doc), false);
  holding = true;
  assert.equal(hasUnsavedWork(doc), true);
  release();
  assert.equal(hasUnsavedWork(doc), false);
  keepsUnsaved(() => { throw new Error("broken"); });
  assert.equal(hasUnsavedWork(doc), true);
});

test("typed text counts while it differs from what was there, until its form is gone", () => {
  const { body, doc, type } = page();
  const form = body.append(node("form"));
  const empty = form.append(node("input", { type: "text" }));
  type(empty, "a");
  assert.equal(hasUnsavedWork(doc), true);
  type(empty, "");
  assert.equal(hasUnsavedWork(doc), false, "typed and taken back");
  // A value set by the page after drawing it, then cleared by the owner, is a change too.
  const filled = form.append(node("textarea"));
  filled.value = "saved";
  type(filled, "");
  assert.equal(hasUnsavedWork(doc), true);
  form.remove();
  assert.equal(hasUnsavedWork(doc), false);
});

test("choices count once changed; search boxes, file inputs and parts with their own owner do not", () => {
  const { body, doc, fire, type } = page();
  type(body.append(node("input", { type: "search" })), "query");
  fire("change", body.append(node("input", { type: "file" })));
  const own = body.append(node("div", { "data-unsaved": "own" }));
  type(own.append(node("textarea")), "sent already");
  fire("change", own.append(node("input", { type: "checkbox" })));
  assert.equal(hasUnsavedWork(doc), false);
  for (const [tag, attributes] of [["select", {}], ["input", { type: "checkbox" }], ["input", { type: "radio" }]]) {
    const control = body.append(node(tag, attributes));
    fire("change", control);
    assert.equal(hasUnsavedWork(doc), true, `${tag} ${attributes.type ?? ""}`);
    control.remove();
  }
});

test("a form whose list was changed with a button counts", () => {
  const { body, doc, fire } = page();
  const form = body.append(node("form"));
  fire("click", form.append(node("button", { type: "submit" })));
  assert.equal(hasUnsavedWork(doc), false, "saving is not an edit");
  fire("click", body.append(node("button", { type: "button" })));
  assert.equal(hasUnsavedWork(doc), false, "a button outside a form");
  fire("click", form.append(node("button", { type: "button" })));
  assert.equal(hasUnsavedWork(doc), true);
});

test("open dialogs and editors count, hidden dialogs do not", () => {
  const { body, doc } = page();
  for (const [tag, attributes] of [["dialog", { open: "" }], ["div", { role: "dialog" }], ["div", { role: "alertdialog" }],
    ["aside", { "aria-modal": "true" }], ["li", { "data-editing": "" }]]) {
    const open = body.append(node(tag, attributes));
    assert.equal(hasUnsavedWork(doc), true, JSON.stringify(attributes));
    open.remove();
  }
  body.append(node("div", { hidden: "" })).append(node("div", { role: "dialog" }));
  body.append(node("dialog"));
  assert.equal(hasUnsavedWork(doc), false);
});

test("an open file dialog counts until a file is chosen or it is closed", () => {
  const { body, doc, fire } = page();
  const input = body.append(node("input", { type: "file" }));
  for (const end of ["change", "cancel"]) {
    fire("click", input);
    assert.equal(hasUnsavedWork(doc), true);
    fire(end, input);
    assert.equal(hasUnsavedWork(doc), false, end);
  }
});
