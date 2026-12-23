// The desktop app's icon that switches between the Console and this computer's Child.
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

test("the switch is an icon with no text, and asks the app once while it waits", async () => {
  await inApp({}, async ({ sent }) => {
    const button = childSwitch();
    assert.equal(button.textContent, "", "never written out as text");
    assert.equal(button.getAttribute("title"), null);
    assert.equal(button.getAttribute("aria-label"), "Switch to Kotoyose Child");
    await button.fire("click");
    await button.fire("click");
    assert.deepEqual(sent, [{ type: "open_child" }]);
    assert.equal(button.getAttribute("aria-busy"), "true");
  });
});

test("a Child that could not start frees the switch and says why", async () => {
  await inApp({}, async ({ sent, fail }) => {
    const button = childSwitch();
    document.body.append(button);
    await button.fire("click");
    fail("Kotoyose Child did not answer in time");
    assert.equal(button.getAttribute("aria-busy"), "false");
    assert.match(button.getAttribute("aria-label"), /did not answer in time/);
    assert.equal(button.textContent, "");
    await button.fire("click");
    assert.equal(sent.length, 2, "it can be tried again");
    assert.equal(button.getAttribute("aria-label"), "Switch to Kotoyose Child");
    button.remove();
  });
});

test("the Console's sidebar carries the switch at its mark", async () => {
  const brand = () => renderSidebar({ current: "dashboard", config: {}, counts: {} }).all("div").find((n) => n.className === "brand");
  assert.equal(brand().all("button").length, 0);
  await inApp({}, () => {
    assert.equal(brand().all("button").length, 1);
    assert.equal(brand().textContent, "Kotoyose");
  });
});
