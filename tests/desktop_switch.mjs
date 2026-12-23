// The desktop app's menu at the top left that switches between the Console and this computer's Child.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const { childSwitch } = await import("../assets/console/js/components/child-switch.js");
const { renderSidebar } = await import("../assets/console/js/components/nav.js");
const initSource = readFileSync(new URL("../desktop-app/src/init.js", import.meta.url), "utf8").trimEnd();

/** Runs `body` in a page of the app window (`child`: a Child is installed next to the app). */
async function inApp({ child = true, ipc = true }, body) {
  const saved = globalThis.window;
  const win = new EventTarget();
  const sent = [];
  if (ipc) win.ipc = { postMessage: (text) => sent.push(JSON.parse(text)) };
  new Function("window", `${initSource}("2.6.2", true, ${child});`)(win);
  globalThis.window = win;
  try {
    await body({ sent, fail: (reason) => win.dispatchEvent(Object.assign(new Event("kotoyose:child-failed"), { detail: { reason } })) });
  } finally {
    globalThis.window = saved;
  }
}

test("a browser, and an app without a Child, get no switch", async () => {
  assert.equal(childSwitch(), null);
  await inApp({ child: false }, () => assert.equal(childSwitch(), null));
  await inApp({ ipc: false }, () => assert.equal(childSwitch(), null));
});

const triggerOf = (node) => node.all("button").find((b) => b.className === "desktop-switch-trigger");
const menuOf = (node) => node.all("div").find((d) => d.className === "desktop-switch-menu");
const appOf = (node, name) => menuOf(node).all("button").find((b) => b.textContent === name);

test("the name opens a menu of the two apps, and choosing the Child asks the app once while it waits", async () => {
  await inApp({}, async ({ sent }) => {
    const node = childSwitch();
    const trigger = triggerOf(node);
    assert.equal(trigger.textContent, "Kotoyose");
    assert.equal(menuOf(node).hidden, true);
    await trigger.fire("click");
    assert.equal(menuOf(node).hidden, false);
    assert.equal(trigger.getAttribute("aria-expanded"), "true");
    assert.deepEqual(menuOf(node).all("button").map((b) => [b.textContent, b.getAttribute("aria-current")]),
      [["Kotoyose Desktop", "true"], ["Kotoyose Child", null]]);
    await appOf(node, "Kotoyose Desktop").fire("click");
    assert.equal(menuOf(node).hidden, true);
    assert.deepEqual(sent, [], "the app already shown is not opened again");
    await trigger.fire("click");
    await appOf(node, "Kotoyose Child").fire("click");
    assert.deepEqual(sent, [{ type: "open_child" }]);
    assert.equal(trigger.getAttribute("aria-busy"), "true");
    await trigger.fire("click");
    assert.equal(menuOf(node).hidden, true, "no second choice while it waits");
  });
});

test("a Child that could not start opens the menu again with the reason, and can be tried again", async () => {
  await inApp({}, async ({ sent, fail }) => {
    const node = childSwitch();
    document.body.append(node);
    const reason = () => node.all("p").find((p) => p.className === "desktop-switch-failure");
    await triggerOf(node).fire("click");
    await appOf(node, "Kotoyose Child").fire("click");
    fail("Kotoyose Child did not answer in time");
    assert.equal(triggerOf(node).getAttribute("aria-busy"), "false");
    assert.equal(menuOf(node).hidden, false);
    assert.equal(reason().textContent, "Kotoyose Child did not answer in time");
    await appOf(node, "Kotoyose Child").fire("click");
    assert.equal(sent.length, 2);
    assert.equal(reason().hidden, true);
    node.remove();
  });
});

test("only the Console's sidebar carries the switch, in place of its name", async () => {
  const brand = () => renderSidebar({ current: "chat", config: {}, counts: {} }).all("div").find((n) => n.className === "brand");
  assert.equal(brand().all("button").length, 0);
  assert.equal(brand().textContent, "Kotoyose");
  await inApp({}, () => assert.equal(triggerOf(brand()).textContent, "Kotoyose"));
  const chat = readFileSync(new URL("../assets/console/js/pages/chat/index.js", import.meta.url), "utf8");
  assert.ok(!chat.includes("child-switch"), "the Chat's own list has none");
});
