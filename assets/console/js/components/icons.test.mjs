import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../tests/support/fake-dom.mjs";
import { ICON_NAMES, icon } from "./icons.js";

const REQUIRED = ["compose", "folder-plus", "search", "gear", "panel-right", "panel-left", "console", "more", "plus",
  "chevron-down", "arrow-up", "folder", "person", "wrench", "shield", "filter", "chat", "monitor", "list", "diff", "agents", "file", "terminal", "stop"];

test("every icon is an aria-hidden svg drawn with the shared stroke style", () => {
  installFakeDom();
  for (const name of REQUIRED) assert.ok(ICON_NAMES.includes(name), name);
  for (const name of ICON_NAMES) {
    const svg = icon(name);
    assert.equal(svg.tagName.toLowerCase(), "svg", name);
    assert.equal(svg.getAttribute("aria-hidden"), "true", name);
    assert.equal(svg.getAttribute("focusable"), "false", name);
    assert.equal(svg.getAttribute("viewBox"), "0 0 24 24", name);
    assert.equal(svg.getAttribute("stroke"), "currentColor", name);
    assert.equal(svg.getAttribute("stroke-width"), "1.75", name);
    assert.equal(svg.getAttribute("width"), "18", name);
  }
  assert.equal(icon("plus", { size: 14 }).getAttribute("width"), "14");
});

test("the stop icon is a filled square", () => {
  installFakeDom();
  const [square] = icon("stop").children;
  assert.equal(square.tagName.toLowerCase(), "rect");
  assert.equal(square.getAttribute("fill"), "currentColor");
  assert.equal(square.getAttribute("width"), square.getAttribute("height"));
});

test("an unknown icon name is a programming error", () => {
  installFakeDom();
  assert.throws(() => icon("nope"), /Unknown icon/);
});
