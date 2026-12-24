//! Child の更新で新しい版が入ったことの確かめ方と、再起動の判断。OS に依らない部分だけを置く
//! (レジストリは `registry`、窓と起動は `app`)。
//!
//! 流れ: `app` が [`CHECK_EVERY`] ごとに記録を読んで [`Watch`] に渡す → 新しい版が確定したら Console のページに
//! `kotoyose:update` で知らせ、窓が前面に無ければ番号つきで尋ねる ([`Asks`]) → 失うものが無いと答えが返れば、
//! [`Restart`] の引数を付けて起動 exe を開いて終わる。

use std::{
    ffi::OsString,
    path::Path,
    time::{Duration, Instant},
};

use crate::{console_url::ConsoleUrl, launch};

/// 記録を読む間隔 (ページに尋ねる間隔でもある)。
pub const CHECK_EVERY: Duration = Duration::from_secs(15);
/// 更新で起動した新しい方が、前のプロセスの終了を待つ上限。
pub const PREVIOUS_EXIT_LIMIT: Duration = Duration::from_secs(15);
/// 尋ねてから答えを使ってよい時間。過ぎた答えは、いまの画面のものとは言えない。
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// 引き継ぐページの URL の長さの上限。
const MAX_PAGE_URL: usize = 2048;

const AFTER_UPDATE: &str = "--after-update";
const QUIET: &str = "--quiet";
const MINIMIZED: &str = "--minimized";
const PAGE: &str = "--page=";

/// 本体の exe が入っている版のフォルダ名 (`<root>\<版>\bin\<exe>` の `<版>`)。
pub fn own_folder(app: &Path) -> Option<&str> {
    let bin = app.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    bin.parent()?.file_name()?.to_str()
}

/// 記録 `recorded` が自分と違う版を指し、その本体が実在すれば、その版のフォルダ名。
pub fn newer(
    root: &Path,
    own: &str,
    recorded: Option<&str>,
    is_file: impl Fn(&Path) -> bool,
) -> Option<String> {
    // Windows のフォルダ名は大文字と小文字を区別しない。
    let folder = recorded.filter(|folder| !folder.eq_ignore_ascii_case(own))?;
    launch::installed_app(root, folder).filter(|app| is_file(app))?;
    Some(folder.to_owned())
}

/// 読んだ値が 2 回続いたときだけ確定する。インストールの途中や巻き戻しの値を拾わないため。
#[derive(Debug, Default)]
pub struct Watch {
    seen: Option<String>,
    ready: Option<String>,
}

impl Watch {
    /// [`newer`] の結果を渡す。確定した値が変わったら true (取り下げられて無くなった場合も含む)。
    pub fn observe(&mut self, found: Option<String>) -> bool {
        let twice = self.seen == found;
        self.seen.clone_from(&found);
        if !twice || self.ready == found {
            return false;
        }
        self.ready = found;
        true
    }

    /// 確定した新しい版。
    pub fn ready(&self) -> Option<&str> {
        self.ready.as_deref()
    }
}

/// 自動の再起動は、同じ版へは 1 回だけ。起動し直しても古い版のままのとき、繰り返さない。
pub fn not_yet_tried(ready: &str, tried: Option<&str>) -> bool {
    !tried.is_some_and(|tried| tried.eq_ignore_ascii_case(ready))
}

/// ページへの問い合わせの番号。最後に尋ねた番号への、早い答えを 1 回だけ使う。
#[derive(Debug, Default)]
pub struct Asks {
    serial: u64,
    open: Option<Instant>,
}

impl Asks {
    pub fn ask(&mut self, now: Instant) -> u64 {
        self.serial += 1;
        self.open = Some(now);
        self.serial
    }

    pub fn answer(&mut self, check: u64, now: Instant) -> bool {
        check == self.serial
            && self
                .open
                .take()
                .is_some_and(|asked| now.saturating_duration_since(asked) <= ANSWER_WITHIN)
    }
}

