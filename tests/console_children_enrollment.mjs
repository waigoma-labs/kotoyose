import assert from "node:assert/strict";
import test from "node:test";

import { addressHost, isLoopbackAddress } from "../assets/console/js/pages/children/enrollment-model.js";

test("the loopback check reads the host of a pasted URL", () => {
  for (const [address, host] of [
    ["https://Host.tail.ts.net/#/children", "host.tail.ts.net"],
    ["http://127.0.0.1:8000/", "127.0.0.1"],
    ["https://[::1]:8000", "::1"],
    ["host.lan:8443", "host.lan"],
    ["", ""],
  ]) assert.equal(addressHost(address), host, address);
  assert.equal(isLoopbackAddress("https://localhost:8000/"), true);
  assert.equal(isLoopbackAddress("https://host.tail.ts.net/"), false);
});
