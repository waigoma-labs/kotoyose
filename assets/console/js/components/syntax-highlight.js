// Light syntax highlighting for read-only code views: comments, strings, numbers, keywords and a few
// language marks. Pure functions, no DOM. A language is data (LANGUAGES below): ordered match rules plus a
// keyword list; `tokenize` scans the text once, first matching rule wins, and anything else is plain text.
// Deliberately small: it colours what helps reading and never tries to parse.

/** Token types; the view turns `type` into the class `tok-<type>`. */
export const TOKEN = Object.freeze({
  COMMENT: "comment", STRING: "string", NUMBER: "number", KEYWORD: "keyword", LITERAL: "literal",
  TYPE: "type", META: "meta", KEY: "key", TAG: "tag", ADDED: "added", REMOVED: "removed", HEADING: "heading",
});

/** Above this many characters the text is shown plain: one span per token would make the page heavy. */
export const MAX_HIGHLIGHT_CHARS = 400_000;

const words = (text) => new Set(text.split(/\s+/).filter(Boolean));
const rule = (type, source, flags = "") => ({ type, re: new RegExp(source, `y${flags}`) });

const LINE_SLASH = rule(TOKEN.COMMENT, String.raw`//[^\n]*`);
const BLOCK_C = rule(TOKEN.COMMENT, String.raw`/\*[\s\S]*?(?:\*/|$(?![\s\S]))`);
const LINE_HASH = rule(TOKEN.COMMENT, String.raw`#[^\n]*`);
const DQ = rule(TOKEN.STRING, String.raw`"(?:\\[\s\S]|[^"\\\n])*"?`);
const SQ = rule(TOKEN.STRING, String.raw`'(?:\\[\s\S]|[^'\\\n])*'?`);
const NUM = rule(TOKEN.NUMBER, String.raw`\b(?:0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?)[a-zA-Z\d]*\b`);
const TRIPLE_DQ = rule(TOKEN.STRING, String.raw`"""[\s\S]*?(?:"""|$(?![\s\S]))`);
const TRIPLE_SQ = rule(TOKEN.STRING, String.raw`'''[\s\S]*?(?:'''|$(?![\s\S]))`);
const BACKTICK = rule(TOKEN.STRING, String.raw`\x60(?:\\[\s\S]|[^\x60\\])*\x60?`);

const C_FAMILY = "if else for while do switch case default break continue return goto sizeof typedef struct union enum const static extern volatile inline void char short int long float double signed unsigned auto register";
const C_LITERALS = "true false null NULL nullptr";

/**
 * Each language: `rules` tried in order at every position, `keywords`/`literals` for bare words,
 * `types` (true = a capitalised word is a type name), `ignoreCase` for keyword lookup.
 */
