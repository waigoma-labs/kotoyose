// The "Auto setup" section of the Children peek, exercised through the fake DOM.

import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom, flush } from "../../../../../tests/support/fake-dom.mjs";
import { ApiError, api } from "../../core/api.js";

const detail = () => import("./detail.js");

const OFF_HINT = "Automatic setup is off. Turn it on in Settings › General › Set up new machines automatically.";

const auto = (extra = {}) => ({
  enabled: true,
  connections: { "win-claude": { provider: "claude" } },
  place: { name: "win" },
  dismissed_providers: [],
  place_dismissed: false,
  notes: [],
  ...extra,
});

const child = (extra = {}) => ({
  name: "win",
  connected: true,
  info: { platform: "linux", providers: ["claude"] },
  auto: auto(),
  ...extra,
});

const autoSection = (peek) => peek.all("section").find((node) => node.getAttribute("aria-label") === "Auto setup");
const button = (node, label) => node.all("button").find((item) => item.textContent === label);
const alertOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "alert");
const statusOf = (node) => node.all("p").find((item) => item.getAttribute("role") === "status");
const chipTexts = (node) => node.all("span").filter((item) => item.className === "chip").map((item) => item.textContent);

/** Stubs `api.recreateChildAuto` for one test; returns the restore function. */
function stubRecreate(impl) {
  const original = api.recreateChildAuto;
  api.recreateChildAuto = impl;
  return () => { api.recreateChildAuto = original; };
}

async function render(target, body) {
  const { childPeekBody } = await detail();
  const peek = childPeekBody(body, { api, back: "#/children" });
  target.append(peek);
  return peek;
}

test("Auto setup lists connections, the place and the notes that matter, without Recreate when nothing was removed", async () => {
  const { body } = installFakeDom();
  const peek = await render(body, child({
    auto: auto({
      connections: { "win-grok": { provider: "grok" }, "win-claude": { provider: "claude" } },
      notes: [
        { kind: "created", subject: "win-claude", message: "created" },
        { kind: "exists", subject: "win-grok", message: "exists" },
        { kind: "kept_edited", subject: "win-grok", message: "edited" },
      ],
    }),
  }));
  const section = autoSection(peek);
  assert.ok(section, "Auto setup section");
  const text = section.textContent;
  assert.match(text, /win-claude/);
  assert.match(text, /win-grok/);
  assert.match(text, /Already exists/);
  assert.match(text, /Kept \(edited\)/);
  assert.doesNotMatch(text, /created/);
  assert.equal(button(section, "Recreate"), undefined);
  // The section sits right after Providers.
  const titles = peek.all("h3").map((node) => node.textContent);
  const at = titles.indexOf("Providers");
  assert.deepEqual(titles.slice(at, at + 2), ["Providers", "Auto setup"]);
});

test("when automatic setup is off, the hint shows and the connections and place are still listed; no removed list or Recreate", async () => {
  const { body } = installFakeDom();
  const peek = await render(body, child({
    auto: auto({ enabled: false, dismissed_providers: ["grok"], place_dismissed: true }),
  }));
  const section = autoSection(peek);
  assert.match(section.textContent, /Automatic setup is off\. Turn it on in Settings › General › Set up new machines automatically\./);
  assert.equal(section.all("p").find((node) => node.textContent === OFF_HINT).className, "hint");
  assert.match(section.textContent, /win-claude/);
  assert.doesNotMatch(section.textContent, /Removed by hand/);
  assert.equal(button(section, "Recreate"), undefined);
});

test("when automatic setup is off, the connections are listed even with no place", async () => {
  const { body } = installFakeDom();
  const peek = await render(body, child({ auto: auto({ enabled: false, place: null }) }));
  const section = autoSection(peek);
  assert.match(section.textContent, /win-claude/);
  assert.match(section.textContent, /No place created automatically/);
});

