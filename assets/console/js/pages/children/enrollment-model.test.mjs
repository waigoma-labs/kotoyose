import assert from "node:assert/strict";
import { test } from "node:test";
import { addressHost, enrollCommand, isLoopbackAddress, maskCode } from "./enrollment-model.js";

test("maskCode keeps head and tail and leaves short codes alone", () => {
  assert.equal(maskCode("kyc1.eyJoYXNoIjoiYWJjIn0.Xk3Q"), "kyc1.eyJ…Xk3Q");
  assert.equal(maskCode("short"), "short");
  assert.equal(maskCode(null), "");
});

test("enrollCommand matches the child CLI syntax", () => {
  assert.equal(enrollCommand("abc", "lan-box"), "kotoyose-child-app enroll abc --name lan-box");
});

test("addressHost handles ports, brackets and bare hosts", () => {
  assert.equal(addressHost("Host.LAN:8443"), "host.lan");
  assert.equal(addressHost("[::1]:8443"), "::1");
  assert.equal(addressHost("::1"), "::1");
  assert.equal(addressHost("10.0.0.5"), "10.0.0.5");
  assert.equal(addressHost("[broken"), "");
});

test("isLoopbackAddress flags only addresses a remote child cannot reach", () => {
  for (const address of ["localhost:8443", "LOCALHOST", "127.0.0.1:8443", "127.8.9.10", "[::1]:8443", "::1", "app.localhost:1"]) {
    assert.equal(isLoopbackAddress(address), true, address);
  }
  for (const address of ["192.168.1.4:8443", "128.0.0.1", "127.0.0", "127.0.0.1.example.com:1", "example.com:8443", "", "[::2]:1", "1270.0.0.1"]) {
    assert.equal(isLoopbackAddress(address), false, address);
  }
});
