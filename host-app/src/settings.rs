//! `host.env` (`KEY=VALUE`)。Linux の `~/.config/kotoyose/env` と同じ役目で、サーバーに環境変数として渡す。
use std::{fs, io, net::TcpListener, path::Path};

pub const FILE_NAME: &str = "host.env";
pub const DEFAULT_PORT: u16 = 8000;
/// 初回に [`DEFAULT_PORT`] が使われているとき、ここまでの番号から空きを探す。
const LAST_PORT: u16 = 8099;
const LOOPBACK: &str = "127.0.0.1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    /// `HOST` と `PORT` のほかに渡すもの。
    pub extra: Vec<(String, String)>,
}

impl Settings {
    /// 値の空の行は、書いていないのと同じに扱う。
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut settings = Self {
            host: LOOPBACK.into(),
            port: DEFAULT_PORT,
            extra: Vec::new(),
        };
        // メモ帳は、先頭に BOM を付けて保存することがある。
        for (number, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .map(|(key, value)| (key.trim(), unquoted(value.trim())))
                .filter(|(key, _)| is_name(key))
                .ok_or_else(|| format!("Line {} of {FILE_NAME} is not KEY=VALUE.", number + 1))?;
            match key {
                _ if value.is_empty() => {}
                "HOST" => settings.host = value.into(),
                "PORT" => {
                    settings.port =
                        value
                            .parse()
                            .ok()
                            .filter(|port| *port != 0)
                            .ok_or_else(|| {
                                format!("PORT in {FILE_NAME} must be a number from 1 to 65535.")
                            })?;
                }
                _ => {
                    settings.extra.retain(|(name, _)| name != key);
                    settings.extra.push((key.into(), value.into()));
                }
            }
        }
        Ok(settings)
    }

    /// `path` を読む。無ければ、使えるポートを選んで見本を書く。
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let port = first_free(DEFAULT_PORT, port_is_free);
                fs::write(path, template(port))
                    .map_err(|error| format!("Could not write {FILE_NAME}: {error}"))?;
                Ok(Self {
                    host: LOOPBACK.into(),
                    port,
                    extra: Vec::new(),
                })
            }
            Err(error) => Err(format!("Could not read {FILE_NAME}: {error}")),
        }
    }

    /// この PC から開くときのアドレス。
    pub fn local_host(&self) -> &str {
        match self.host.as_str() {
            "0.0.0.0" | "::" | "[::]" | "localhost" => LOOPBACK,
            host => host,
        }
    }

    /// Console の URL (`/admin/ui` の前まで)。
    pub fn url(&self) -> String {
        let host = self.local_host();
        if host.contains(':') && !host.starts_with('[') {
            format!("http://[{host}]:{}", self.port)
        } else {
            format!("http://{host}:{}", self.port)
        }
    }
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

pub fn port_is_free(port: u16) -> bool {
    TcpListener::bind((LOOPBACK, port)).is_ok()
}

/// 空きが無ければ `from` のまま (使用中であることは、起動のときに伝える)。
fn first_free(from: u16, free: impl Fn(u16) -> bool) -> u16 {
    (from..=LAST_PORT).find(|port| free(*port)).unwrap_or(from)
}

fn template(port: u16) -> String {
    [
        "# Settings of the Kotoyose Host. After a change, choose Restart from the Kotoyose icon in the taskbar.",
        &format!("PORT={port}"),
        "",
        "# User name and password of the Console. Needed for Secrets, and to open Kotoyose from other machines.",
        "# KOTOYOSE_BASIC_USER=admin",
        "# KOTOYOSE_TOKEN=",
        "",
        "# Listen on every network interface instead of this PC only. Needs KOTOYOSE_TOKEN.",
        "# HOST=0.0.0.0",
        "",
        "# Port for child machines (Machines > Children).",
        "# KOTOYOSE_CHILD_PORT=8443",
        "",
    ]
    .join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_file_that_notepad_saves() {
        let settings = Settings::parse(
            "\u{feff}# comment\r\nPORT = 9000\r\n\r\nHOST=0.0.0.0\r\nKOTOYOSE_TOKEN=\"a=b #c\"\r\nKOTOYOSE_CHILD_PORT=\r\n",
        )
        .unwrap();
        assert_eq!((settings.host.as_str(), settings.port), ("0.0.0.0", 9000));
        assert_eq!(
            settings.extra,
            [("KOTOYOSE_TOKEN".to_owned(), "a=b #c".to_owned())]
        );
        assert_eq!(settings.url(), "http://127.0.0.1:9000");
    }

    #[test]
    fn the_last_line_of_a_name_wins() {
        let settings = Settings::parse("A=1\nPORT=1\nA=2\nPORT=2").unwrap();
        assert_eq!(settings.port, 2);
        assert_eq!(settings.extra, [("A".to_owned(), "2".to_owned())]);
    }

    #[test]
    fn a_mistake_is_reported_and_never_shows_the_value() {
        let error = Settings::parse("PORT=8000\nmy password").unwrap_err();
        assert!(
            error.contains("Line 2") && !error.contains("password"),
            "{error}"
        );
        for port in ["0", "70000", "x"] {
            assert!(Settings::parse(&format!("PORT={port}")).is_err(), "{port}");
        }
    }

    #[test]
    fn the_url_is_one_this_pc_can_open() {
        for (host, url) in [
            ("127.0.0.1", "http://127.0.0.1:8000"),
            ("::", "http://127.0.0.1:8000"),
            ("::1", "http://[::1]:8000"),
            ("192.0.2.4", "http://192.0.2.4:8000"),
        ] {
            assert_eq!(Settings::parse(&format!("HOST={host}")).unwrap().url(), url);
        }
    }

    #[test]
    fn the_first_start_picks_a_free_port_and_keeps_it() {
        let taken = |port: u16| port != 8000 && port != 8001;
        assert_eq!(first_free(8000, taken), 8002);
        assert_eq!(first_free(8000, |_| false), 8000);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let first = Settings::load(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), first);
        assert_eq!(first.host, "127.0.0.1");
        assert!(first.extra.is_empty());
    }

    #[test]
    fn every_example_in_the_template_is_valid() {
        let text = template(8001).replace("\r\n# ", "\r\n");
        let examples: String = text
            .lines()
            .filter(|line| line.split_once('=').is_some_and(|(key, _)| is_name(key)))
            .map(|line| format!("{line}\n"))
            .collect();
        let settings = Settings::parse(&examples).unwrap();
        assert_eq!((settings.host.as_str(), settings.port), ("0.0.0.0", 8001));
        assert_eq!(settings.extra.len(), 2, "{:?}", settings.extra);
    }
}