const LANGUAGES = {
  rust: {
    rules: [LINE_SLASH, BLOCK_C, rule(TOKEN.STRING, String.raw`b?r(#*)"[\s\S]*?"\1`), rule(TOKEN.STRING, String.raw`b?"(?:\\[\s\S]|[^"\\])*"?`),
      rule(TOKEN.STRING, String.raw`b?'(?:\\(?:x[\da-fA-F]{2}|u\{[\da-fA-F]+\}|.)|[^\\'\n])'`), rule(TOKEN.META, String.raw`'[A-Za-z_]\w*`),
      rule(TOKEN.META, String.raw`#!?\[[^\n\]]*\]?`), rule(TOKEN.META, String.raw`\b[a-z_]\w*!`), NUM],
    keywords: words("as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while yield"),
    literals: words("true false None Some Ok Err"),
    types: true,
  },
  js: {
    rules: [LINE_SLASH, BLOCK_C, DQ, SQ, BACKTICK, rule(TOKEN.META, String.raw`@[A-Za-z_]\w*`), NUM],
    keywords: words("async await break case catch class const continue debugger default delete do else export extends finally for from function get if import in instanceof let new of return set static super switch this throw try typeof var void while with yield type interface enum implements private protected public readonly declare namespace abstract as satisfies keyof infer"),
    literals: words("true false null undefined NaN Infinity"),
    types: true,
  },
  python: {
    rules: [LINE_HASH, rule(TOKEN.STRING, String.raw`[rRbBuUfF]{0,2}"""[\s\S]*?(?:"""|$(?![\s\S]))`), rule(TOKEN.STRING, String.raw`[rRbBuUfF]{0,2}'''[\s\S]*?(?:'''|$(?![\s\S]))`),
      rule(TOKEN.STRING, String.raw`[rRbBuUfF]{0,2}"(?:\\[\s\S]|[^"\\\n])*"?`), rule(TOKEN.STRING, String.raw`[rRbBuUfF]{0,2}'(?:\\[\s\S]|[^'\\\n])*'?`),
      rule(TOKEN.META, String.raw`@[A-Za-z_][\w.]*`), NUM],
    keywords: words("and as assert async await break class continue def del elif else except finally for from global if import in is lambda match case nonlocal not or pass raise return try while with yield self"),
    literals: words("True False None"),
    types: true,
  },
  go: {
    rules: [LINE_SLASH, BLOCK_C, DQ, SQ, BACKTICK, NUM],
    keywords: words("break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var"),
    literals: words("true false nil iota"),
    types: true,
  },
  c: {
    rules: [LINE_SLASH, BLOCK_C, DQ, SQ, rule(TOKEN.META, String.raw`#[ \t]*[a-z]+`), NUM],
    keywords: words(`${C_FAMILY} class namespace template typename public private protected virtual override final new delete this throw try catch using operator friend explicit mutable constexpr noexcept static_cast dynamic_cast reinterpret_cast const_cast bool`),
    literals: words(C_LITERALS),
    types: true,
  },
  java: {
    rules: [LINE_SLASH, BLOCK_C, TRIPLE_DQ, DQ, SQ, rule(TOKEN.META, String.raw`@[A-Za-z_]\w*`), NUM],
    keywords: words("abstract assert break case catch class const continue default do else enum extends final finally for if implements import instanceof interface native new package private protected public return static super switch synchronized this throw throws transient try var void volatile while record sealed permits yield boolean byte char short int long float double fun val when object companion data open internal override lateinit suspend is in out by init func let guard struct protocol extension inout mutating where namespace using async await readonly get set string"),
    literals: words("true false null nil"),
    types: true,
  },
  shell: {
    rules: [rule(TOKEN.COMMENT, String.raw`(?<=^|[ \t;])#[^\n]*`, "m"), DQ, rule(TOKEN.STRING, String.raw`'[^']*'?`),
      rule(TOKEN.META, String.raw`\$(?:\{[^}\n]*\}?|[A-Za-z_]\w*|[0-9#?@*$!-])`), NUM],
    keywords: words("if then else elif fi for while until do done case esac in function return local export readonly declare set unset shift exit break continue source alias trap eval exec"),
    literals: words("true false"),
  },
  yaml: {
    rules: [rule(TOKEN.COMMENT, String.raw`(?<=^|[ \t])#[^\n]*`, "m"), rule(TOKEN.KEY, String.raw`(?<=^[ \t]*(?:- )*)[^\s#:"'][^\n:#]*?(?=[ \t]*:(?:[ \t]|$))`, "m"),
      rule(TOKEN.KEY, String.raw`(?<=^[ \t]*(?:- )*)(?:"[^"\n]*"|'[^'\n]*')(?=[ \t]*:(?:[ \t]|$))`, "m"), DQ, SQ,
      rule(TOKEN.META, String.raw`[&*][\w-]+|![\w!/-]*|^---$|^\.\.\.$`, "m"), NUM],
    literals: words("true false null yes no on off True False Null"),
  },
  toml: {
    rules: [LINE_HASH, rule(TOKEN.META, String.raw`^[ \t]*\[\[?[^\n\]]*\]\]?`, "m"), TRIPLE_DQ, TRIPLE_SQ, DQ, rule(TOKEN.STRING, String.raw`'[^'\n]*'?`),
      rule(TOKEN.KEY, String.raw`(?<=^[ \t]*)[\w.\-"']+(?=[ \t]*=)`, "m"), NUM],
    literals: words("true false inf nan"),
  },
  json: {
    rules: [LINE_SLASH, BLOCK_C, rule(TOKEN.KEY, String.raw`"(?:\\.|[^"\\\n])*"(?=\s*:)`), DQ, NUM],
    literals: words("true false null"),
  },
  css: {
    rules: [BLOCK_C, DQ, SQ, rule(TOKEN.META, String.raw`@[\w-]+`), rule(TOKEN.KEY, String.raw`--?[A-Za-z][\w-]*(?=\s*:(?!:))`),
      rule(TOKEN.NUMBER, String.raw`#[\da-fA-F]{3,8}\b`), rule(TOKEN.NUMBER, String.raw`-?\b\d*\.?\d+(?:%|[a-zA-Z]+)?`)],
    keywords: words("important inherit initial unset none auto"),
  },
  html: {
    rules: [rule(TOKEN.COMMENT, String.raw`<!--[\s\S]*?(?:-->|$(?![\s\S]))`), rule(TOKEN.META, String.raw`<![^>\n]*>?|<\?[\s\S]*?\?>`),
      rule(TOKEN.TAG, String.raw`</?[A-Za-z][\w:.-]*|/?>`), rule(TOKEN.KEY, String.raw`(?<=\s)[A-Za-z_:@][\w:.-]*(?==)`), DQ, SQ,
      rule(TOKEN.META, String.raw`&[#\w]+;`)],
  },
  sql: {
    rules: [rule(TOKEN.COMMENT, String.raw`--[^\n]*`), BLOCK_C, SQ, DQ, NUM],
    keywords: words("select from where and or not insert into values update set delete create table index view drop alter add column primary key foreign references join inner left right outer full on as group by order having limit offset union all distinct case when then else end is in like between exists returning with default unique check constraint begin commit rollback transaction integer text real blob varchar boolean if replace trigger"),
    literals: words("true false null"),
    ignoreCase: true,
  },
  markdown: {
    rules: [rule(TOKEN.STRING, String.raw`^[ \t]*(\x60{3,}|~{3,})[^\n]*\n[\s\S]*?(?:^[ \t]*\1[ \t]*$|$(?![\s\S]))`, "m"),
      rule(TOKEN.HEADING, String.raw`^#{1,6}[ \t][^\n]*`, "m"), rule(TOKEN.STRING, String.raw`\x60[^\x60\n]+\x60`),
      rule(TOKEN.META, String.raw`^[ \t]*(?:[-*+]|\d+[.)])(?=[ \t])|^>[^\n]*`, "m"), rule(TOKEN.KEY, String.raw`\[[^\]\n]*\]\([^)\n]*\)`),
      rule(TOKEN.KEYWORD, String.raw`\*\*[^*\n]+\*\*|__[^_\n]+__`), rule(TOKEN.COMMENT, String.raw`<!--[\s\S]*?(?:-->|$(?![\s\S]))`)],
  },
  diff: {
    rules: [rule(TOKEN.META, String.raw`^(?:@@|diff |index |\+\+\+ |--- )[^\n]*`, "m"), rule(TOKEN.ADDED, String.raw`^\+[^\n]*`, "m"),
      rule(TOKEN.REMOVED, String.raw`^-[^\n]*`, "m")],
  },
  ini: {
    rules: [rule(TOKEN.COMMENT, String.raw`^[ \t]*[#;][^\n]*`, "m"), rule(TOKEN.META, String.raw`^[ \t]*\[[^\n\]]*\]`, "m"),
      rule(TOKEN.KEY, String.raw`(?<=^[ \t]*)[^\s=#;][^=\n]*?(?=[ \t]*=)`, "m"), DQ, SQ, NUM],
    literals: words("true false"),
  },
};