/// 更新で起動し直すときに、新しい方へ引数で渡すもの。起動 exe はそのまま本体に渡す。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restart {
    /// 自動の再起動。前面を奪わない。
    pub quiet: bool,
    pub minimized: bool,
    /// 再起動の前に見ていた Console のページ。
    pub page: Option<String>,
}

impl Restart {
    pub fn args(&self) -> Vec<String> {
        let mut args = vec![AFTER_UPDATE.to_owned()];
        if self.quiet {
            args.push(QUIET.to_owned());
        }
        if self.minimized {
            args.push(MINIMIZED.to_owned());
        }
        if let Some(page) = &self.page {
            args.push(format!("{PAGE}{page}"));
        }
        args
    }

    /// 更新による起動でなければ `None` (ほかの引数は読まない)。
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Self> {
        let args: Vec<String> = args
            .into_iter()
            .filter_map(|arg| arg.into_string().ok())
            .collect();
        if !args.iter().any(|arg| arg == AFTER_UPDATE) {
            return None;
        }
        Some(Self {
            quiet: args.iter().any(|arg| arg == QUIET),
            minimized: args.iter().any(|arg| arg == MINIMIZED),
            page: args
                .iter()
                .find_map(|arg| arg.strip_prefix(PAGE))
                .map(str::to_owned),
        })
    }

    /// 引き継いだページが、設定済みの Console の `/admin` の中ならその URL。
    pub fn page_on(&self, console: &ConsoleUrl) -> Option<&str> {
        self.page
            .as_deref()
            .filter(|page| page.len() <= MAX_PAGE_URL && console.is_console_page(page))
    }
}

