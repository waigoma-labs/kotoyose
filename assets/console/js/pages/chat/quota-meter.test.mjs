import assert from "node:assert/strict";
import test from "node:test";

import { flush, installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { api } from "../../core/api.js";

installFakeDom();
const { mountQuotaMeter } = await import("./quota-meter.js");

const catalog = { models: ["sol", "luna"].map((name) => ({
  model_ref: `codex/${name}`, connections: [{ name, places: ["host"] }],
})) };
const connection = (id, used_percent) => ({ id, state: { quota: [{ label: "5h", used_percent }] } });

test("the meter follows the selected model and is absent without numbers", async (t) => {
  const { body } = installFakeDom();
  let reads = 0;
  const asked = [];
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] });
  let connections = [connection("sol", 40)];
  t.mock.method(api, "connections", async (options) => {
    asked.push(options);
    reads += 1;
    return { connections };
  });
  const chat = { catalog, config: {}, selection: { mode: "compose", model: "codex/sol", place: "host" } };
  const meter = mountQuotaMeter(chat, { bind() {} });
  body.append(meter.node);
  const [button] = meter.node.children;
  assert.equal(meter.node.hidden, true);
  meter.sync();
  await flush();
  assert.equal(meter.node.hidden, false);
  assert.equal(button.children[1].textContent, "5h 40%");
  assert.deepEqual(asked, [{ cached: true, quotaOf: "sol" }], "asks for this one even when it is kept off the Dashboard");

  // Typing calls sync on every key: the numbers are read again only after a while.
  meter.sync();
  await flush();
  assert.equal(reads, 1);
  connections = [connection("sol", 91)];
  t.mock.timers.tick(61_000);
  meter.sync();
  await flush();
  assert.equal(reads, 2);
  assert.match(button.className, /is-critical/);

  chat.selection = { ...chat.selection, model: "codex/luna" };
  meter.sync();
  assert.equal(meter.node.hidden, true);
  assert.deepEqual(asked.at(-1), { cached: true, quotaOf: "luna" }, "another connection is asked for at once");
  meter.teardown();
});

test("a failed read leaves the composer without a meter", async (t) => {
  installFakeDom();
  t.mock.method(api, "connections", async () => { throw new Error("offline"); });
  const meter = mountQuotaMeter(
    { catalog, config: {}, selection: { mode: "compose", model: "codex/sol", place: "host" } }, { bind() {} });
  meter.sync();
  await flush();
  assert.equal(meter.node.hidden, true);
});