test("a removed provider or place is listed with a Recreate button that refreshes the section", async () => {
  const { body, document } = installFakeDom();
  const calls = [];
  const restore = stubRecreate(async (name) => {
    calls.push(name);
    return {
      status: "ok",
      auto: auto({ connections: { "win-grok": { provider: "grok" } }, dismissed_providers: [], place_dismissed: false }),
    };
  });
  try {
    const peek = await render(body, child({ auto: auto({ dismissed_providers: ["grok"], place_dismissed: true }) }));
    let section = autoSection(peek);
    assert.match(section.textContent, /Removed by hand/);
    const recreate = button(section, "Recreate");
    assert.ok(recreate, "Recreate button");
    await recreate.click();
    await flush();
    assert.deepEqual(calls, ["win"]);
    assert.equal(document.body.all("section").filter((node) => node.getAttribute("aria-label") === "Auto setup").length, 1);
    section = autoSection(peek);
    assert.match(section.textContent, /win-grok/);
    assert.equal(button(section, "Recreate"), undefined);
    assert.equal(statusOf(section).textContent, "Recreated.");
  } finally {
    restore();
  }
});

test("Recreate is disabled while the request is in flight", async () => {
  const { body } = installFakeDom();
  let release;
  const restore = stubRecreate(() => new Promise((resolve) => { release = resolve; }));
  try {
    const peek = await render(body, child({ auto: auto({ dismissed_providers: ["grok"] }) }));
    const recreate = button(autoSection(peek), "Recreate");
    const pending = recreate.click();
    await flush();
    assert.equal(recreate.disabled, true);
    release({ status: "ok", auto: auto() });
    await pending;
    await flush();
  } finally {
    restore();
  }
});

test("a 409 from Recreate means automatic setup is off: the hint replaces the server text", async () => {
  const { body } = installFakeDom();
  const restore = stubRecreate(async () => { throw new ApiError(409, "child auto connections are turned off"); });
  try {
    const peek = await render(body, child({ auto: auto({ dismissed_providers: ["grok"] }) }));
    const section = autoSection(peek);
    await button(section, "Recreate").click();
    await flush();
    assert.equal(alertOf(section).textContent, OFF_HINT);
  } finally {
    restore();
  }
});

test("a failed Recreate shows the server message in the alert line and keeps the button enabled", async () => {
  const { body } = installFakeDom();
  const restore = stubRecreate(async () => { throw new Error("child not found"); });
  try {
    const peek = await render(body, child({ auto: auto({ dismissed_providers: ["grok"] }) }));
    const section = autoSection(peek);
    const recreate = button(section, "Recreate");
    await recreate.click();
    await flush();
    assert.equal(alertOf(section).textContent, "child not found");
    assert.equal(recreate.disabled, false);
  } finally {
    restore();
  }
});

test("a place-only removal shows the place as a chip", async () => {
  const { body } = installFakeDom();
  const peek = await render(body, child({ auto: auto({ dismissed_providers: [], place_dismissed: true }) }));
  const section = autoSection(peek);
  assert.deepEqual(chipTexts(section), ["place"]);
  assert.ok(button(section, "Recreate"));
});

test("dismissed notes are left out while the removed list shows, and shown when it does not (revoked)", async () => {
  const notes = [
    { kind: "dismissed", subject: "grok", message: "dismissed note" },
    { kind: "removed", subject: "old", message: "removed note" },
  ];
  const { body } = installFakeDom();
  const shown = await render(body, child({ auto: auto({ dismissed_providers: ["grok"], notes }) }));
  assert.doesNotMatch(autoSection(shown).textContent, /dismissed note/);
  assert.match(autoSection(shown).textContent, /removed note/);

  const revoked = await render(body, child({ revoked: true, auto: auto({ dismissed_providers: ["grok"], notes }) }));
  assert.match(autoSection(revoked).textContent, /dismissed note/);
  assert.equal(button(autoSection(revoked), "Recreate"), undefined);
});

test("a revoked child keeps the record visible but offers no Recreate", async () => {
  const { body } = installFakeDom();
  const peek = await render(body, child({ revoked: true, auto: auto({ dismissed_providers: ["grok"] }) }));
  const section = autoSection(peek);
  assert.match(section.textContent, /win-claude/);
  assert.doesNotMatch(section.textContent, /Removed by hand/);
  assert.equal(button(section, "Recreate"), undefined);
});

test("notes and names from the server are shown as text, never as markup", async () => {
  const { body } = installFakeDom();
  const hostile = "<img src=x onerror=alert(1)>";
  const peek = await render(body, child({
    name: hostile,
    auto: auto({ notes: [{ kind: "rejected", subject: hostile, message: hostile }] }),
  }));
  const section = autoSection(peek);
  assert.equal(section.all("img").length, 0);
  assert.match(section.textContent, /<img src=x onerror=alert\(1\)>/);
});