/// `attempt` が値を返すまで、`every` ごとに `limit` まで繰り返す。`limit` が 0 なら 1 回だけ。
pub fn wait_for<T>(
    limit: Duration,
    every: Duration,
    mut attempt: impl FnMut() -> Option<T>,
    mut pause: impl FnMut(Duration),
) -> Option<T> {
    let mut waited = Duration::ZERO;
    loop {
        if let Some(value) = attempt() {
            return Some(value);
        }
        if waited >= limit {
            return None;
        }
        pause(every);
        waited += every;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn found(value: &str) -> Option<String> {
        Some(value.to_owned())
    }

    #[test]
    fn the_own_folder_is_the_version_folder_above_bin() {
        assert_eq!(
            own_folder(Path::new("/root/2.6.0-0123abc/bin/kotoyose-desktop.exe")),
            Some("2.6.0-0123abc")
        );
        for other in [
            "/target/release/kotoyose-desktop.exe",
            "kotoyose-desktop.exe",
        ] {
            assert_eq!(own_folder(Path::new(other)), None, "{other}");
        }
    }

    #[test]
    fn only_another_recorded_version_with_its_app_counts_as_newer() {
        let root = Path::new("/root");
        let app = PathBuf::from("/root/2.7.0-AB/bin/kotoyose-desktop.exe");
        let present = |path: &Path| path == app;
        let newer = |recorded| newer(root, "2.6.0-ab", recorded, present);
        assert_eq!(newer(Some("2.7.0-AB")), found("2.7.0-AB"));
        // 記録が無い、自分と同じ版 (大文字と小文字は区別しない)、本体が無い版、壊れた記録。
        for recorded in [
            None,
            Some("2.6.0-ab"),
            Some("2.6.0-AB"),
            Some("2.8.0"),
            Some("../2.7.0-AB"),
        ] {
            assert_eq!(newer(recorded), None, "{recorded:?}");
        }
    }

    #[test]
    fn a_version_is_ready_only_after_it_is_read_twice_in_a_row() {
        let mut watch = Watch::default();
        assert!(!watch.observe(None) && watch.ready().is_none());
        // 1 回だけの値 (インストールの途中で、巻き戻された) は拾わない。
        assert!(!watch.observe(found("2.7.0")));
        assert!(!watch.observe(None));
        assert!(!watch.observe(found("2.7.0")));
        assert!(watch.observe(found("2.7.0")));
        assert_eq!(watch.ready(), Some("2.7.0"));
        assert!(!watch.observe(found("2.7.0")), "told once");
        // 別の版も 2 回で替わる。
        assert!(!watch.observe(found("2.8.0")));
        assert_eq!(watch.ready(), Some("2.7.0"));
        assert!(watch.observe(found("2.8.0")));
        assert_eq!(watch.ready(), Some("2.8.0"));
        // 巻き戻しも 2 回で取り下げる。
        assert!(!watch.observe(None));
        assert!(watch.observe(None));
        assert_eq!(watch.ready(), None);
    }

    #[test]
    fn an_automatic_restart_is_tried_once_per_version() {
        assert!(not_yet_tried("2.7.0-ab", None));
        assert!(not_yet_tried("2.7.0-ab", Some("2.6.0")));
        assert!(!not_yet_tried("2.7.0-ab", Some("2.7.0-ab")));
        assert!(!not_yet_tried("2.7.0-AB", Some("2.7.0-ab")));
    }

    #[test]
    fn only_a_prompt_answer_to_the_latest_question_is_used() {
        let mut asks = Asks::default();
        let start = Instant::now();
        assert!(!asks.answer(0, start), "nothing was asked");
        let first = asks.ask(start);
        let second = asks.ask(start);
        assert!(!asks.answer(first, start), "an older question");
        assert!(asks.answer(second, start + ANSWER_WITHIN));
        assert!(!asks.answer(second, start), "used already");
        let late = asks.ask(start);
        assert!(!asks.answer(late, start + ANSWER_WITHIN + Duration::from_millis(1)));
        assert!(!asks.answer(late, start), "a late answer closes it");
    }

    #[test]
    fn the_restart_arguments_round_trip_and_need_the_update_mark() {
        let parse = |args: &[&str]| Restart::parse(args.iter().map(OsString::from));
        for restart in [
            Restart::default(),
            Restart {
                quiet: true,
                minimized: true,
                page: found("https://h.example.com/admin/ui#/chat/a%20b"),
            },
        ] {
            let args = restart.args();
            assert_eq!(
                Restart::parse(args.iter().map(OsString::from)),
                Some(restart)
            );
        }
        // ふつうの起動では、ほかの引数があっても何も引き継がない。
        assert_eq!(parse(&[]), None);
        assert_eq!(
            parse(&[
                "--setup",
                "--quiet",
                "--page=https://h.example.com/admin/ui"
            ]),
            None
        );
    }

    #[test]
    fn only_a_page_of_the_configured_console_is_opened_again() {
        let console = ConsoleUrl::parse("https://h.example.com").unwrap();
        let page_on = |page: &str| {
            let restart = Restart {
                page: found(page),
                ..Restart::default()
            };
            restart.page_on(&console).map(str::to_owned)
        };
        let chat = "https://h.example.com/admin/ui#/chat/a";
        assert_eq!(page_on(chat).as_deref(), Some(chat));
        for refused in [
            "https://evil.example.com/admin/ui",
            "https://h.example.com/v1/models",
            "http://h.example.com/admin/ui",
            "https://user@h.example.com/admin/ui",
            "http://127.0.0.1:4321/",
            "file:///C:/x",
            "javascript:alert(1)",
            "",
        ] {
            assert_eq!(page_on(refused), None, "{refused}");
        }
        let long = format!("{chat}{}", "a".repeat(MAX_PAGE_URL));
        assert_eq!(page_on(&long), None);
        assert_eq!(Restart::default().page_on(&console), None);
    }

    #[test]
    fn waiting_gives_up_after_the_limit_and_a_zero_limit_tries_once() {
        let second = Duration::from_secs(1);
        let run = |limit: u64, ready_at: u32| {
            let (mut tries, mut pauses) = (0, 0);
            let value = wait_for(
                Duration::from_secs(limit),
                second,
                || {
                    tries += 1;
                    (tries == ready_at).then_some(tries)
                },
                |_| pauses += 1,
            );
            (value, tries, pauses)
        };
        assert_eq!(run(0, 1), (Some(1), 1, 0));
        assert_eq!(run(0, 2), (None, 1, 0));
        assert_eq!(run(5, 3), (Some(3), 3, 2));
        assert_eq!(run(3, 100), (None, 4, 3));
    }
}
