//! この PC の Kotoyose Host (`host-app`) を開くための部分。Windows だけ。
//!
//! インストーラーで Host として入れた PC では、Console の URL を尋ねない。見張り役が `HKCU` に書く URL を使い、
//! 動いていなければ起動して、接続できるまで待つ。
use std::{
    net::TcpStream,
    process::Command,
    time::{Duration, Instant},
};

use url::Url;

use crate::{console_url::ConsoleUrl, registry};

/// 同じ `bin` に入る見張り役。
const HOST_FILE: &str = "kotoyose-host.exe";
/// 見張り役が付ける引数: 前に入れた URL ではなく、この PC の Host を開く。
pub const FOLLOW: &str = "--host";
const START_LIMIT: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_millis(250);

pub fn is_installed() -> bool {
    registry::is_host()
}

/// 記録された URL。初めて動く前は無い。
pub fn url() -> Option<ConsoleUrl> {
    ConsoleUrl::parse(&registry::host_url()?).ok()
}

/// すぐに接続できるなら、その URL。
pub fn ready() -> Option<ConsoleUrl> {
    let console = url()?;
    let addresses = Url::parse(&console.origin())
        .ok()?
        .socket_addrs(|| None)
        .ok()?;
    addresses
        .iter()
        .any(|address| TcpStream::connect_timeout(address, Duration::from_millis(500)).is_ok())
        .then_some(console)
}

/// 見張り役を起動し (動いていれば、2 つ目は何もせずに終わる)、接続できるまで待つ。窓のスレッドで呼ばない。
pub fn start_and_wait() -> Result<ConsoleUrl, String> {
    let started = std::env::current_exe()
        .map(|exe| exe.with_file_name(HOST_FILE))
        .and_then(|exe| Command::new(exe).spawn());
    let until = Instant::now() + START_LIMIT;
    while Instant::now() < until {
        if let Some(console) = ready() {
            return Ok(console);
        }
        if let Err(error) = &started {
            return Err(format!("Kotoyose could not be started: {error}"));
        }
        std::thread::sleep(RETRY);
    }
    Err(match registry::host_url() {
        // `host.env` の `HOST` に、この PC の外から届くアドレスを書いたとき。
        Some(url) if ConsoleUrl::parse(&url).is_err() => {
            format!("This app cannot open {url}. Open it in a browser.")
        }
        _ => "Kotoyose did not start. See its icon in the taskbar.".into(),
    })
}
