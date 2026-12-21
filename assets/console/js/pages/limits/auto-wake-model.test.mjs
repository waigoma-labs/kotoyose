import assert from "node:assert/strict";
import { test } from "node:test";
import { autoWakeDefault, parseAutoWake } from "./auto-wake-model.js";

const bounds = { min: 0, max: 200 };

test("autoWakeDefault reads the configured global default and falls back to 30", () => {
  assert.equal(autoWakeDefault({ settings: { auto_wake_default: 45 } }), 45);
  assert.equal(autoWakeDefault({ settings: { auto_wake_default: 0 } }), 0);
  assert.equal(autoWakeDefault({ settings: { auto_wake_default: 200 } }), 200);
  for (const bad of [undefined, null, 201, -1, "5", 1.5]) {
    assert.equal(autoWakeDefault({ settings: { auto_wake_default: bad } }), 30, String(bad));
  }
  assert.equal(autoWakeDefault(null), 30);
  assert.equal(autoWakeDefault({}), 30);
});

test("parseAutoWake accepts whole numbers from 0 to 200, where 0 means never wake", () => {
  assert.deepEqual(parseAutoWake(" 0 ", bounds), { value: 0 });
  assert.deepEqual(parseAutoWake("200", bounds), { value: 200 });
  assert.deepEqual(parseAutoWake("30", bounds), { value: 30 });
  for (const bad of ["", "-1", "1.5", "1e3", "201", "x", null]) {
    assert.match(parseAutoWake(bad, bounds).error, /from 0 to 200/, String(bad));
  }
});
