// The translations of the Console: every text has one, none is left over, and each keeps the values it is given.
import assert from "node:assert/strict";
import { globSync, readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { translatedTexts } from "./support/i18n-keys.mjs";

const JS = new URL("../assets/console/js/", import.meta.url).pathname;
const SOURCES = globSync("**/*.js", { cwd: JS }).filter((file) => !file.startsWith("lang/") && file !== "core/i18n.js");

function table(language) {
  const context = {};
  vm.runInNewContext(readFileSync(`${JS}lang/${language}.js`, "utf8"), context);
  return context.kotoyoseText;
}

/** i18n.js as it is where the table of `language` was loaded. */
async function load(text, name) {
  globalThis.kotoyoseText = text;
  try {
    return await import(`../assets/console/js/core/i18n.js?${name}`);
  } finally {
    delete globalThis.kotoyoseText;
  }
}

test("the texts of a source are found, also inside other texts", () => {
  const source = 'x(t("A \\"b\\""), t`C ${n === 1 ? t("one") : `${t`D ${{ a: "}" }.a}`}`} e`, counted(n, "file"), set("no"), counted(m, "alias", "aliases"))';
  assert.deepEqual(translatedTexts(source).sort(), ['A "b"', "C {0} e", "D {0}", "one", "{0} aliases", "{0} files"].sort());
});

test("Japanese has every text of the Console, and nothing that is not used", () => {
  const ja = table("ja");
  const used = new Set(SOURCES.flatMap((file) => translatedTexts(readFileSync(JS + file, "utf8"))));
  assert.ok(used.size > 2000);
  assert.deepEqual([...used].filter((text) => !Object.hasOwn(ja, text)), []);
  // The words of a count can be put together from others ("{0} minutes ago").
  assert.deepEqual(Object.keys(ja).filter((text) => !used.has(text) && !/^\{0\} [a-zA-Z ]+$/.test(text)), []);
});

test("every text is translated in one place", () => {
  const texts = [...readFileSync(`${JS}lang/ja.js`, "utf8").matchAll(/^ {2}("(?:[^"\\]|\\.)*"):/gm)].map((match) => match[1]);
  assert.ok(texts.length > 2000);
  assert.deepEqual(texts.filter((text, index) => texts.indexOf(text) !== index), []);
});

test("a translation asks for no value that its text does not have, and keeps the space at its ends", () => {
  for (const [text, translated] of Object.entries(table("ja"))) {
    const values = new Set(text.match(/\{\d\}/g));
    for (const value of translated.match(/\{\d\}/g) ?? []) assert.ok(values.has(value), `${text} → ${translated}`);
    assert.equal(translated.trim() === "", false, text);
  }
});

test("t and counted fill in the values, in the order of the language", async () => {
  const en = await load(undefined, "en");
  assert.equal(en.language, "en");
  assert.equal(en.t("Save"), "Save");
  assert.equal(en.t`${"a"} of ${3} at $&`, "a of 3 at $&");
  assert.deepEqual([1, 2].map((n) => en.counted(n, "alias", "aliases")), ["1 alias", "2 aliases"]);
  assert.equal(en.counted(1200, "file", "files", "1,200"), "1,200 files");

  const ja = await load({ Save: "保存", "{0} of {1}": "{1} 中の {0}", "{0} files": "ファイル {0} 個" }, "ja");
  assert.equal(ja.language, "ja");
  assert.equal(ja.t("Save"), "保存");
  assert.equal(ja.t`${"{1}"} of ${3}`, "3 中の {1}", "a value is never read as a place for another");
  assert.equal(ja.t`Not translated ${1}`, "Not translated 1");
  assert.deepEqual([1, 2].map((n) => ja.counted(n, "file")), ["ファイル 1 個", "ファイル 2 個"]);
  assert.equal(ja.counted(3, "プロンプト"), "プロンプト 3 個", "a thing whose name was translated before");
});

test("Japanese keeps the space beside a Latin value, and drops it beside a Japanese one", async () => {
  const { t } = await load({ "New {0} for {1}": "新しい {0} を {1} に作成", "Open {0}": "開く: {0}", "{0} {1}": "{0} {1}" }, "spaces");
  assert.equal(t`New ${"モデル"} for ${"会話"}`, "新しいモデルを会話に作成");
  assert.equal(t`New ${"alias"} for ${"会話"}`, "新しい alias を会話に作成");
  assert.equal(t`New ${3} for ${"Host"}`, "新しい 3 を Host に作成");
  assert.equal(t`Open ${"設定"}`, "開く: 設定");
  assert.equal(t`${"会話"} ${"設定"}`, "会話 設定", "two names stay apart");
});

test("the chosen language is kept on the device, and null follows the browser again", async () => {
  const kept = new Map();
  globalThis.localStorage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value), removeItem: (key) => kept.delete(key) };
  try {
    const { chooseLanguage, chosenLanguage } = await load(undefined, "choice");
    assert.equal(chosenLanguage(), null);
    chooseLanguage("ja");
    assert.equal(chosenLanguage(), "ja");
    kept.set("kotoyose.language", "xx");
    assert.equal(chosenLanguage(), null);
    chooseLanguage(null);
    assert.equal(kept.size, 0);
  } finally {
    delete globalThis.localStorage;
  }
});

for (const page of ["index.html", "login.html"]) {
  test(`${page} is in the chosen language, or else in the browser's`, () => {
    const html = readFileSync(`${JS}../${page}`, "utf8");
    const script = [...html.matchAll(/<script>([^]*?)<\/script>/g)].map((match) => match[1])
      .find((text) => text.includes("kotoyose.language"));
    const shown = (chosen, browser) => {
      const title = { textContent: "Sign in" };
      const document = {
        documentElement: { lang: "en" }, written: "",
        write(text) { this.written += text; },
        querySelector: (name) => (name === "title" ? title : { value: "#", focus() {} }),
        querySelectorAll: () => [],
      };
      const localStorage = { getItem: () => { if (chosen === undefined) throw new Error("blocked"); return chosen; } };
      vm.runInNewContext(script, { document, localStorage, navigator: { language: browser }, location: { hash: "" }, window: {} });
      assert.equal(document.written.includes("/js/lang/ja.js"), page === "index.html" && document.documentElement.lang === "ja");
      assert.equal(title.textContent, page === "login.html" && document.documentElement.lang === "ja" ? "サインイン" : "Sign in");
      return document.documentElement.lang;
    };
    assert.deepEqual([shown(null, "ja-JP"), shown(null, "ja"), shown(null, "en-US"), shown(undefined, "ja")], ["ja", "ja", "en", "ja"]);
    assert.deepEqual([shown("en", "ja"), shown("ja", "en-US"), shown("xx", "ja")], ["en", "ja", "ja"]);
  });
}
