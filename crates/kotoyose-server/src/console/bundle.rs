//! Console の JS と CSS を、少ない数のファイルにまとめる。
//!
//! Console はビルドの道具を使わない ES モジュールで、300 近いファイルに分かれている。そのまま配ると、遅い回線では
//! ファイルごとの往復で開くまでに時間がかかる。そこで、起動のあと 1 度だけ次の 2 つにまとめる。
//!
//! - `app.js`: 最初の画面 (`js/main.js` が静的に import するもの)
//! - `pages.js`: `import("…")` で後から読むもの全部
//!
//! モジュールは依存の順に並べた関数になり、公開する名前は表 `$m` に置く。JS を何でも読めるわけではない。受け付ける
//! import / export の形は限られ、ほかの形や循環は `Err` にする (呼び出し側は、まとめる前のファイルを配る)。
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

pub(super) struct Bundle {
    pub app: String,
    pub pages: String,
}

/// `entry` から辿れるモジュールをまとめる。`read` はパスから本文を返す。
pub(super) fn bundle(entry: &str, read: impl Fn(&str) -> Option<String>) -> Result<Bundle, String> {
    let mut graph = Graph {
        read,
        modules: BTreeMap::new(),
        order: Vec::new(),
    };
    graph.visit(entry, &mut Vec::new())?;
    let app = std::mem::take(&mut graph.order);
    let mut lazy: Vec<String> = graph.lazy_targets();
    // 後から読むページが、さらに後から読むものを持つことがある。
    while let Some(path) = lazy.pop() {
        let before = graph.modules.len();
        graph.visit(&path, &mut Vec::new())?;
        if graph.modules.len() > before {
            lazy = graph.lazy_targets();
        }
    }
    let ids: BTreeMap<&str, usize> = app
        .iter()
        .chain(&graph.order)
        .enumerate()
        .map(|(id, path)| (path.as_str(), id))
        .collect();
    let render = |paths: &[String], out: &mut String| {
        for path in paths {
            graph.modules[path].render(ids[path.as_str()], &ids, out);
        }
    };
    let mut first = String::from(
        "export const $m = [];\nconst $lazy = (id) => ($m[id] ? Promise.resolve($m[id]) : import(\"./pages.js\").then(() => $m[id]));\nexport { $lazy };\n",
    );
    render(&app, &mut first);
    let mut rest = String::from("import { $m, $lazy } from \"./app.js\";\n");
    render(&graph.order, &mut rest);
    Ok(Bundle {
        app: first,
        pages: rest,
    })
}

struct Graph<R> {
    read: R,
    modules: BTreeMap<String, Module>,
    /// 依存が先に来る順。
    order: Vec<String>,
}

impl<R: Fn(&str) -> Option<String>> Graph<R> {
    fn visit(&mut self, path: &str, stack: &mut Vec<String>) -> Result<(), String> {
        if stack.iter().any(|open| open == path) {
            return Err(format!("import cycle at {path}"));
        }
        if self.modules.contains_key(path) {
            return Ok(());
        }
        let source = (self.read)(path).ok_or_else(|| format!("{path} is missing"))?;
        let module = Module::parse(path, &source).map_err(|error| format!("{path}: {error}"))?;
        stack.push(path.to_owned());
        for import in &module.imports {
            self.visit(&import.from, stack)?;
        }
        stack.pop();
        self.modules.insert(path.to_owned(), module);
        self.order.push(path.to_owned());
        Ok(())
    }

    /// `import("…")` の先のうち、まだ読んでいないもの。
    fn lazy_targets(&self) -> Vec<String> {
        let targets: BTreeSet<_> = self
            .modules
            .values()
            .flat_map(|module| &module.lazy)
            .filter(|path| !self.modules.contains_key(*path))
            .cloned()
            .collect();
        targets.into_iter().collect()
    }
}

struct Import {
    from: String,
    /// `(公開名, この中での名前)`。
    names: Vec<(String, String)>,
}

