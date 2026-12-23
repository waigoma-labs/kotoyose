import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

installFakeDom();
const { createReplyFiles } = await import("./reply-files.js");
const { renderMarkdown } = await import("../../components/markdown.js");
const { buildSegmentView } = await import("./segment-view.js");

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const byClass = (node, name) => node.all("span").filter((n) => n.className === name);
const buttons = (node, name) => node.all("button").filter((n) => n.className.includes(name));

function setup(options = {}) {
  const calls = [];
  const files = createReplyFiles({
    place: () => "dev", onFileLink: (ref) => calls.push(["open", ref.path]),
    download: async (place, path) => { calls.push(["download", place, path]); }, ...options,
  });
  const draw = (text) => {
    files.begin();
    return renderMarkdown(text, { onFileLink: () => {}, fileImage: files.image, fileCard: files.card });
  };
  return { calls, draw };
}

test("a file image shows in place and keeps its node while the reply grows", () => {
  const { draw } = setup();
  const first = draw("Look: ![the menu](file:///srv/p/a%20b.png)").all("img")[0];
  assert.equal(first.getAttribute("src"), "/admin/places/dev/file/image?path=%2Fsrv%2Fp%2Fa%20b.png");
  assert.equal(first.getAttribute("alt"), "the menu");
  assert.ok(draw("Look: ![the menu](file:///srv/p/a%20b.png) and more").all("img")[0] === first, "not loaded again");
  const twice = draw("![x](file:///a.png)\n![x](file:///a.png)").all("img");
  assert.equal(twice.length, 2, "the same image twice needs two nodes");
  assert.ok(twice[0] !== twice[1]);
});

test("an image that cannot be shown becomes a file card with the server's reason", async () => {
  const { draw } = setup({ imageProblem: async () => { throw new Error("file does not exist"); } });
  const root = draw("![shot](file:///srv/p/gone.png)");
  await root.all("img")[0].fire("error");
  await flush();
  assert.equal(root.all("img").length, 0);
  assert.match(root.textContent, /shot.*file does not exist/);
  assert.equal(buttons(root, "chat-reply-download").length, 1);
});

test("a web image is never loaded by itself", () => {
  const { draw } = setup();
  const root = draw("![pixel](https://example.com/p.png) ![bad](javascript:alert(1))");
  assert.equal(root.all("img").length, 0);
  assert.equal(root.all("a")[0].getAttribute("href"), "https://example.com/p.png");
  assert.equal(root.all("a")[0].textContent, "pixel");
  assert.equal(root.all("a").length, 1);
});

test("a file link alone on its line is a card that opens and downloads the file", async () => {
  const { draw, calls } = setup();
  const root = draw("Done.\n[app.zip](file:///srv/p/app.zip)\n\nSee [notes](file:///srv/p/notes.md) too.");
  assert.equal(byClass(root, "chat-reply-file").length, 1, "a link inside a sentence stays a link");
  await buttons(root, "chat-reply-file-open")[0].fire("click");
  await buttons(root, "chat-reply-download")[0].fire("click");
  await flush();
  assert.deepEqual(calls, [["open", "/srv/p/app.zip"], ["download", "dev", "/srv/p/app.zip"]]);
});

test("links to places in the code stay links", () => {
  const { draw } = setup();
  const root = draw("[main](file:///srv/p/main.rs#L12)\n\n- [a](file:///srv/p/a.rs)\n- [out](file:///srv/p/out.zip)");
  assert.deepEqual(byClass(root, "chat-reply-file-name").map((n) => n.textContent), ["out"]);
  assert.equal(root.all("a").length, 2);
});

test("a refused download shows the reason and can be tried again", async () => {
  const { draw } = setup({ download: async () => { throw new Error("Child 'win' is offline"); } });
  const root = draw("[a.zip](file:///srv/a.zip)");
  const button = buttons(root, "chat-reply-download")[0];
  await button.fire("click");
  await flush();
  assert.match(root.textContent, /Child 'win' is offline/);
  assert.equal(button.disabled, false);
});

test("the reply view shows files only when it knows the place", () => {
  const items = [{ type: "text", text: "![x](file:///srv/a.png)" }];
  const withPlace = buildSegmentView({ onFileLink: () => {}, filePlace: () => "dev" });
  withPlace.setHistorical(items);
  assert.equal(withPlace.node.all("img").length, 1);
  const without = buildSegmentView({ onFileLink: () => {} });
  without.setHistorical(items);
  assert.equal(without.node.all("img").length, 0);
  assert.equal(without.node.all("a").length, 1);
});
