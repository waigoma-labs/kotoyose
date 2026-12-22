import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { mountFilePanel } = await import("./file-panel.js");

const reply = (content, extra = {}) => ({ path: "/srv/p/a.rs", size: content.length, truncated: false, binary: false, content, ...extra });
const codeLines = (panel) => panel.node.all("span").filter((n) => n.className === "chat-file-code").map((n) => n.textContent);
const numbers = (panel) => panel.node.all("span").filter((n) => n.className === "chat-file-no").map((n) => n.textContent);
const marked = (panel) => panel.node.all("div").filter((n) => n.className === "chat-file-row is-marked");
/** Rows are 18 px tall and stacked from 0, as in a real page; the scroll area is `height` tall. */
function measuredRows(height) {
  const create = document.createElement.bind(document);
  document.createElement = (tag) => {
    const node = create(tag);
    Object.defineProperty(node, "clientHeight", { get: () => height(node), set: () => {}, configurable: true });
    Object.defineProperty(node, "offsetTop", { get: () => (Number(node.getAttribute("data-line")) - 1) * 18, configurable: true });
    Object.defineProperty(node, "offsetHeight", { get: () => 18, configurable: true });
    return node;
  };
  return () => { document.createElement = create; };
}
const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((ok, no) => { resolve = ok; reject = no; });
  return { promise, resolve, reject };
};

test("nothing opened shows the hint and no badge", () => {
  const panel = mountFilePanel({ load: async () => assert.fail("no fetch on mount") });
  assert.match(panel.node.textContent, /Open a file link in a reply to see it here\./);
  assert.equal(panel.summary(), null);
});

test("opening loads once from the given place and shows name, path, size and numbered text", async () => {
  const calls = [];
  const panel = mountFilePanel({ load: async (place, path) => { calls.push([place, path]); return reply("one\ntwo\n"); } });
  await panel.open({ place: "dev", path: "/srv/p/a.rs", line: 2 });
  assert.deepEqual(calls, [["dev", "/srv/p/a.rs"]]);
  const text = panel.node.textContent;
  assert.ok(text.includes("a.rs") && text.includes("/srv/p/a.rs") && text.includes("8 B"));
  assert.deepEqual(numbers(panel), ["1", "2"]);
  assert.deepEqual(codeLines(panel), ["one", "two"]);
  assert.deepEqual(marked(panel).map((row) => row.getAttribute("data-line")), ["2"]);
});

test("a line past the end marks nothing", async () => {
  const panel = mountFilePanel({ load: async () => reply("one\n") });
  await panel.open({ place: "dev", path: "/a", line: 9 });
  assert.equal(marked(panel).length, 0);
});

