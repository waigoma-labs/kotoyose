//! 入口と、タスクバー右端のアイコン。
use std::{
    cell::RefCell,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command as Process, ExitCode},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use kotoyose_tray::windows::{self as shell, Inbox, Mailbox};
use tray_icon::{
    TrayIcon, TrayIconBuilder,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_YESNO,
};

use crate::{
    install::Place,
    instance::{self, Instance, QuitRequest},
    log::Log,
    registry,
    settings::{self, Settings},
    supervisor::{Command, HAND_OVER_LIMIT, Report, State, Supervisor, listening},
};

const TITLE: &str = "Kotoyose";
/// 動き始めたら (動いていれば、すぐに) Console を開く。
pub const OPEN: &str = "--open";
/// 更新で前の版から代わる。前のものがロックを放すまで待つ。
pub const AFTER_UPDATE: &str = "--after-update";
/// デスクトップアプリに、この PC の Host を開かせる (`desktop-app/src/app.rs`)。
const DESKTOP_HOST: &str = "--host";
/// 動いている方の準備を待って開く、2 つ目の起動が待つ長さ。
const OPEN_LIMIT: Duration = Duration::from_secs(60);

pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(home) = kotoyose_runtime::home::state_dir() else {
        error("Kotoyose could not find its data folder (LOCALAPPDATA is not set).");
        return ExitCode::FAILURE;
    };
    let has = |name: &str| args.iter().any(|arg| arg == name);
    // `setup.nsi` が使う。0 は動いていない、1 は動いている、2 は確かめられない。
    let answer = |running: std::io::Result<bool>| match running {
        Ok(running) => ExitCode::from(u8::from(running)),
        Err(_) => ExitCode::from(2),
    };
    match args.first().map(String::as_str) {
        Some("status") => return answer(instance::is_running(&home)),
        Some("quit") => return answer(instance::quit(&home).map(|stopped| !stopped)),
        _ => {}
    }
    match run(&home, has(OPEN), has(AFTER_UPDATE)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            Log::new(home.join("logs")).note(&format!("{problem:#}"));
            error(&format!("Kotoyose could not start.\n\n{problem:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run(home: &Path, open: bool, after_update: bool) -> Result<()> {
    let limit = if after_update {
        HAND_OVER_LIMIT
    } else {
        Duration::ZERO
    };
    let exe = std::env::current_exe()?;
    let place = Place::of(&exe);
    let Some(instance) =
        Instance::acquire_within(home, limit).context("cannot use the data folder")?
    else {
        if open {
            open_running(home, place.as_ref());
        }
        return Ok(());
    };
    let quit = QuitRequest::listen(home).context("cannot listen for a request to quit")?;
    let log = Arc::new(Log::new(home.join("logs")));
    log.note(&format!("version {}", env!("CARGO_PKG_VERSION")));

    let (mailbox, inbox) = Mailbox::new()?;
    let (commands, received) = mpsc::channel();
    std::thread::spawn({
        let commands = commands.clone();
        move || {
            if quit.wait() {
                let _ = commands.send(Command::Quit);
            }
        }
    });
    let _apartment = shell::Apartment::enter();
    // アイコンを出せなくても、Host は動かす。
    let tray = Tray::new(&exe, home, commands, mailbox.clone())
        .inspect_err(|error| log.note(&format!("cannot show the taskbar icon: {error:#}")))
        .ok();
    let worker = std::thread::Builder::new()
        .name("kotoyose-supervisor".into())
        .spawn({
            let supervisor = Supervisor {
                home: home.to_owned(),
                place,
                log,
                commands: received,
                report: {
                    let mailbox = mailbox.clone();
                    Box::new(move |report| mailbox.post(Event::Report(report)))
                },
                open,
                instance: Some(instance),
            };
            move || {
                let _wake = Finished(mailbox);
                supervisor.run();
            }
        })?;
    if let Some(tray) = &tray {
        tray.pump(&inbox)?;
    }
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("the supervisor stopped unexpectedly"))
}

/// デスクトップアプリがあれば窓で、無ければブラウザで開く。デスクトップアプリは、この PC の中でない `http` の
/// アドレス (`HOST` にネットワークのアドレスを書いたとき) を開かない (`desktop-app/src/console_url.rs`)。
pub fn open_console(place: Option<&Place>, settings: &Settings) -> Result<(), String> {
    let url = settings.url();
    if settings.is_loopback()
        && let Some(desktop) = place.and_then(Place::desktop)
    {
        match Process::new(desktop).arg(DESKTOP_HOST).spawn() {
            Ok(_) => return Ok(()),
            Err(error) => return Err(format!("Could not open the Desktop app: {error}")),
        }
    }
    shell::shell_open(OsStr::new(&format!("{url}/admin/ui"))).map_err(|code| {
        format!("Could not open the browser (Windows error {code}). Open {url}/admin/ui yourself.")
    })
}

/// もう動いているので、Console だけを開く。
fn open_running(home: &Path, place: Option<&Place>) {
    let until = Instant::now() + OPEN_LIMIT;
    let result = loop {
        match Settings::load(&home.join(settings::FILE_NAME)) {
            Err(reason) => break Err(reason),
            Ok(settings) if listening(&settings) => break open_console(place, &settings),
            Ok(_) if Instant::now() >= until => {
                break Err(
                    "Kotoyose did not answer. Open the logs from its icon in the taskbar.".into(),
                );
            }
            Ok(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    };
    if let Err(reason) = result {
        error(&format!("Could not open Kotoyose.\n\n{reason}"));
    }
}

fn error(message: &str) {
    shell::dialog(TITLE, message, MB_OK | MB_ICONERROR);
}

enum Event {
    Report(Report),
    Menu(Item),
    Finished,
}

#[derive(Clone, Copy)]
enum Item {
    Open,
    SignIn,
    Settings,
    Logs,
    Restart,
    Exit,
}

struct Finished(Mailbox<Event>);

impl Drop for Finished {
    fn drop(&mut self) {
        self.0.post(Event::Finished);
    }
}

struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    sign_in: CheckMenuItem,
    exe: PathBuf,
    home: PathBuf,
    commands: mpsc::Sender<Command>,
    /// 動いていない理由。
    failure: RefCell<Option<String>>,
    /// 確かめのダイアログを出している間。
    asking: Arc<AtomicBool>,
}

impl Tray {
    fn new(
        exe: &Path,
        home: &Path,
        commands: mpsc::Sender<Command>,
        mailbox: Mailbox<Event>,
    ) -> Result<Self> {
        let menu = Menu::new();
        let open = MenuItem::new("Open Kotoyose", true, None);
        let status = MenuItem::new("Starting…", false, None);
        let sign_in = CheckMenuItem::new(
            "Start at sign-in",
            true,
            registry::starts_at_sign_in(),
            None,
        );
        let settings = MenuItem::new("Edit host.env", true, None);
        let logs = MenuItem::new("Open logs", true, None);
        let restart = MenuItem::new("Restart", true, None);
        let exit = MenuItem::new("Exit", true, None);
        menu.append_items(&[
            &open,
            &status,
            &PredefinedMenuItem::separator(),
            &sign_in,
            &settings,
            &logs,
            &PredefinedMenuItem::separator(),
            &restart,
            &exit,
        ])?;
        let items = [
            (open.id().clone(), Item::Open),
            (sign_in.id().clone(), Item::SignIn),
            (settings.id().clone(), Item::Settings),
            (logs.id().clone(), Item::Logs),
            (restart.id().clone(), Item::Restart),
            (exit.id().clone(), Item::Exit),
        ];
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some((_, item)) = items.iter().find(|(id, _)| *id == event.id) {
                mailbox.post(Event::Menu(*item));
            }
        }));
        let icon = TrayIconBuilder::new()
            .with_tooltip(TITLE)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(true)
            .with_icon(shell::symbol(dot(&State::Starting))?)
            .build()?;
        Ok(Self {
            icon,
            status,
            sign_in,
            exe: exe.to_owned(),
            home: home.to_owned(),
            commands,
            failure: RefCell::default(),
            asking: Arc::default(),
        })
    }

    fn pump(&self, inbox: &Inbox<Event>) -> Result<()> {
        inbox
            .pump(|event| {
                match event {
                    Event::Report(Report::State(state)) => self.show(&state),
                    Event::Report(Report::CouldNotOpen(reason)) => {
                        let logs = self.home.join("logs");
                        spawn_error(format!(
                            "Could not open Kotoyose.\n\n{reason}\n\nLogs: {}",
                            logs.display()
                        ));
                    }
                    Event::Menu(item) => self.chosen(item),
                    Event::Finished => return false,
                }
                true
            })
            .context("cannot receive taskbar events")
    }

    fn show(&self, state: &State) {
        // 試し直している間も、動き始めるまでは前の理由を残す。
        match state {
            State::Failed(reason) => *self.failure.borrow_mut() = Some(reason.clone()),
            State::Running(_) => *self.failure.borrow_mut() = None,
            State::Starting | State::Stopping => {}
        }
        let text = match state {
            State::Starting => "Starting…".to_owned(),
            State::Running(url) => format!("Running at {url}"),
            State::Stopping => "Stopping…".to_owned(),
            State::Failed(reason) => reason.clone(),
        };
        let _ = self.icon.set_tooltip(Some(format!("{TITLE}\n{text}")));
        // メニューの `&` は下線の印になる。
        self.status.set_text(text.replace('&', "&&"));
        if let Ok(symbol) = shell::symbol(dot(state)) {
            let _ = self.icon.set_icon(Some(symbol));
        }
    }

    fn chosen(&self, item: Item) {
        match item {
            Item::Open => {
                if let Some(reason) = self.failure.borrow().as_ref() {
                    return spawn_error(format!("Kotoyose is not running.\n\n{reason}"));
                }
                let (home, place) = (self.home.clone(), Place::of(&self.exe));
                std::thread::spawn(move || open_running(&home, place.as_ref()));
            }
            Item::SignIn => {
                let wanted = self.sign_in.is_checked();
                if let Err(error) = registry::set_start_at_sign_in(&self.exe, wanted) {
                    self.sign_in.set_checked(!wanted);
                    spawn_error(format!("Could not change start at sign-in.\n\n{error}"));
                }
            }
            Item::Settings => {
                let file = self.home.join(settings::FILE_NAME);
                // `.env` に決められたアプリは無いことが多いので、メモ帳で開く。
                if let Err(error) = Process::new("notepad.exe").arg(file).spawn() {
                    spawn_error(format!("Could not open Notepad.\n\n{error}"));
                }
            }
            Item::Logs => {
                let logs = self.home.join("logs");
                if let Err(code) = shell::shell_open(logs.as_os_str()) {
                    spawn_error(format!(
                        "Could not open the log folder (Windows error {code}).\n\n{}",
                        logs.display()
                    ));
                }
            }
            Item::Restart => {
                self.confirm("Restart Kotoyose? Running chats and commands stop.", || {
                    Command::Restart
                });
            }
            Item::Exit => {
                self.confirm("Close Kotoyose? Running chats and commands stop.", || {
                    Command::Quit
                });
            }
        }
    }

    fn confirm(&self, question: &'static str, command: fn() -> Command) {
        if self.asking.swap(true, Ordering::Relaxed) {
            return;
        }
        let (commands, asking) = (self.commands.clone(), self.asking.clone());
        std::thread::spawn(move || {
            let flags = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
            if shell::dialog(TITLE, question, flags) == IDYES {
                let _ = commands.send(command());
            }
            asking.store(false, Ordering::Relaxed);
        });
    }
}

fn spawn_error(message: String) {
    std::thread::spawn(move || error(&message));
}

/// アイコンの中央の点の色。
fn dot(state: &State) -> [u8; 4] {
    match state {
        State::Running(_) => [77, 217, 163, 255],
        State::Starting | State::Stopping => [252, 200, 91, 255],
        State::Failed(_) => [250, 120, 120, 255],
    }
}
