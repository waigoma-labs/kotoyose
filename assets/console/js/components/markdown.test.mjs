import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { renderMarkdown } = await import("./markdown.js");

const FILE = "See [Cargo.toml](file:///srv/p/Cargo.toml#L7) now.";

test("with the hook a file link is a local link that never carries the file URL", async () => {
  const calls = [];
  const root = renderMarkdown(FILE, { onFileLink: (ref, event) => calls.push([ref, event]) });
  const [link] = root.all("a");
  assert.equal(link.className, "md-link md-file-link");
  assert.equal(link.getAttribute("href"), "#");
  assert.equal(link.getAttribute("title"), "/srv/p/Cargo.toml");
  assert.equal(link.textContent, "Cargo.toml");
  let prevented = 0;
  await link.fire("click", { preventDefault: () => { prevented += 1; } });
  assert.equal(prevented, 1);
  assert.deepEqual(calls.map(([ref]) => ref), [{ path: "/srv/p/Cargo.toml", line: 7 }]);
  assert.ok(!JSON.stringify(root.all("a").map((node) => node.getAttribute("href"))).includes("file:"));
});

test("without the hook only the label shows, with the path as its title", () => {
  const root = renderMarkdown(FILE);
  assert.equal(root.all("a").length, 0);
  const span = root.all("span").find((node) => node.className === "md-file-text");
  assert.equal(span.textContent, "Cargo.toml");
  assert.equal(span.getAttribute("title"), "/srv/p/Cargo.toml");
  assert.ok(!root.textContent.includes("file:"));
  assert.ok(!root.textContent.includes("]("));
});

test("an unreadable file URL renders its label as plain text even with the hook", () => {
  const root = renderMarkdown("[x](file://other.test/a)", { onFileLink: () => assert.fail("must not run") });
  assert.equal(root.all("a").length, 0);
  assert.equal(root.textContent, "x");
});

test("inline code in the label keeps working", () => {
  const root = renderMarkdown("[`main.rs`](file:///srv/main.rs)", { onFileLink: () => {} });
  const [link] = root.all("a");
  assert.equal(link.all("code").length, 1);
  assert.equal(link.textContent, "main.rs");
});

test("the hook reaches links in lists and tables", () => {
  const root = renderMarkdown("- [a](file:///srv/a)\n\n| f |\n| --- |\n| [b](file:///srv/b) |", { onFileLink: () => {} });
  assert.equal(root.all("a").length, 2);
});

test("http links are unchanged", () => {
  const root = renderMarkdown("[site](https://example.com/a) and [bad](javascript:alert(1))", { onFileLink: () => {} });
  const [link] = root.all("a");
  assert.equal(root.all("a").length, 1);
  assert.equal(link.getAttribute("href"), "https://example.com/a");
  assert.equal(link.getAttribute("target"), "_blank");
});

test("link targets with balanced parentheses keep them", () => {
  const calls = [];
  const root = renderMarkdown("[a](file:///srv/a(1).rs) and [b](file:///C:/Program%20Files%20(x86)/b.txt) end", { onFileLink: (ref) => calls.push(ref.path) });
  assert.equal(root.all("a").length, 2);
  assert.deepEqual(root.all("a").map((n) => n.getAttribute("title")), ["/srv/a(1).rs", "C:/Program Files (x86)/b.txt"]);
  assert.ok(root.textContent.endsWith(" end"));
});

test("an http link still ends at its closing parenthesis", () => {
  const root = renderMarkdown("(see [x](https://example.com/a)) ok");
  assert.equal(root.all("a")[0].getAttribute("href"), "https://example.com/a");
  assert.ok(root.textContent.endsWith(") ok"));
});