struct Module {
    imports: Vec<Import>,
    /// `(公開名, この中での名前)`。
    exports: Vec<(String, String)>,
    /// `import("…")` の先。本文には `\0<番号>\0` の印を残してある。
    lazy: Vec<String>,
    body: String,
}

impl Module {
    fn parse(path: &str, source: &str) -> Result<Self, String> {
        let mut module = Self {
            imports: Vec::new(),
            exports: Vec::new(),
            lazy: Vec::new(),
            body: String::new(),
        };
        let compact = compact_js(source)?;
        let mut rest = compact.as_str();
        // 先頭が `import` / `export` でも、文字列の中の行なら文ではない (`compact_js` が `\u{1}` で印を付ける)。
        while !rest.is_empty() {
            let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
            if line.starts_with("import ") || line.starts_with("export {") {
                let end = rest.find(';').ok_or("an import or export has no `;`")?;
                module.link(path, &rest[..end])?;
                rest = rest[end + 1..].trim_start_matches('\n');
                continue;
            }
            if let Some(declared) = line.strip_prefix("export ") {
                let name = declared_name(declared)
                    .ok_or_else(|| format!("unsupported export: {declared}"))?;
                module.exports.push((name.to_owned(), name.to_owned()));
                module.push_line(path, declared)?;
            } else {
                module.push_line(path, line)?;
            }
            rest = after;
        }
        Ok(module)
    }

    fn push_line(&mut self, path: &str, line: &str) -> Result<(), String> {
        let line = line.strip_prefix(LITERAL).unwrap_or(line);
        let mut rest = line;
        while let Some((before, after)) = rest.split_once("import(\"") {
            let (target, tail) = after
                .split_once("\")")
                .ok_or("import() needs one quoted path")?;
            let target = resolve(path, target)?;
            let _ = write!(self.body, "{before}\0{}\0", self.lazy.len());
            self.lazy.push(target);
            rest = tail;
        }
        self.body.push_str(rest);
        self.body.push('\n');
        Ok(())
    }

    /// `import { a as b } from "x"`、`import "x"`、`export { a as b }`、`export { a } from "x"`。
    fn link(&mut self, path: &str, statement: &str) -> Result<(), String> {
        let unsupported = || format!("unsupported statement: {statement}");
        let (keyword, clause) = statement.split_once(' ').ok_or_else(unsupported)?;
        let clause = clause.trim();
        let from = |text: &str| -> Result<String, String> {
            let target = text
                .trim()
                .strip_prefix('"')
                .and_then(|t| t.strip_suffix('"'));
            resolve(path, target.ok_or_else(unsupported)?)
        };
        let Some(inner) = clause.strip_prefix('{') else {
            if keyword != "import" {
                return Err(unsupported());
            }
            self.imports.push(Import {
                from: from(clause)?,
                names: Vec::new(),
            });
            return Ok(());
        };
        let (names, tail) = inner.split_once('}').ok_or_else(unsupported)?;
        let names: Vec<(String, String)> = names
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                let (outer, inner) = name.split_once(" as ").unwrap_or((name, name));
                (outer.trim().to_owned(), inner.trim().to_owned())
            })
            .collect();
        if !names.iter().all(|(a, b)| is_name(a) && is_name(b)) {
            return Err(unsupported());
        }
        let tail = tail.trim();
        match (keyword, tail.strip_prefix("from")) {
            ("import", Some(target)) => self.imports.push(Import {
                from: from(target)?,
                names,
            }),
            // `export { a as b }`: 左がこの中での名前。
            ("export", None) if tail.is_empty() => self
                .exports
                .extend(names.into_iter().map(|(local, public)| (public, local))),
            ("export", Some(target)) => {
                let from = from(target)?;
                let base = self.exports.len();
                let mut taken = Vec::new();
                for (index, (theirs, public)) in names.into_iter().enumerate() {
                    let local = format!("$r{}", base + index);
                    taken.push((theirs, local.clone()));
                    self.exports.push((public, local));
                }
                self.imports.push(Import { from, names: taken });
            }
            _ => return Err(unsupported()),
        }
        Ok(())
    }

    fn render(&self, id: usize, ids: &BTreeMap<&str, usize>, out: &mut String) {
        let _ = writeln!(out, "$m[{id}] = (() => {{");
        for import in self
            .imports
            .iter()
            .filter(|import| !import.names.is_empty())
        {
            let _ = writeln!(
                out,
                "const {{ {} }} = $m[{}];",
                pairs(&import.names),
                ids[import.from.as_str()]
            );
        }
        for (index, part) in self.body.split('\0').enumerate() {
            match index % 2 {
                0 => out.push_str(part),
                _ => {
                    let target = &self.lazy[part.parse::<usize>().expect("a lazy mark")];
                    let _ = write!(out, "$lazy({})", ids[target.as_str()]);
                }
            }
        }
        let _ = writeln!(out, "return {{ {} }};\n}})();", pairs(&self.exports));
    }
}