/** File extension (lower case) → language. */
const BY_EXTENSION = {
  rs: "rust",
  js: "js", mjs: "js", cjs: "js", jsx: "js", ts: "js", mts: "js", cts: "js", tsx: "js",
  py: "python", pyi: "python",
  go: "go",
  c: "c", h: "c", cc: "c", cpp: "c", cxx: "c", hpp: "c", hh: "c", m: "c",
  java: "java", kt: "java", kts: "java", swift: "java", cs: "java", scala: "java", dart: "java", groovy: "java", gradle: "java",
  sh: "shell", bash: "shell", zsh: "shell", fish: "shell", ps1: "shell",
  yml: "yaml", yaml: "yaml",
  toml: "toml",
  json: "json", jsonc: "json", json5: "json", jsonl: "json", ndjson: "json",
  css: "css", scss: "css", sass: "css", less: "css",
  html: "html", htm: "html", xml: "html", svg: "html", vue: "html", svelte: "html", xhtml: "html", plist: "html",
  sql: "sql",
  md: "markdown", markdown: "markdown", mdx: "markdown",
  diff: "diff", patch: "diff",
  ini: "ini", cfg: "ini", conf: "ini", properties: "ini", env: "ini", service: "ini",
};

/** Whole file names that say the language when the extension does not. */
const BY_NAME = {
  dockerfile: "shell", makefile: "shell", justfile: "shell", ".bashrc": "shell", ".zshrc": "shell", ".profile": "shell",
  "cargo.lock": "toml", ".gitconfig": "ini", ".editorconfig": "ini",
};

