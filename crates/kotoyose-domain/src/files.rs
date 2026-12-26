//! ファイル添付の規則: どの接続へ渡してよいかと、受け取りフォルダに置くときの名前。

use crate::{Connection, DataPolicy, Driver, resolve::workspace_consent};

/// ファイルを渡せない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRefusal {
    /// 道具を持たない driver (openai) は、ファイルを読めない。
    NoFileTools,
    /// 学習に使われうる接続で、この turn の同意が無い。
    ConsentNeeded,
    /// 学習に使われうる (または扱いが不明な) 接続で、同意の仕組みが使えない。
    ConsentUnavailable,
}

impl FileRefusal {
    /// 画面と API に出す文。
    pub fn message(self) -> &'static str {
        match self {
            Self::NoFileTools => "This model cannot read files. Choose a model that runs tools.",
            Self::ConsentNeeded => {
                "This model may use your data for training. Allow folder sharing for this model to send files."
            }
            Self::ConsentUnavailable => {
                "This model may use your data for training, and this connection cannot take your consent. Choose another model to send files."
            }
        }
    }
}

/// `connection` へファイルを渡してよいかを返す。`consent` は、この turn で利用者が明示した同意
/// (`selection.allow_training_workspace`)。実行場所による制限 (`restricted`) には依存させない。
///
/// # Errors
///
/// 渡せないときは、その理由を返す。
pub fn files_allowed(connection: &Connection, consent: bool) -> Result<(), FileRefusal> {
    if connection.driver == Driver::Openai {
        return Err(FileRefusal::NoFileTools);
    }
    if connection.data_policy == DataPolicy::NoTraining {
        return Ok(());
    }
    // フォルダの共有の同意と同じ条件 (training_allowed・workspace を使う driver・API キーか bridge)。
    if !workspace_consent(connection) {
        return Err(FileRefusal::ConsentUnavailable);
    }
    if consent {
        Ok(())
    } else {
        Err(FileRefusal::ConsentNeeded)
    }
}

/// 名前の長さの上限 (UTF-16 の単位)。Windows の 260 文字の対策。
const NAME_MAX_UTF16: usize = 100;
/// 名前の長さの上限 (UTF-8 のバイト)。Linux の 1 要素の上限。日本語は 100 文字で 300 バイトになる。
const NAME_MAX_BYTES: usize = 255;
/// 切り詰めで残す拡張子の上限 (`.` を含む UTF-16 の単位)。これより長いものは拡張子とみなさない。
const EXTENSION_MAX_UTF16: usize = 16;

/// `--add-dir` 先の指示ファイルとして agent に読まれる名前。
const INSTRUCTION_FILES: [&str; 4] = ["claude.md", "claude.local.md", "agents.md", "gemini.md"];

/// 添付の名前を、受け取りフォルダにそのまま置ける 1 要素の名前にする (Linux と Windows の両方)。
///
/// 区切り・制御文字・Windows で使えない文字を除き、末尾の `.` と空白を落とす。Windows の予約名、`.` 始まり、
/// 指示ファイル名には先頭に `_` を付ける。長い名前は拡張子を残して切る。何も残らなければ `file`。
/// 同じ結果をもう一度通しても変わらない。
pub fn safe_file_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !is_dropped(*c)).collect();
    // 先に切り詰めてから予約名を調べる (切った結果が指示ファイル名になることがある)。
    let name = trim(&truncate(&trim(&cleaned)));
    if name.is_empty() {
        return "file".into();
    }
    if needs_prefix(&name) {
        return trim(&truncate(&format!("_{name}")));
    }
    name
}