/// `{ 公開名: この中での名前 }`。読む側 (分割代入) と返す側 (オブジェクト) で同じ形になる。
fn pairs(names: &[(String, String)]) -> String {
    let names: Vec<_> = names
        .iter()
        .map(|(outer, inner)| {
            if outer == inner {
                outer.clone()
            } else {
                format!("{outer}: {inner}")
            }
        })
        .collect();
    names.join(", ")
}

/// `export` に続く宣言の名前。値の変わる `let` は、読む側へ写すと古くなるので受け付けない。
fn declared_name(declaration: &str) -> Option<&str> {
    let rest = [
        "async function* ",
        "async function ",
        "function* ",
        "function ",
        "class ",
        "const ",
    ]
    .iter()
    .find_map(|keyword| declaration.strip_prefix(keyword))?;
    let end = rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
    Some(&rest[..end]).filter(|name| is_name(name))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(is_name_char)
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// `from` のファイルから見た相対パスを、`assets/console` からのパスにする。
fn resolve(from: &str, target: &str) -> Result<String, String> {
    if !target.starts_with("./") && !target.starts_with("../") {
        return Err(format!("not a relative path: {target}"));
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in target.split('/') {
        match part {
            "." => {}
            ".." => {
                parts.pop().ok_or("the path leaves the Console")?;
            }
            part => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

/// 前の行から続くテンプレート文字列の中の行の印。
const LITERAL: char = '\u{1}';

/// 行全体がコメントの行・字下げ・空行を落とす。文字列・テンプレート・正規表現の中には触らない。
/// 圧縮した後の大きさの 3 割近くがコメントなので、これで回線に流す量が減る。
fn compact_js(source: &str) -> Result<String, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum In {
        /// `${` の中なら真。
        Code {
            nested: bool,
        },
        Template,
    }
    if source.contains(['\0', LITERAL]) {
        return Err("a control character in the source".into());
    }
    let bytes = source.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut stack = vec![(In::Code { nested: false }, 0usize)];
    let mut at = 0;
    // 直前の、空白とコメントを除いた位置 (正規表現と割り算の見分け)。
    let mut last: Option<usize> = None;
    let mut line_start = true;
    while at < bytes.len() {
        let byte = bytes[at];
        let (state, depth) = *stack.last().expect("a state");
        if state == In::Template {
            match byte {
                b'\\' => {
                    out.extend(&bytes[at..(at + 2).min(bytes.len())]);
                    at += 2;
                    continue;
                }
                b'`' => {
                    stack.pop();
                    last = Some(at);
                }
                b'$' if bytes.get(at + 1) == Some(&b'{') => {
                    out.extend(b"${");
                    stack.push((In::Code { nested: true }, 0));
                    last = Some(at + 1);
                    at += 2;
                    continue;
                }
                _ => {}
            }
            out.push(byte);
            if byte == b'\n' {
                out.push(LITERAL as u8);
            }
            at += 1;
            continue;
        }
        if line_start && matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
            at += 1;
            continue;
        }
        match byte {
            b'\n' => {
                out.push(byte);
                at += 1;
                line_start = true;
                continue;
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                let end = find(bytes, at, b"\n").unwrap_or(bytes.len());
                if line_start {
                    at = end;
                } else {
                    out.extend(&bytes[at..end]);
                    at = end;
                }
                continue;
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                let end = find(bytes, at + 2, b"*/").ok_or("an open comment")? + 2;
                let alone = matches!(bytes.get(end), None | Some(b'\n' | b'\r'));
                if !(line_start && alone) {
                    out.extend(&bytes[at..end]);
                    line_start = false;
                }
                at = end;
                continue;
            }
            b'"' | b'\'' => {
                let end = quoted_end(bytes, at)?;
                out.extend(&bytes[at..end]);
                at = end;
                last = Some(end - 1);
                line_start = false;
                continue;
            }
            b'/' if starts_regex(bytes, last) => {
                let end = regex_end(bytes, at)?;
                out.extend(&bytes[at..end]);
                at = end;
                last = Some(end - 1);
                line_start = false;
                continue;
            }
            b'`' => stack.push((In::Template, 0)),
            b'{' => stack.last_mut().expect("a state").1 = depth + 1,
            b'}' if depth > 0 => stack.last_mut().expect("a state").1 = depth - 1,
            b'}' if state == (In::Code { nested: true }) => {
                stack.pop();
            }
            b'}' => return Err("an unmatched }".into()),
            _ => {}
        }
        if !byte.is_ascii_whitespace() {
            last = Some(at);
        }
        out.push(byte);
        line_start = false;
        at += 1;
    }
    if stack != [(In::Code { nested: false }, 0)] {
        return Err("an open template or block".into());
    }
    String::from_utf8(out).map_err(|_| "not UTF-8".into())
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| from + at)
}

fn quoted_end(bytes: &[u8], start: usize) -> Result<usize, String> {
    let mut at = start + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'\n' => break,
            byte if byte == bytes[start] => return Ok(at + 1),
            _ => {}
        }
        at += 1;
    }
    Err("an open string".into())
}

