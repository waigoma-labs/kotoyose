import assert from "node:assert/strict";
import { test } from "node:test";
import { MAX_HIGHLIGHT_CHARS, languageForPath, tokenize, tokensByLine } from "./syntax-highlight.js";

const typed = (tokens) => tokens.filter((t) => t.type).map((t) => [t.type, t.text]);

test("the language comes from the extension or the whole file name", () => {
  assert.equal(languageForPath("/srv/a/main.RS"), "rust");
  assert.equal(languageForPath("C:\\x\\app.tsx"), "js");
  assert.equal(languageForPath("/srv/Dockerfile"), "shell");
  assert.equal(languageForPath("/srv/README.md"), "markdown");
  assert.equal(languageForPath("/srv/notes"), null);
  assert.equal(languageForPath("/srv/a.weird"), null);
});

test("joining the tokens gives back the text, for every language and odd input", () => {
  const samples = ["fn main() { let s = r#\"x\"#; 'a: loop {} } /* open", "const t = `a\n${b}`; // c", "x = '''doc\nmore", "key: \"v\" # c\n- item: 1",
    "<a href=\"x\">t</a><!-- c", "SELECT * FROM t -- c", "# H\n```js\ncode\n```", "+add\n-del\n@@ x", "\"unclosed", "💡 ok"];
  for (const lang of ["rust", "js", "python", "yaml", "html", "sql", "markdown", "diff", "go", "c", "java", "shell", "toml", "json", "css", "ini"]) {
    for (const text of samples) assert.equal(tokenize(text, lang).map((t) => t.text).join(""), text, `${lang}: ${text}`);
  }
});

test("rust: comments, strings, keywords, lifetimes, macros and types", () => {
  const tokens = typed(tokenize("// hi\nfn f<'a>(s: &'a str) -> Option<u8> { println!(\"{}\", 0x1F); None }", "rust"));
  assert.deepEqual(tokens.slice(0, 2), [["comment", "// hi"], ["keyword", "fn"]]);
  assert.ok(tokens.some(([type, text]) => type === "meta" && text === "'a"));
  assert.ok(tokens.some(([type, text]) => type === "meta" && text === "println!"));
  assert.ok(tokens.some(([type, text]) => type === "string" && text === "\"{}\""));
  assert.ok(tokens.some(([type, text]) => type === "number" && text === "0x1F"));
  assert.ok(tokens.some(([type, text]) => type === "type" && text === "Option"));
  assert.ok(tokens.some(([type, text]) => type === "literal" && text === "None"));
});

test("a block comment and a template string run across lines and are cut per line", () => {
  const lines = tokensByLine(tokenize("a /* one\ntwo */ b\n`x\ny`", "js"));
  assert.equal(lines.length, 4);
  assert.deepEqual(lines[1].map((t) => [t.type, t.text]), [["comment", "two */"], [null, " b"]]);
  assert.deepEqual(lines[3].map((t) => [t.type, t.text]), [["string", "y`"]]);
});

test("yaml keys, json keys and markdown headings get their own colour", () => {
  assert.deepEqual(typed(tokenize("name: kotoyose # c\n", "yaml")), [["key", "name"], ["comment", "# c"]]);
  assert.deepEqual(typed(tokenize("{\"a\": \"b\", \"n\": true}", "json")), [["key", "\"a\""], ["string", "\"b\""], ["key", "\"n\""], ["literal", "true"]]);
  assert.deepEqual(typed(tokenize("# Title\ntext `code`", "markdown")), [["heading", "# Title"], ["string", "`code`"]]);
});

test("sql keywords ignore case; words inside identifiers are not keywords", () => {
  assert.deepEqual(typed(tokenize("select iffy FROM t", "sql")), [["keyword", "select"], ["keyword", "FROM"]]);
});

test("an unknown language or a very large text is one plain token; empty text has none", () => {
  assert.deepEqual(tokenize("let x", null), [{ type: null, text: "let x" }]);
  const big = "a".repeat(MAX_HIGHLIGHT_CHARS + 1);
  assert.equal(tokenize(big, "js").length, 1);
  assert.deepEqual(tokenize("", "js"), []);
  assert.deepEqual(tokensByLine([]), [[]]);
});