/** The language name for a path, or null when it is not one we colour. */
export function languageForPath(path) {
  const name = String(path ?? "").split(/[\\/]/).pop().toLowerCase();
  if (BY_NAME[name]) return BY_NAME[name];
  const dot = name.lastIndexOf(".");
  if (dot <= 0 && !name.startsWith(".")) return null;
  return BY_EXTENSION[name.slice(dot + 1)] ?? null;
}

const WORD = /[A-Za-z_$][\w$]*/y;

function wordType(word, lang) {
  const key = lang.ignoreCase ? word.toLowerCase() : word;
  if (lang.keywords?.has(key)) return TOKEN.KEYWORD;
  if (lang.literals?.has(word)) return TOKEN.LITERAL;
  if (lang.types && /^[A-Z][a-z0-9]\w*$/.test(word)) return TOKEN.TYPE;
  return null;
}

/**
 * `text` as `[{ type, text }]` in order; `type` is null for plain text. Joining every `text` gives back the input.
 * An unknown language, or text over MAX_HIGHLIGHT_CHARS, is one plain token.
 */
export function tokenize(text, language) {
  const source = String(text ?? "");
  const lang = LANGUAGES[language];
  if (!lang || source.length > MAX_HIGHLIGHT_CHARS) return source ? [{ type: null, text: source }] : [];
  const tokens = [];
  const push = (type, part) => {
    const last = tokens[tokens.length - 1];
    if (last && last.type === type) last.text += part;
    else tokens.push({ type, text: part });
  };
  let at = 0;
  outer: while (at < source.length) {
    for (const { type, re } of lang.rules) {
      re.lastIndex = at;
      const match = re.exec(source);
      if (match && match[0]) {
        push(type, match[0]);
        at += match[0].length;
        continue outer;
      }
    }
    WORD.lastIndex = at;
    const word = WORD.exec(source);
    if (word) {
      push(wordType(word[0], lang), word[0]);
      at += word[0].length;
    } else {
      push(null, source[at]);
      at += 1;
    }
  }
  return tokens;
}

/** Tokens cut at line breaks: one array of tokens per line, without the "\n" itself. */
export function tokensByLine(tokens) {
  const lines = [[]];
  for (const { type, text } of tokens) {
    const parts = text.split("\n");
    parts.forEach((part, index) => {
      if (index > 0) lines.push([]);
      if (part) lines[lines.length - 1].push({ type, text: part });
    });
  }
  return lines;
}
