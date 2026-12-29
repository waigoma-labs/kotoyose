// The texts a Console source looks up a translation for: t("…"), t`…${…}…` (as "…{0}…") and counted(n, "one", "many").
const START = /(?<![\w$.])(?:t(?=[`(])|counted\()/g;

/** Reads the template that starts at `at` (a backtick): its key and where it ends. */
function template(source, at) {
  let key = "";
  let values = 0;
  let index = at + 1;
  while (source[index] !== "`") {
    if (source[index] === "\\") {
      key += JSON.parse(`"${source[index + 1] === "`" || source[index + 1] === "$" ? source[index + 1] : `\\${source[index + 1]}`}"`);
      index += 2;
    } else if (source.startsWith("${", index)) {
      key += `{${values}}`;
      values += 1;
      index = expression(source, index + 2) + 1;
    } else {
      key += source[index];
      index += 1;
    }
  }
  return { key, end: index };
}

/** The end (its closing brace) of a template's `${…}` whose inside starts at `at`. */
function expression(source, at) {
  let depth = 0;
  for (let index = at; ; index += 1) {
    const char = source[index];
    if (char === "`") index = template(source, index).end;
    else if (char === '"') index = /"(?:[^"\\]|\\.)*"/y.exec(source.slice(index))[0].length + index - 1;
    else if (char === "{") depth += 1;
    else if (char === "}") {
      if (depth === 0) return index;
      depth -= 1;
    }
  }
}

export function translatedTexts(source) {
  const texts = [];
  for (const { 0: call, index } of source.matchAll(START)) {
    const at = index + call.length;
    if (call === "counted(") {
      const words = /^[^"`;]*"([a-zA-Z ]+)"(?:, "([a-zA-Z ]+)")?/.exec(source.slice(at));
      if (words) texts.push(`{0} ${words[2] ?? `${words[1]}s`}`);
    } else if (source[at] === "`") texts.push(template(source, at).key);
    else {
      const literal = /^\(("(?:[^"\\]|\\.)*")/.exec(source.slice(at));
      if (literal) texts.push(JSON.parse(literal[1]));
    }
  }
  return texts;
}