test("the server's message is shown on an error", async () => {
  const panel = mountFilePanel({ load: async () => { throw new Error("Outside the place's folders"); } });
  await panel.open({ place: "dev", path: "/etc/x" });
  assert.match(panel.node.textContent, /Outside the place's folders/);
  assert.equal(panel.node.all("p").some((n) => n.className.includes("chat-file-error")), true);
});

test("no place means an error without a request", async () => {
  const panel = mountFilePanel({ load: async () => assert.fail("must not load") });
  await panel.open({ place: null, path: "/a" });
  assert.match(panel.node.textContent, /no place selected/);
});

test("binary and truncated files get their notes", async () => {
  const panel = mountFilePanel({ load: async () => reply("", { binary: true }) });
  await panel.open({ place: "dev", path: "/a.bin" });
  assert.match(panel.node.textContent, /Binary file — not shown/);
  const cut = mountFilePanel({ load: async () => reply("x", { truncated: true, size: 3 * 1024 * 1024 }) });
  await cut.open({ place: "dev", path: "/big" });
  assert.match(cut.node.textContent, /Showing the first 1 B of 3 MiB/);
});

test("while loading it says so, and a late answer for the earlier file never replaces the later one", async () => {
  const first = deferred();
  const second = deferred();
  const pending = [first, second];
  const panel = mountFilePanel({ load: () => pending.shift().promise });
  const openA = panel.open({ place: "dev", path: "/a" });
  assert.match(panel.node.textContent, /Loading…/);
  const openB = panel.open({ place: "dev", path: "/b" });
  second.resolve(reply("from b", { path: "/b" }));
  await openB;
  first.resolve(reply("from a", { path: "/a" }));
  await openA;
  assert.deepEqual(codeLines(panel), ["from b"]);
  assert.ok(panel.node.all("div").some((n) => n.className === "chat-file-path mono" && n.textContent === "/b"));
});

test("a late failure of the earlier file does not replace the later file either", async () => {
  const first = deferred();
  const second = deferred();
  const pending = [first, second];
  const panel = mountFilePanel({ load: () => pending.shift().promise });
  const openA = panel.open({ place: "dev", path: "/a" });
  const openB = panel.open({ place: "dev", path: "/b" });
  second.resolve(reply("from b"));
  await openB;
  first.reject(new Error("late"));
  await openA;
  assert.deepEqual(codeLines(panel), ["from b"]);
  assert.ok(!panel.node.textContent.includes("late"));
});

test("the copy button copies the full path", async () => {
  let copied = null;
  const panel = mountFilePanel({ load: async () => reply("x"), copy: async (text) => { copied = text; return true; } });
  await panel.open({ place: "dev", path: "/srv/p/a.rs" });
  const button = panel.node.all("button").find((node) => node.getAttribute("aria-label") === "Copy path");
  await button.fire("click");
  assert.equal(copied, "/srv/p/a.rs");
  assert.equal(button.getAttribute("data-copy"), "done");
  assert.equal(button.title, "Copied");
  assert.ok(button.all("svg").length === 1, "an icon, not a word");
});

test("a hidden panel scrolls to the line once it is shown", async () => {
  let height = 0;
  const restore = measuredRows(() => height);
  const panel = mountFilePanel({ load: async () => reply(Array.from({ length: 50 }, (_, i) => `l${i}`).join("\n")) });
  await panel.open({ place: "dev", path: "/a", line: 30 });
  restore();
  const scroll = panel.node.all("div").find((n) => n.className === "chat-file-scroll");
  assert.equal(scroll.scrollTop, 0, "not applied while hidden (no height)");
  height = 180;
  panel.shown();
  assert.equal(scroll.scrollTop, 29 * 18 - (180 - 18) / 2);
});

test("a panel that is already showing scrolls to the line once the text is in the page", async () => {
  // The scroll area has a height only after it is attached under the panel node (as in a real page).
  let panelNode = null;
  const restore = measuredRows((node) => {
    for (let up = node.parentNode; up; up = up.parentNode) if (up === panelNode) return 180;
    return 0;
  });
  const panel = mountFilePanel({ load: async () => reply(Array.from({ length: 50 }, (_, i) => `l${i}`).join("\n")) });
  panelNode = panel.node;
  await panel.open({ place: "dev", path: "/a", line: 30 });
  restore();
  const scroll = panel.node.all("div").find((n) => n.className === "chat-file-scroll");
  assert.equal(scroll.scrollTop, 29 * 18 - (180 - 18) / 2, "no shown() call needed when the panel is visible");
});

test("a very long line is cut for display", async () => {
  const panel = mountFilePanel({ load: async () => reply(`${"x".repeat(10050)}\nshort`) });
  await panel.open({ place: "dev", path: "/a" });
  const body = codeLines(panel);
  assert.equal(body[0], `${"x".repeat(10000)}… (line truncated)`);
  assert.equal(body[1], "short");
});

test("code is coloured by its file type and an unknown type stays plain", async () => {
  const panel = mountFilePanel({ load: async () => reply("// note\nlet x = \"hi\";\n", { path: "/srv/p/a.rs" }) });
  await panel.open({ place: "dev", path: "/srv/p/a.rs" });
  const classes = panel.node.all("span").map((n) => n.className);
  assert.ok(["tok-comment", "tok-keyword", "tok-string"].every((name) => classes.includes(name)));
  assert.deepEqual(codeLines(panel), ["// note", "let x = \"hi\";"]);
  const plain = mountFilePanel({ load: async () => reply("let x = 1", { path: "/a.unknown" }) });
  await plain.open({ place: "dev", path: "/a.unknown" });
  assert.ok(!plain.node.all("span").some((n) => n.className.startsWith("tok-")));
});

test("a Markdown file opens rendered and can switch to its numbered text and back", async () => {
  const panel = mountFilePanel({ load: async () => reply("# Title\n\nbody\n", { path: "/srv/p/README.md" }) });
  await panel.open({ place: "dev", path: "/srv/p/README.md" });
  const button = (label) => panel.node.all("button").find((n) => n.getAttribute("aria-label") === label);
  assert.equal(button("Preview").getAttribute("aria-pressed"), "true");
  assert.ok(panel.node.all("div").some((n) => n.className === "md-body"));
  assert.equal(codeLines(panel).length, 0);
  await button("Code").fire("click");
  assert.deepEqual(codeLines(panel), ["# Title", "", "body"]);
  assert.equal(button("Code").getAttribute("aria-pressed"), "true");
  await button("Preview").fire("click");
  assert.ok(panel.node.all("div").some((n) => n.className === "md-body"));
});

test("a link to a line of a Markdown file opens its text with the line marked; other files have no toggle", async () => {
  const panel = mountFilePanel({ load: async () => reply("a\nb\n", { path: "/r.md" }) });
  await panel.open({ place: "dev", path: "/r.md", line: 2 });
  assert.deepEqual(marked(panel).map((row) => row.getAttribute("data-line")), ["2"]);
  assert.ok(panel.node.all("button").some((n) => n.getAttribute("aria-label") === "Preview"));
  const code = mountFilePanel({ load: async () => reply("x") });
  await code.open({ place: "dev", path: "/srv/p/a.rs" });
  assert.ok(!code.node.all("button").some((n) => n.getAttribute("aria-label") === "Preview"));
});

const downloadButton = (panel) => panel.node.all("button").find((node) => node.getAttribute("aria-label") === "Download");
const downloadNote = (panel) => panel.node.all("p").find((node) => node.getAttribute("role") === "alert");

test("a file that was read offers Download, a binary one and a Child's too; a failed read does not", async () => {
  const panel = mountFilePanel({ load: async () => reply("", { binary: true }) });
  await panel.open({ place: "dev", path: "/srv/p/a.zip" });
  assert.ok(downloadButton(panel));
  await panel.open({ place: "win", path: "C:\\a.zip" });
  assert.ok(downloadButton(panel));
  const failed = mountFilePanel({ load: async () => { throw new Error("no"); } });
  await failed.open({ place: "dev", path: "/a" });
  assert.equal(downloadButton(failed), undefined);
});

test("an old Child's refusal is shown under the header and nothing is saved", async () => {
  const saved = [];
  const panel = mountFilePanel({
    load: async () => reply("x", { path: "C:\\work\\メモ.txt" }),
    checkDownload: async () => { throw new Error("Child 'win' must be updated to download files"); },
    save: (...args) => saved.push(args),
  });
  await panel.open({ place: "win", path: "C:\\work\\メモ.txt" });
  await downloadButton(panel).fire("click");
  assert.equal(saved.length, 0);
  assert.equal(downloadNote(panel).textContent, "Child 'win' must be updated to download files");
});

test("Download asks first and then saves the file the panel shows", async () => {
  const calls = [];
  const gate = deferred();
  const panel = mountFilePanel({
    load: async () => reply("x", { path: "/srv/p/real.rs" }),
    checkDownload: (place, path) => { calls.push(["check", place, path]); return gate.promise; },
    save: (place, path) => calls.push(["save", place, path]),
  });
  await panel.open({ place: "dev", path: "/srv/p/link.rs" });
  const button = downloadButton(panel);
  const clicked = button.fire("click");
  assert.equal(button.disabled, true);
  await button.fire("click");
  assert.equal(calls.length, 1, "one request at a time");
  gate.resolve();
  await clicked;
  assert.deepEqual(calls, [["check", "dev", "/srv/p/real.rs"], ["save", "dev", "/srv/p/real.rs"]]);
  assert.equal(button.disabled, false);
  assert.equal(downloadNote(panel).hidden, true);
});

test("a refused download shows the server's reason, saves nothing and keeps the file on screen", async () => {
  let refuse = true;
  const saved = [];
  const panel = mountFilePanel({
    load: async () => reply("kept"),
    checkDownload: async () => { if (refuse) throw new Error("This file is in a protected location and cannot be downloaded"); },
    save: (...args) => saved.push(args),
  });
  await panel.open({ place: "dev", path: "/srv/p/a.rs" });
  await downloadButton(panel).fire("click");
  assert.equal(saved.length, 0);
  assert.equal(downloadNote(panel).hidden, false);
  assert.match(downloadNote(panel).textContent, /protected location/);
  assert.deepEqual(codeLines(panel), ["kept"]);
  refuse = false;
  await downloadButton(panel).fire("click");
  assert.equal(downloadNote(panel).hidden, true);
  assert.equal(saved.length, 1);
});

test("a reason that arrives after another file was opened is not shown on it", async () => {
  const gate = deferred();
  const panel = mountFilePanel({ load: async (_place, path) => reply("x", { path }), checkDownload: () => gate.promise });
  await panel.open({ place: "dev", path: "/a" });
  const clicked = downloadButton(panel).fire("click");
  await panel.open({ place: "dev", path: "/b" });
  gate.reject(new Error("late reason"));
  await clicked;
  assert.equal(downloadButton(panel).disabled, false);
  assert.ok(!panel.node.textContent.includes("late reason"));
});
