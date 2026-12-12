import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { compactTokens, contextMeterModel, mountContextMeter, pieSector } from "./context-meter.js";

test("the label gives the percentage and both counts", () => {
  const model = contextMeterModel({ tokens: 21_900, window: 400_000 });
  assert.equal(model.percent, 5);
  assert.equal(model.label, "Context 5% · 21.9k of 400k tokens");
  assert.equal(contextMeterModel({ tokens: 220_000, window: 400_000 }).label, "Context 55% · 220k of 400k tokens");
});

test("colour steps at 80 and 95 percent", () => {
  assert.equal(contextMeterModel({ tokens: 79, window: 100 }).tone, "");
  assert.equal(contextMeterModel({ tokens: 80, window: 100 }).tone, "is-warning");
  assert.equal(contextMeterModel({ tokens: 94, window: 100 }).tone, "is-warning");
  assert.equal(contextMeterModel({ tokens: 95, window: 100 }).tone, "is-critical");
  assert.equal(contextMeterModel({ tokens: 130, window: 100 }).fraction, 1);
});

test("unknown tokens or window give no ring", () => {
  assert.equal(contextMeterModel(null), null);
  assert.equal(contextMeterModel({ tokens: 10, window: null }), null);
  assert.equal(contextMeterModel({ tokens: null, window: 100 }), null);
  assert.equal(contextMeterModel({ tokens: 10, window: 0 }), null);
});

test("compactTokens", () => {
  assert.deepEqual([999, 1500, 21_900, 400_000, 1_200_000].map(compactTokens), ["999", "1.5k", "21.9k", "400k", "1.2M"]);
});

test("the button hides while unknown, then shows the ring with its label and tone", async () => {
  installFakeDom();
  let opened = 0;
  const meter = mountContextMeter(() => { opened += 1; });
  assert.equal(meter.node.hidden, true);
  meter.update({ tokens: 85, window: 100 });
  assert.equal(meter.node.hidden, false);
  assert.equal(meter.node.getAttribute("aria-label"), "Context 85% · 85 of 100 tokens");
  assert.equal(meter.node.getAttribute("title"), "Context 85% · 85 of 100 tokens");
  assert.ok(meter.node.className.includes("is-warning"));
  await meter.node.click();
  assert.equal(opened, 1);
  meter.update({ tokens: null, window: 100 });
  assert.equal(meter.node.hidden, true);
  meter.update({ tokens: 10, window: 100 }, { show: false });
  assert.equal(meter.node.hidden, true);
});

test("the pie sector grows with the fraction and shows the percentage text", async () => {
  installFakeDom();
  assert.equal(pieSector(0), "");
  assert.match(pieSector(0.16), /^M9 9 L9 1 A8 8 0 0 1 /);
  assert.match(pieSector(0.75), / 0 1 1 /, "past half uses the large arc");
  const meter = mountContextMeter();
  meter.update({ tokens: 160, window: 1000 });
  assert.equal(meter.node.all("span")[0].textContent, "16%");
  assert.ok(meter.node.all("path")[0].getAttribute("d").startsWith("M9 9"));
});

test("the pie turns warm and critical at the status bar's own thresholds", async () => {
  const { CONTEXT_TONE_THRESHOLDS } = await import("./chat-metrics.js");
  assert.deepEqual(CONTEXT_TONE_THRESHOLDS.map((entry) => entry.minPercent), [95, 80]);
  assert.equal(contextMeterModel({ tokens: 79, window: 100 }).tone, "");
  assert.equal(contextMeterModel({ tokens: 80, window: 100 }).tone, "is-warning");
  assert.equal(contextMeterModel({ tokens: 94, window: 100 }).tone, "is-warning");
  assert.equal(contextMeterModel({ tokens: 95, window: 100 }).tone, "is-critical");
});