fn regex_end(bytes: &[u8], start: usize) -> Result<usize, String> {
    let mut at = start + 1;
    let mut class = false;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'\n' => break,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return Ok(at + 1),
            _ => {}
        }
        at += 1;
    }
    Err("an open regular expression".into())
}

/// `/` が正規表現の始まりか。直前が値の終わり (名前・数・`)`・`]`・文字列) なら割り算。
fn starts_regex(bytes: &[u8], last: Option<usize>) -> bool {
    let Some(last) = last else { return true };
    let byte = bytes[last];
    if matches!(byte, b')' | b']' | b'"' | b'\'' | b'`' | b'/') {
        return false;
    }
    if !is_name_char(byte as char) {
        return true;
    }
    let start = bytes[..=last]
        .iter()
        .rposition(|b| !is_name_char(*b as char))
        .map_or(0, |at| at + 1);
    matches!(
        &bytes[start..=last],
        b"return"
            | b"typeof"
            | b"case"
            | b"in"
            | b"of"
            | b"new"
            | b"else"
            | b"do"
            | b"void"
            | b"await"
            | b"throw"
            | b"delete"
            | b"instanceof"
    )
}

/// コメント・字下げ・空行を落とした CSS。文字列の中には触らない。
pub(super) fn compact_css(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = find(bytes, at + 2, b"*/").map_or(bytes.len(), |end| end + 2);
                continue;
            }
            b'"' | b'\'' => {
                let end = quoted_end(bytes, at).unwrap_or(at + 1);
                out.extend(&bytes[at..end]);
                at = end;
                continue;
            }
            byte if byte.is_ascii_whitespace() && matches!(out.last(), None | Some(b'\n')) => {}
            byte => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;
