import assert from "node:assert/strict";
import test from "node:test";

import { api } from "../assets/console/js/core/api.js";
import { enrollmentCard } from "../assets/console/js/pages/children/enrollment.js";
import { addressHost, isLoopbackAddress } from "../assets/console/js/pages/children/enrollment-model.js";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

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

const ISSUED = { code: "kyc1.abcdefghijklmnop", address: "host.example:8443", expires_in: 300 };

/** Issues a code from the card, presses every copy button and returns what reached the clipboard. */
async function copied(t, issued) {
  const { body } = installFakeDom();
  const texts = [];
  Object.defineProperty(globalThis, "navigator", {
    configurable: true, value: { clipboard: { writeText: async (text) => { texts.push(text); } } },
  });
  t.mock.method(api, "childEnrollmentDefaults", async () => ({ listening: true }));
  t.mock.method(api, "enrollChild", async () => issued);
  const card = enrollmentCard();
  body.append(card);
  card.querySelectorAll("input")[0].value = "lab-1";
  const press = async (label) => {
    await [...card.querySelectorAll("button")].find((button) => button.textContent === label)?.fire("click");
    await flush();
  };
  await press("Issue enrollment code");
  for (const label of ["Copy Linux install command", "Copy command"]) await press(label);
  return texts;
}

test("the issued code comes with one line that installs the host's version and enrolls", async (t) => {
  const installer = { url: "https://raw.example/v2.7.1/scripts/get.sh", version: "2.7.1" };
  assert.deepEqual(await copied(t, { ...ISSUED, installer }), [
    `curl -fsSL ${installer.url} | bash -s -- child --version 2.7.1 --enroll ${ISSUED.code} --name lab-1`,
    `kotoyose-child-app enroll ${ISSUED.code} --name lab-1`,
  ]);
});

test("a host without an installer offers only the enroll command", async (t) => {
  assert.deepEqual(await copied(t, { ...ISSUED, installer: null }), [`kotoyose-child-app enroll ${ISSUED.code} --name lab-1`]);
});
