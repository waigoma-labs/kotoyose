import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { mountFilePanel } = await import("./file-panel.js");

const reply = (content, extra = {}) => ({ path: "/srv/p/a.rs", size: content.length, truncated: false, binary: false, content, ...extra });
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
  const [nos, body] = panel.node.all("pre");
  assert.equal(nos.textContent, "1\n2");
  assert.equal(body.textContent, "one\ntwo");
  assert.equal(panel.node.all("div").filter((node) => node.className === "chat-file-mark").length, 1);
});

test("a line past the end marks nothing", async () => {
  const panel = mountFilePanel({ load: async () => reply("one\n") });
  await panel.open({ place: "dev", path: "/a", line: 9 });
  assert.equal(panel.node.all("div").filter((node) => node.className === "chat-file-mark").length, 0);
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
  assert.equal(panel.node.all("pre")[1].textContent, "from b");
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
  assert.equal(panel.node.all("pre")[1].textContent, "from b");
  assert.ok(!panel.node.textContent.includes("late"));
});

test("the copy button copies the full path", async () => {
  let copied = null;
  const panel = mountFilePanel({ load: async () => reply("x"), copy: async (text) => { copied = text; return true; } });
  await panel.open({ place: "dev", path: "/srv/p/a.rs" });
  const button = panel.node.all("button").find((node) => node.getAttribute("aria-label") === "Copy path");
  await button.fire("click");
  assert.equal(copied, "/srv/p/a.rs");
  assert.equal(button.textContent, "Copied");
});

test("a hidden panel scrolls to the line once it is shown", async () => {
  let height = 0;
  const create = document.createElement.bind(document);
  document.createElement = (tag) => {
    const node = create(tag);
    Object.defineProperty(node, "clientHeight", { get: () => height, set: () => {}, configurable: true });
    return node;
  };
  const panel = mountFilePanel({ load: async () => reply(Array.from({ length: 50 }, (_, i) => `l${i}`).join("\n")) });
  await panel.open({ place: "dev", path: "/a", line: 30 });
  document.createElement = create;
  const scroll = panel.node.all("div").find((n) => n.className === "chat-file-scroll");
  assert.equal(scroll.scrollTop, 0, "not applied while hidden (no height)");
  height = 180;
  panel.shown();
  assert.equal(scroll.scrollTop, 29 * 18 - 90);
});

test("a panel that is already showing scrolls to the line once the text is in the page", async () => {
  // The scroll area has a height only after it is attached under the panel node (as in a real page).
  const create = document.createElement.bind(document);
  let panelNode = null;
  document.createElement = (tag) => {
    const node = create(tag);
    Object.defineProperty(node, "clientHeight", {
      get: () => {
        for (let up = node.parentNode; up; up = up.parentNode) if (up === panelNode) return 180;
        return 0;
      },
      set: () => {}, configurable: true,
    });
    return node;
  };
  const panel = mountFilePanel({ load: async () => reply(Array.from({ length: 50 }, (_, i) => `l${i}`).join("\n")) });
  panelNode = panel.node;
  await panel.open({ place: "dev", path: "/a", line: 30 });
  document.createElement = create;
  const scroll = panel.node.all("div").find((n) => n.className === "chat-file-scroll");
  assert.equal(scroll.scrollTop, 29 * 18 - 90, "no shown() call needed when the panel is visible");
});

test("a very long line is cut for display", async () => {
  const panel = mountFilePanel({ load: async () => reply(`${"x".repeat(10050)}\nshort`) });
  await panel.open({ place: "dev", path: "/a" });
  const body = panel.node.all("pre")[1].textContent.split("\n");
  assert.equal(body[0], `${"x".repeat(10000)}… (line truncated)`);
  assert.equal(body[1], "short");
});
