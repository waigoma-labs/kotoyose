//! `KEY=VALUE` の設定ファイル (Windows の Host の `host.env`)。人がメモ帳で書いた行を残したまま、値だけを変えられる。

/// `KEY=VALUE` でない行 (1 から数える)。中身は秘密かもしれないので持たない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadLine(pub usize);

/// 書いてある順の名前と値。値の空の行は、書いていないのと同じに扱う。同じ名前が続くときは、後のものを使う。
pub fn entries(text: &str) -> Result<Vec<(&str, &str)>, BadLine> {
    let mut entries = Vec::new();
    // メモ帳は、先頭に BOM を付けて保存することがある。
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = entry(line).ok_or(BadLine(index + 1))?;
        if !value.is_empty() {
            entries.push((key, value));
        }
    }
    Ok(entries)
}

/// `key` の値だけを変えた全文。書いた行が無ければ、見本の行 (`# KEY=`) を使い、それも無ければ末尾に足す。
/// `value` に改行などの制御文字は使えない。
pub fn with_value(text: &str, key: &str, value: &str) -> String {
    let written = format!("{key}=\"{value}\"");
    let mut lines: Vec<&str> = text.split('\n').collect();
    let named = |line: &str| {
        entry(line.trim_start_matches('\u{feff}').trim()).map(|(name, _)| name) == Some(key)
    };
    let example = |line: &str| {
        line.trim_start_matches('\u{feff}')
            .trim()
            .strip_prefix('#')
            .is_some_and(named)
    };
    let found = lines
        .iter()
        .rposition(|line| named(line))
        .or_else(|| lines.iter().position(|line| example(line)));
    let end = if text.contains("\r\n") { "\r" } else { "" };
    let replaced;
    match found {
        Some(index) => {
            let line = lines[index];
            let bom = if line.starts_with('\u{feff}') {
                "\u{feff}"
            } else {
                ""
            };
            let end = if line.ends_with('\r') { "\r" } else { "" };
            replaced = format!("{bom}{written}{end}");
            lines[index] = &replaced;
        }
        None => {
            replaced = format!("{written}{end}");
            // 最後の改行の後ろ (空の行) の手前に足す。改行で終わっていなければ、改行してから足す。
            if lines.last() == Some(&"") {
                lines.insert(lines.len() - 1, &replaced);
            } else {
                lines.extend([replaced.as_str(), ""]);
            }
        }
    }
    lines.join("\n")
}

fn entry(line: &str) -> Option<(&str, &str)> {
    line.split_once('=')
        .map(|(key, value)| (key.trim(), unquoted(value.trim())))
        .filter(|(key, _)| is_name(key))
}

fn unquoted(value: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}

fn is_name(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        entries(text)
            .unwrap()
            .into_iter()
            .rfind(|(name, _)| *name == key)
            .map(|(_, value)| value)
    }

    #[test]
    fn a_bad_line_is_told_by_its_number_only() {
        assert_eq!(entries("A=1\r\n\r\nmy password"), Err(BadLine(3)));
        assert_eq!(
            entries("\u{feff}# x\r\nA = \"b\"\r\nB=\r\n"),
            Ok(vec![("A", "b")])
        );
    }

    #[test]
    fn any_value_reads_back_as_it_was_written() {
        for password in [
            "a=b #c",
            "\"quoted\"",
            "it's",
            "a\"b",
            " spaces ",
            "#hash",
            "パスワード",
            "\\n%PATH%",
        ] {
            assert_eq!(value(&with_value("", "T", password), "T"), Some(password));
        }
    }

    #[test]
    fn only_the_line_of_the_name_changes() {
        // 見本の行を使う。
        assert_eq!(
            with_value("PORT=1\r\n# About T.\r\n# T=\r\n\r\n# H=0\r\n", "T", "x"),
            "PORT=1\r\n# About T.\r\nT=\"x\"\r\n\r\n# H=0\r\n"
        );
        // 書いた行があれば、見本ではなくそちら。効いている最後の行を変える。
        assert_eq!(
            with_value("# T=\nT=1\nT=2\nA=3\n", "T", "x"),
            "# T=\nT=1\nT=\"x\"\nA=3\n"
        );
        // どちらも無ければ末尾。
        assert_eq!(with_value("A=1\r\n", "T", "x"), "A=1\r\nT=\"x\"\r\n");
        assert_eq!(with_value("A=1", "T", "x"), "A=1\nT=\"x\"\n");
        assert_eq!(
            with_value("\u{feff}T=1\r\n", "T", "x"),
            "\u{feff}T=\"x\"\r\n"
        );
    }

    #[test]
    fn a_later_empty_line_cannot_hide_the_new_value() {
        assert_eq!(value(&with_value("T=1\nT=\n", "T", "x"), "T"), Some("x"));
    }
}
