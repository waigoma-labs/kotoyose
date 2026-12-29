//! サーバーを動かし続けるスレッド。
use std::{
    fs,
    net::{TcpListener, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    process::Command as Process,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use crate::{
    app::{self, AFTER_UPDATE},
    install::{Place, SERVER_FILE},
    instance::{self, Instance},
    log::Log,
    policy::{Backoff, RESTART_CODE},
    registry,
    server::Server,
    settings::{self, Settings},
};

const POLL: Duration = Duration::from_millis(250);
/// ポートや設定が使えないとき、直ったかを見る間隔。
const RECHECK: Duration = Duration::from_secs(5);
/// 新しい版の見張り役が、ロックを取るまで待つ長さ。
pub const HAND_OVER_LIMIT: Duration = Duration::from_secs(20);
/// これだけ動いたら、前の版のフォルダを消す。
const CLEAN_UP_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Starting,
    Running(String),
    Stopping,
    /// 動いていない理由。見張り役は、間を空けて試し続ける。
    Failed(String),
}

pub enum Command {
    Restart,
    Quit,
}

/// 画面に伝えること。
pub enum Report {
    State(State),
    /// 利用者が開いたのに始められなかった。
    CouldNotOpen(String),
}

pub struct Supervisor {
    pub home: PathBuf,
    pub place: Option<Place>,
    pub log: Arc<Log>,
    pub commands: mpsc::Receiver<Command>,
    pub report: Box<dyn Fn(Report) + Send>,
    /// 動き始めたら Console を開く。
    pub open: bool,
    pub instance: Option<Instance>,
}

/// 待っている間に起きたこと。
enum Wake {
    Quit,
    Restart,
    Timeout,
}

impl Supervisor {
    pub fn run(mut self) {
        let mut backoff = Backoff::default();
        let mut refused: Option<PathBuf> = None;
        loop {
            // 更新が入っていたら、新しい版の見張り役に代わる。
            if let Some(next) = self.successor()
                && refused.as_ref() != Some(&next)
            {
                if self.hand_over(&next) {
                    return;
                }
                refused = Some(next);
            }
            self.state(State::Starting);
            let (settings, server) = match self.start() {
                Ok(started) => started,
                Err(reason) => {
                    self.failed(reason);
                    match self.wait(RECHECK) {
                        Wake::Quit => return,
                        Wake::Restart | Wake::Timeout => continue,
                    }
                }
            };
            let Some((code, ran)) = self.watch(&settings, server, &mut backoff) else {
                return;
            };
            let wait = backoff.after(code, ran);
            if code == Some(RESTART_CODE) {
                self.log.note("restarting as requested");
                continue;
            }
            let code = code.map_or("unknown".to_owned(), |code| code.to_string());
            self.failed(format!("Kotoyose stopped (exit code {code})."));
            match self.wait(wait) {
                Wake::Quit => return,
                Wake::Restart => backoff.reset(),
                Wake::Timeout => {}
            }
        }
    }

    fn state(&self, state: State) {
        (self.report)(Report::State(state));
    }

    fn failed(&mut self, reason: String) {
        self.log.note(&reason);
        if std::mem::take(&mut self.open) {
            (self.report)(Report::CouldNotOpen(reason.clone()));
        }
        self.state(State::Failed(reason));
    }

    fn wait(&self, limit: Duration) -> Wake {
        match self.commands.recv_timeout(limit) {
            Ok(Command::Restart) => Wake::Restart,
            Err(mpsc::RecvTimeoutError::Timeout) => Wake::Timeout,
            Ok(Command::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => Wake::Quit,
        }
    }

    fn start(&self) -> Result<(Settings, Server), String> {
        let file = self.home.join(settings::FILE_NAME);
        let settings = Settings::load(&file)?;
        TcpListener::bind((settings.host.trim_matches(['[', ']']), settings.port)).map_err(
            |error| {
                self.log.note(&format!("cannot listen on port {}: {error}", settings.port));
                format!(
                    "Port {} cannot be used. Another program may have it. Change PORT in {}, then choose Restart.",
                    settings.port,
                    settings::FILE_NAME
                )
            },
        )?;
        let work = self.home.join("work");
        fs::create_dir_all(&work).map_err(|error| format!("Could not create a folder: {error}"))?;
        let exe = std::env::current_exe()
            .map_err(|error| error.to_string())?
            .with_file_name(SERVER_FILE);
        let server = Server::start(
            &exe,
            &work,
            &file,
            &settings,
            self.place.is_some(),
            self.log.clone(),
        )
        .map_err(|error| format!("Could not start {SERVER_FILE}: {error}"))?;
        self.log.note(&format!("started {}", exe.display()));
        Ok((settings, server))
    }

    /// サーバーが自分から終わるまで見る。終了コードと動いていた長さを返す。終了を頼まれたら、止めて `None`。
    fn watch(
        &mut self,
        settings: &Settings,
        mut server: Server,
        backoff: &mut Backoff,
    ) -> Option<(Option<i32>, Duration)> {
        let mut ready = false;
        let mut cleaned = self.place.is_none();
        loop {
            match self.wait(POLL) {
                Wake::Timeout => {}
                wake => {
                    self.state(State::Stopping);
                    let ran = server.ran();
                    server.stop();
                    self.log.note("stopped");
                    if matches!(wake, Wake::Quit) {
                        return None;
                    }
                    backoff.reset();
                    return Some((Some(RESTART_CODE), ran));
                }
            }
            match server.exited() {
                Ok(None) => {}
                Ok(Some(code)) => return Some((code, server.ran())),
                Err(error) => self.log.note(&format!("cannot watch the server: {error}")),
            }
            if !ready && listening(settings) {
                ready = true;
                self.ready(settings);
            }
            if ready && !cleaned && server.ran() >= CLEAN_UP_AFTER {
                cleaned = true;
                self.clean_up();
            }
        }
    }

    fn ready(&mut self, settings: &Settings) {
        let url = settings.url();
        if self.place.is_some()
            && let Err(error) = registry::publish_url(&url)
        {
            self.log
                .note(&format!("cannot record the address: {error}"));
        }
        self.state(State::Running(url.clone()));
        if std::mem::take(&mut self.open)
            && let Err(error) = app::open_console(self.place.as_ref(), settings)
        {
            (self.report)(Report::CouldNotOpen(error));
        }
    }

    fn successor(&self) -> Option<PathBuf> {
        self.place
            .as_ref()?
            .successor(registry::installed_folder().as_deref())
    }

    fn clean_up(&self) {
        // 記録が自分を指していないときは、更新の途中。
        if let Some(place) = &self.place
            && registry::installed_folder()
                .is_some_and(|folder| folder.eq_ignore_ascii_case(&place.folder))
        {
            match place.remove_others() {
                Ok(removed) if removed.is_empty() => {}
                Ok(removed) => self
                    .log
                    .note(&format!("removed old versions: {}", removed.join(", "))),
                Err(error) => self
                    .log
                    .note(&format!("cannot remove old versions: {error}")),
            }
        }
    }

    /// ロックを放して `next` を起動し、代わったのを確かめる。だめなら自分が続ける (`false`)。
    fn hand_over(&mut self, next: &Path) -> bool {
        self.log
            .note(&format!("handing over to {}", next.display()));
        self.instance = None;
        let mut command = Process::new(next);
        command.arg(AFTER_UPDATE);
        if self.open {
            command.arg(app::OPEN);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.log
                    .note(&format!("cannot start the new version: {error}"));
                return !self.take_back();
            }
        };
        let until = Instant::now() + HAND_OVER_LIMIT;
        while Instant::now() < until {
            if instance::is_running(&self.home).unwrap_or(false) {
                return true;
            }
            if !matches!(child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(POLL);
        }
        let _ = child.kill();
        let _ = child.wait();
        self.log
            .note("the new version did not start; keeping this one");
        !self.take_back()
    }

    /// 放したロックを取り直す。取れないなら別のものが動いているので、自分は終わる。
    fn take_back(&mut self) -> bool {
        self.instance = Instance::acquire(&self.home).unwrap_or_else(|error| {
            self.log
                .note(&format!("cannot take the lock back: {error}"));
            None
        });
        self.instance.is_some()
    }
}

/// サーバーが接続を受けるか。
pub fn listening(settings: &Settings) -> bool {
    (
        settings.local_host().trim_matches(['[', ']']),
        settings.port,
    )
        .to_socket_addrs()
        .is_ok_and(|mut addresses| {
            addresses.any(|address| {
                TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
            })
        })
}