fn is_dropped(c: char) -> bool {
    c.is_control()
        || matches!(c, '/' | '\\' | '"' | '<' | '>' | ':' | '|' | '?' | '*')
        // 行の区切りと、表示の向きを入れ替える文字 (本文の 1 行と、拡張子の見た目を崩す)。
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn trim(name: &str) -> String {
    name.trim_start()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned()
}

fn fits(name: &str, utf16: usize, bytes: usize) -> bool {
    name.encode_utf16().count() <= utf16 && name.len() <= bytes
}

/// `text` の先頭を、指定の長さに収まるところまで (文字の途中では切らない)。
fn prefix_within(text: &str, utf16: usize, bytes: usize) -> &str {
    let mut units = 0;
    for (start, c) in text.char_indices() {
        units += c.len_utf16();
        if units > utf16 || start + c.len_utf8() > bytes {
            return &text[..start];
        }
    }
    text
}

fn truncate(name: &str) -> String {
    if fits(name, NAME_MAX_UTF16, NAME_MAX_BYTES) {
        return name.to_owned();
    }
    let extension = name
        .rfind('.')
        .filter(|dot| *dot > 0)
        .map(|dot| &name[dot..])
        .filter(|extension| extension.encode_utf16().count() <= EXTENSION_MAX_UTF16)
        .unwrap_or("");
    let stem = &name[..name.len() - extension.len()];
    let stem = prefix_within(
        stem,
        NAME_MAX_UTF16 - extension.encode_utf16().count(),
        NAME_MAX_BYTES - extension.len(),
    );
    format!("{stem}{extension}")
}

fn needs_prefix(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with('.')
        || INSTRUCTION_FILES.contains(&lower.as_str())
        || is_windows_reserved(&lower)
}

/// Windows の予約名か。最初の `.` より前で決まる (`con.txt` も予約名)。`lower` は小文字にした名前。
fn is_windows_reserved(lower: &str) -> bool {
    let stem = lower.split('.').next().unwrap_or(lower).trim_end();
    if matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$") {
        return true;
    }
    stem.strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"))
        .is_some_and(|number| {
            let mut chars = number.chars();
            matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthConfig, Placement};

    fn connection(driver: Driver, auth: &str, data_policy: DataPolicy) -> Connection {
        let auth = match auth {
            "subscription" => AuthConfig::Subscription {
                config_dir: None,
                home: None,
            },
            "api_key" => AuthConfig::ApiKey {
                secret: Some("key".into()),
                env: None,
                base_url: None,
                keys: None,
            },
            "local_llm" => AuthConfig::LocalLlm {
                base_url: "http://127.0.0.1:1".into(),
            },
            "bridge" => AuthConfig::Bridge {
                connection: "target".into(),
                tools: None,
            },
            other => panic!("unknown auth {other}"),
        };
        Connection {
            driver,
            auth,
            on: Placement::Local,
            provider: None,
            data_policy,
            show_quota: true,
            artifacts: false,
            env: Default::default(),
        }
    }

    #[test]
    fn every_row_of_the_table_decides_as_written() {
        use DataPolicy::{NoTraining, TrainingAllowed, Unknown};
        use FileRefusal::{ConsentNeeded, ConsentUnavailable, NoFileTools};
        const TOOL_DRIVERS: [Driver; 3] = [Driver::Claude, Driver::Codex, Driver::Acp];
        const AUTHS: [&str; 4] = ["subscription", "api_key", "local_llm", "bridge"];
        for consent in [false, true] {
            for auth in AUTHS {
                for policy in [NoTraining, TrainingAllowed, Unknown] {
                    assert_eq!(
                        files_allowed(&connection(Driver::Openai, auth, policy), consent),
                        Err(NoFileTools),
                        "openai {auth} {policy:?} {consent}"
                    );
                }
                for driver in TOOL_DRIVERS {
                    let decide = |policy| files_allowed(&connection(driver, auth, policy), consent);
                    assert_eq!(decide(NoTraining), Ok(()), "{driver:?} {auth}");
                    assert_eq!(
                        decide(Unknown),
                        Err(ConsentUnavailable),
                        "{driver:?} {auth}"
                    );
                    let expected = match (auth, consent) {
                        ("api_key" | "bridge", true) => Ok(()),
                        ("api_key" | "bridge", false) => Err(ConsentNeeded),
                        _ => Err(ConsentUnavailable),
                    };
                    assert_eq!(
                        decide(TrainingAllowed),
                        expected,
                        "{driver:?} {auth} {consent}"
                    );
                }
            }
        }
    }

    #[test]
    fn separators_controls_and_windows_punctuation_are_removed() {
        for (raw, expected) in [
            ("assets.zip", "assets.zip"),
            ("素材 (最終版).mp4", "素材 (最終版).mp4"),
            ("a/b\\c.txt", "abc.txt"),
            ("../../etc/passwd", "_....etcpasswd"),
            ("a\"b<c>d:e|f?g*h", "abcdefgh"),
            ("line\nbreak\u{0}\u{7f}\u{85}.bin", "linebreak.bin"),
            ("evil\u{202e}txt.exe\u{2028}", "eviltxt.exe"),
            ("  name . . ", "name"),
            ("", "file"),
            (".", "file"),
            ("..", "file"),
            (" \t ", "file"),
            ("<>:*", "file"),
        ] {
            assert_eq!(safe_file_name(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn hidden_reserved_and_instruction_names_get_a_prefix_ignoring_case() {
        for raw in [
            ".env",
            " .bashrc",
            "CON",
            "con.txt",
            "Aux .log",
            "nul.tar.gz",
            "COM1",
            "lpt9.zip",
            "com¹",
            "CONIN$",
            "CLAUDE.md",
            "claude.MD",
            "Claude.Local.md",
            "AGENTS.md",
            "agents.md.",
            "Gemini.md ",
        ] {
            let name = safe_file_name(raw);
            assert!(name.starts_with('_'), "{raw:?} -> {name:?}");
        }
        for raw in ["console.log", "com10", "lpt.txt", "my-claude.md", "a.env"] {
            assert_eq!(safe_file_name(raw), raw);
        }
    }

    #[test]
    fn long_names_are_cut_at_both_limits_and_keep_the_extension() {
        let ascii = safe_file_name(&format!("{}.tar.gz", "a".repeat(300)));
        assert_eq!(ascii.len(), 100);
        assert!(ascii.ends_with(".gz"));
        // 日本語は UTF-16 の 100 より先に 255 バイトに当たる。
        let japanese = safe_file_name(&format!("{}.mp4", "あ".repeat(200)));
        assert!(japanese.len() <= 255, "{}", japanese.len());
        assert_eq!(japanese.chars().count(), 83 + 4);
        assert!(japanese.ends_with(".mp4"));
        // サロゲートペアは途中で切らない (UTF-16 で数える)。
        let emoji = safe_file_name(&"😀".repeat(80));
        assert!(emoji.encode_utf16().count() <= 100);
        assert!(emoji.len() <= 255);
        assert!(emoji.chars().all(|c| c == '😀'));
        // 長すぎる「拡張子」は拡張子とみなさない。
        let odd = safe_file_name(&format!("a.{}", "x".repeat(300)));
        assert_eq!(odd.len(), 100);
    }

    #[test]
    fn a_cut_cannot_produce_an_instruction_file_name() {
        let raw = format!("CLAUDE.md{}z", " ".repeat(200));
        assert_eq!(safe_file_name(&raw), "_CLAUDE.md");
    }

    #[test]
    fn normalizing_twice_changes_nothing() {
        for raw in [
            "assets.zip",
            ".env",
            "CON.txt",
            " CLAUDE.md ",
            &format!("{}.mp4", "あ".repeat(200)),
            &format!(".{}", "b".repeat(300)),
            "",
        ] {
            let once = safe_file_name(raw);
            assert_eq!(safe_file_name(&once), once, "{raw:?}");
        }
    }
}
