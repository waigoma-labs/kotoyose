// The language of the Console. The English text in the code is also the name its translation is looked up by, so
// English needs no table, and a text that is not translated yet shows in English.
//
// index.html loads the table of the chosen language (`js/lang/<language>.js`) before this program, so that `t` also
// works where a module makes its constants.

const KEY = "kotoyose.language";
export const LANGUAGES = Object.freeze([{ value: "en", label: "English" }, { value: "ja", label: "日本語" }]);

const table = globalThis.kotoyoseText ?? null;
/** The language on the screen now. */
export const language = table ? "ja" : "en";
/** For dates and lists. */
export const locale = table ? "ja-JP" : "en-US";

const KANA_OR_KANJI = "[\\u3005-\\u30ff\\u3400-\\u9fff]";
const AFTER_JAPANESE = new RegExp(`${KANA_OR_KANJI} $`);
const JAPANESE_NEXT = new RegExp(`^ ${KANA_OR_KANJI}`);
const STARTS_JAPANESE = new RegExp(`^${KANA_OR_KANJI}`);
const ENDS_JAPANESE = new RegExp(`${KANA_OR_KANJI}$`);

/**
 * Puts the values in. Japanese has a space beside Latin words and numbers only, and a value can be either: the space
 * between it and the text goes when both are Japanese ("新しい {0} を作成" with "モデル" is "新しいモデルを作成").
 */
function fill(text, values) {
  if (!table) return text.replace(/\{(\d)\}/g, (_, index) => values[index]);
  let result = "";
  let end = 0;
  let joins = false;
  const add = (part) => { result += joins && JAPANESE_NEXT.test(part) ? part.slice(1) : part; };
  for (const match of text.matchAll(/\{(\d)\}/g)) {
    const value = String(values[match[1]]);
    const before = text.slice(end, match.index);
    add(AFTER_JAPANESE.test(before) && STARTS_JAPANESE.test(value) ? before.slice(0, -1) : before);
    result += value;
    joins = ENDS_JAPANESE.test(value);
    end = match.index + match[0].length;
  }
  add(text.slice(end));
  return result;
}

/** t("Save"), or t`Saved to ${path}`, which is looked up as "Saved to {0}". A translation may leave a value out. */
export function t(text, ...values) {
  const key = typeof text === "string" ? text : text.reduce((all, part, index) => `${all}{${index - 1}}${part}`);
  const translated = table?.[key] ?? key;
  return typeof text === "string" ? translated : fill(translated, values);
}

/** The language chosen on this device, or null while it follows the browser. */
export function chosenLanguage() {
  try {
    const value = localStorage.getItem(KEY);
    return LANGUAGES.some((item) => item.value === value) ? value : null;
  } catch {
    return null;
  }
}

/** Remembers the choice on this device (null: follow the browser). It shows when the page is loaded again. */
export function chooseLanguage(value) {
  if (value) localStorage.setItem(KEY, value);
  else localStorage.removeItem(KEY);
}

/**
 * counted(3, "file", "files") is "3 files"; its translation is looked up as "{0} files" for every number.
 * A thing whose own name was translated already has no such entry: it is "プロンプト 3 個".
 * `shown` is the number as it is to be written.
 */
export function counted(value, one, many = `${one}s`, shown = value) {
  const words = table ? table[`{0} ${many}`] ?? `${one} {0} 個` : `{0} ${value === 1 ? one : many}`;
  return fill(words, [shown]);
}
