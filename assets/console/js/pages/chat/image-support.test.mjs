import assert from "node:assert/strict";
import test from "node:test";
import { aliasInfo } from "./helpers.js";

const config = (driver) => ({
  aliases: { a: { connection: "c" } },
  connections: { c: { driver } },
});

test("ACP drivers accept images; print and openai.chat do not", () => {
  assert.equal(aliasInfo(config("acp"), "a").supportsImages, true);
  assert.equal(aliasInfo(config("cli.acp"), "a").supportsImages, true);
  assert.equal(aliasInfo(config("cli.print"), "a").supportsImages, false);
  assert.equal(aliasInfo(config("openai.chat"), "a").supportsImages, false);
});
