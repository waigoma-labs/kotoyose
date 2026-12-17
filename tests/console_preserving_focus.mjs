import assert from "node:assert/strict";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const consoleDir = process.argv[2] || join(process.cwd(), "assets/console");
const { el, preservingFocus } = await import(pathToFileURL(join(consoleDir, "js/core/dom.js")));

const field = (name) => {
  const input = el("input", { type: "text", name, "aria-label": name, class: "input" });
  input.setSelectionRange = function(start, end) { this.selectionStart = start; this.selectionEnd = end; };
  return input;
};

test("preservingFocus keeps a focused text field and its caret across a rebuild", () => {
  const container = el("div");
  const first = field("a");
  const second = field("b");
  container.append(first, second);
  document.body.append(container);
  second.focus();
  second.selectionStart = 3;
  second.selectionEnd = 5;
  let rebuilt;
  preservingFocus(container, () => {
    rebuilt = [field("a"), field("b")];
    container.replaceChildren(...rebuilt);
  });
  assert.equal(document.activeElement, rebuilt[1], "the field with the same label has focus again");
  assert.deepEqual([rebuilt[1].selectionStart, rebuilt[1].selectionEnd], [3, 5]);
});
