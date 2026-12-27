//! 窓・WebView・イベントループ。Windows だけ。実機でしか動作を確かめられない部分で、判断は `policy` / `ipc` /
//! `attention` / `config` の純粋な関数に寄せてある。

use std::{
    cell::{Cell, RefCell},
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tao::{
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::windows::{IconExtWindows, WindowExtWindows},
    window::{Icon, Window, WindowBuilder},
};
use webview2_com::{
    DownloadStartingEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, ICoreWebView2_4,
    },
    NavigationCompletedEventHandler, StateChangedEventHandler,
};
use windows_core::Interface;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

use crate::{
    attention::{Attention, Overlay},
    autostart,
    child::{self, ChildPage, OpenError},
    config::{self, Config, Persistence, Rect, WindowMemory, WindowState},
    console_url::ConsoleUrl,
    foreground, inbox,
    instance::{self, Start},
    ipc::{self, Message, Mode},
    launch, local_host, local_log, page,
    place::{self, Jobs, Outcome, Report},
    place_windows, policy, properties, registry, shell, taskbar,
    toast::{NoopNotifier, Notification, Notifier, ToastEvent},
    toast_windows::{Events, WindowsToast},
    update::{self, Asks, Restart, Watch},
};

/// 状態フォルダが決められない。
const EXIT_NO_HOME: u8 = 2;
/// 窓か WebView を作れない (WebView2 runtime が無い、など)。
const EXIT_NO_WINDOW: u8 = 3;

/// 窓の中のページから、イベントループへ渡す。
enum UserEvent {
    Ipc(Message),
    /// Console の読み込みに失敗した (`COREWEBVIEW2_WEB_ERROR_STATUS`)。
    LoadFailed(i32),
    /// ページを読み込み終えた。
    Loaded,
    /// Child の設定画面の URL を受け取った、または受け取れなかった。
    Child(Result<String, OpenError>),
    Toast(ToastEvent),
    /// ファイルの複写の進みと結果。
    Place(Report),
    /// 記録を読んだ結果 ([`update::newer`])。
    Recorded(Option<String>),
    /// この PC の Host が接続を受けるようになった、または始まらなかった。
    Host(Result<ConsoleUrl, String>),
}

pub fn run() -> ExitCode {
    let restart = Restart::parse(std::env::args_os().skip(1));
    // 更新で起動し直されたときだけ、前のプロセスが終わるのを待つ。
    let limit = match restart {
        Some(_) => update::PREVIOUS_EXIT_LIMIT,
        None => Duration::ZERO,
    };
    let first = update::wait_for(
        limit,
        Duration::from_millis(100),
        || match instance::acquire() {
            Start::First(guard) => Some(guard),
            Start::AlreadyRunning => None,
        },
        std::thread::sleep,
    );
    let Some(instance) = first else {
        instance::activate_existing();
        return ExitCode::SUCCESS;
    };
    shell::set_app_user_model_id();
    let Some(home) = config::state_home(|key| std::env::var(key).ok(), true) else {
        shell::error_box("Kotoyose could not find its state folder (LOCALAPPDATA is not set).");
        return ExitCode::from(EXIT_NO_HOME);
    };
    local_log::install_panic_hook(home.clone());
    let force_setup = std::env::args_os().skip(1).any(|arg| arg == "--setup");
    match start(&home, force_setup, instance, restart.unwrap_or_default()) {
        Ok(never) => match never {},
        Err(error) => {
            local_log::record(&home, &format!("start failed: {error}"));
            shell::error_box(&format!(
                "Kotoyose could not open its window.\n\nIt needs the Microsoft Edge WebView2 Runtime (included in Windows 11).\n\n{error}"
            ));
            ExitCode::from(EXIT_NO_WINDOW)
        }
    }
}

fn start(
    home: &Path,
    force_setup: bool,
    instance: instance::Guard,
    restarted: Restart,
) -> Result<std::convert::Infallible, Box<dyn std::error::Error>> {
    // 読めない (一時的なエラーなど) 間は保存しない。本物の設定を既定値で上書きしないため。
    let (mut config, persistence) = Config::load_or_recover(home);
    if std::env::args_os().any(|arg| arg == local_host::FOLLOW)
        && config.console_url.take().is_some()
        && persistence == Persistence::Writable
        && let Err(error) = config.save(home)
    {
        local_log::record(home, &format!("cannot save desktop.json: {error}"));
    }
    // URL を入れていない間は、この PC の Host を開く。
    let mut waiting_host = false;
    let mode = match config.console() {
        _ if force_setup => Mode::Setup,
        Some(Ok(console)) => Mode::Console(console),
        Some(Err(_)) => Mode::Setup,
        None if local_host::is_installed() => match local_host::ready() {
            Some(console) => Mode::Console(console),
            None => {
                waiting_host = true;
                Mode::Setup
            }
        },
        None => Mode::Setup,
    };
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let monitors: Vec<Rect> = event_loop
        .available_monitors()
        .map(|monitor| {
            let (position, size) = (monitor.position(), monitor.size());
            Rect {
                x: position.x,
                y: position.y,
                width: size.width,
                height: size.height,
            }
        })
        .collect();

    let mut builder = WindowBuilder::new()
        .with_title("Kotoyose")
        .with_min_inner_size(LogicalSize::new(480.0, 320.0))
        .with_inner_size(LogicalSize::new(1180.0, 820.0))
        .with_window_icon(Icon::from_resource(1, None).ok());
    let saved = config.window.map(WindowState::clamped);
    if let Some(saved) = saved {
        builder = builder.with_inner_size(PhysicalSize::new(saved.width, saved.height));
        if saved.is_visible_on(&monitors) {
            builder = builder.with_position(PhysicalPosition::new(saved.x, saved.y));
        }
        builder = builder.with_maximized(saved.maximized);
    }
    // 自動の再起動は、利用者がいま使っている窓から前面を奪わない。
    let in_front = restarted.quiet.then(foreground::current);
    let window = builder.with_focused(!restarted.quiet).build(&event_loop)?;
    instance::mark_window(window.hwnd());
    if let Some(before) = in_front {
        foreground::hand_back(window.hwnd(), before);
    }

    // インストーラーで入れた配置なら、固定の場所の起動 exe がある (開発中の build には無い)。
    let launcher: Option<PathBuf> = std::env::current_exe()
        .ok()
        .and_then(|exe| launch::launcher_for(&exe))
        .filter(|launcher| launcher.is_file());
    if let Some(launcher) = &launcher
        && let Err(error) = properties::set_relaunch(window.hwnd(), launcher)
    {
        local_log::record(home, &format!("cannot set the relaunch command: {error}"));
    }

    // Child は任意のインストール先ごと同じ `bin` に入る。無ければ、切り替えのアイコンを出さない。
    let background = std::env::current_exe()
        .ok()
        .and_then(|exe| child::background_for(&exe));

    // 作れなければ、ページの `Notification` に任せる (`toast` は false のまま)。
    let events: Events = {
        let proxy = proxy.clone();
        Arc::new(Mutex::new(move |event| {
            let _ = proxy.send_event(UserEvent::Toast(event));
        }))
    };
    let mut notifier: Box<dyn Notifier> = match WindowsToast::new(events) {
        Ok(toast) => Box::new(toast),
        Err(error) => {
            local_log::record(home, &format!("toasts are off: {error}"));
            Box::new(NoopNotifier)
        }
    };

    // WebView2 のプロファイル (Cookie を含む)。Program Files 側には書けないので状態フォルダに置く。
    let profile = home.join(config::PROFILE_DIR);
    fs::create_dir_all(&profile)?;
    let mut context = WebContext::new(Some(profile));

    let mode = Rc::new(RefCell::new(mode));
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_devtools(false)
        .with_focused(!restarted.quiet)
        .with_general_autofill_enabled(false)
        .with_initialization_script(page::init_script(
            env!("CARGO_PKG_VERSION"),
            notifier.available(),
            background.is_some(),
        ))
        // 遷移ハンドラは利用者の操作がなくても呼ばれうるので、窓の中の判断だけをする (ブラウザは開かない)。
        .with_navigation_handler({
            let mode = mode.clone();
            move |url| policy::allow_navigation(&mode.borrow(), &url)
        })
        // 外部のリンク (`target="_blank"` / `window.open`) だけ、既定のブラウザへ渡す。窓は増やさない。
        .with_new_window_req_handler({
            let mode = mode.clone();
            move |url, _| {
                if let Some(external) = policy::new_window(&mode.borrow(), &url) {
                    shell::open_external(&external);
                }
                NewWindowResponse::Deny
            }
        })
        .with_ipc_handler({
            let mode = mode.clone();
            let proxy = proxy.clone();
            move |request| {
                // 送り元を先に確かめ、受け付けない出どころの本文は読まない。
                let uri = request.uri().to_string();
                if !ipc::accepts_origin(&mode.borrow(), &uri) {
                    return;
                }
                let Ok(message) = ipc::parse(request.body()) else {
                    return;
                };
                if ipc::authorize(&mode.borrow(), &uri, &message) {
                    let _ = proxy.send_event(UserEvent::Ipc(message));
                }
            }
        });
    let webview = builder.build(&window)?;
    watch_load_failures(&webview, proxy.clone())?;
    let downloads = Rc::new(Cell::new(0u32));
    if let Err(error) = watch_downloads(&webview, downloads.clone()) {
        local_log::record(home, &format!("cannot watch downloads: {error}"));
    }

    // 受け口は、最初のページを読み込む前に足す (ページの `kotoyoseDesktop.files` が読み込みと競わないように)。
    let jobs = Jobs::default();
    let report = {
        let proxy = proxy.clone();
        move |report| {
            let _ = proxy.send_event(UserEvent::Place(report));
        }
    };
    let files_root = inbox::root(|key| std::env::var(key).ok());
    if let Err(error) =
        place_windows::register(&webview, mode.clone(), jobs.clone(), files_root, report)
    {
        local_log::record(home, &format!("direct file transfer is off: {error}"));
    }
    match &*mode.borrow() {
        Mode::Console(console) => match restarted.page_on(console) {
            Some(page) => webview.load_url(page)?,
            None => webview.load_url(&console.start_url())?,
        },
        Mode::Child { .. } => unreachable!("the window never starts on the Child"),
        Mode::Setup if waiting_host => {
            webview.load_html(page::STARTING_HTML)?;
            wait_for_host(proxy.clone());
        }
        Mode::Setup => webview.load_html(&page::setup_html(
            None,
            None,
            sign_in_choice(launcher.as_deref()),
        ))?,
    }

    if restarted.minimized {
        window.set_minimized(true);
    }
    if let Some(before) = in_front {
        foreground::hand_back(window.hwnd(), before);
    }
    if let Some(launcher) = &launcher {
        watch_updates(launcher, proxy.clone());
    }

    let home = home.to_path_buf();
    let mut watch = Watch::default();
    let mut asks = Asks::default();
    let mut attention = Attention::default();
    // 途中でトーストを出せなくなった。読み込み直したページにも、下ろしたことを伝える。
    let mut toast_broken = false;
    // Child への問い合わせの最中。返事の前にもう一度押されても、2 つ目は始めない。
    let mut asking_child = false;
    // この PC の Host に接続できても読み込めないとき、待ち直しを繰り返さない。
    let mut host_retried = false;
    let mut notice_id = 0u64;
    let mut memory = WindowMemory::new(saved);
    event_loop.run(move |event, _, control_flow| {
        let _keep = &instance;
        *control_flow = ControlFlow::Wait;
        // この回で再起動するなら、自動かどうか。
        let mut restart = None;
        match event {
            Event::UserEvent(UserEvent::Ipc(message)) => match message {
                Message::Attention { counts, new_items } => {
                    let effects = attention.apply(counts, new_items);
                    let applied = match effects.overlay {
                        Some(Overlay::Show(label)) => taskbar::set_overlay(&window, Some(&label)),
                        Some(Overlay::Clear) => taskbar::set_overlay(&window, None),
                        None => true,
                    };
                    if !applied {
                        // 同じ合計でも、次の更新でもう一度付ける。
                        attention.overlay_failed();
                    }
                    if effects.flash {
                        taskbar::flash(&window);
                    }
                }
                message @ Message::Notify { .. } => {
                    notice_id += 1;
                    if let Some(notification) = Notification::from_message(message, notice_id) {
                        if !toast_broken && let Err(error) = notifier.show(&notification) {
                            toast_broken = true;
                            local_log::record(&home, &error);
                        }
                        // 出せなかった通知は、ページに出させる。
                        if toast_broken {
                            let _ = webview
                                .evaluate_script(&page::toast_off_script(Some(&notification)));
                        }
                    }
                }
                Message::OpenSetup {} => {
                    let current = current_origin(&mode.borrow(), &config);
                    let choice = sign_in_choice(launcher.as_deref());
                    show_setup(&mode, &webview, current.as_deref(), None, choice);
                }
                Message::OpenChild {} => {
                    if !asking_child {
                        asking_child = true;
                        // Child の起動を待つことがあるので、窓のスレッドの外で行う。
                        let (home, background, proxy) =
                            (home.clone(), background.clone(), proxy.clone());
                        std::thread::spawn(move || {
                            let opened = child::open(&home, || child::start(background.as_deref()));
                            let _ = proxy.send_event(UserEvent::Child(opened));
                        });
                    }
                }
                Message::OpenConsole {} => return_to_console(&mode, &webview),
                Message::UpdateIdle { check } => {
                    // 尋ねたあとに前面へ戻った、複写が始まった、などは答えより優先する。
                    let busy = asking_child || !jobs.is_idle() || downloads.get() > 0;
                    if asks.answer(check, Instant::now())
                        && !busy
                        && may_restart_alone(&window, &mode.borrow(), &watch, &config, persistence)
                    {
                        restart = Some(true);
                    }
                }
                Message::UpdateRestart {} => {
                    if watch.ready().is_some() {
                        restart = Some(false);
                    } else {
                        tell_update(&webview, &mode.borrow(), false, None, false);
                    }
                }
                Message::PlaceFileCancel { id } => {
                    // 札を外したときのほか、応答が届かずページが待つのをやめたときも来る。
                    local_log::record(&home, "direct file transfer stopped by the page");
                    jobs.cancel(&id);
                }
                Message::SetAutostart { enabled } => {
                    if let Some(launcher) = &launcher
                        && let Err(error) = autostart::set(launcher, enabled)
                    {
                        local_log::record(&home, &format!("cannot change autostart: {error}"));
                        let _ = webview.evaluate_script(&page::setup_autostart_script(
                            autostart::enabled(launcher),
                            "Could not change the sign-in setting.",
                        ));
                    }
                }
                Message::SetConsoleUrl { url } => match ConsoleUrl::parse(&url) {
                    Ok(console) => {
                        config.console_url = Some(console.origin());
                        // 保存に失敗しても (または保存してはいけない状態でも)、この起動の間は先へ進める。
                        if persistence == Persistence::Writable
                            && let Err(error) = config.save(&home)
                        {
                            local_log::record(&home, &format!("cannot save desktop.json: {error}"));
                        }
                        let start = console.start_url();
                        // 先にモードを替える。遷移の判定が新しい Console の URL を許すため。
                        *mode.borrow_mut() = Mode::Console(console);
                        let _ = webview.load_url(&start);
                    }
                    Err(error) => {
                        let _ =
                            webview.evaluate_script(&page::setup_error_script(&error.to_string()));
                    }
                },
            },
            Event::UserEvent(UserEvent::Child(opened)) => {
                asking_child = false;
                match opened {
                    Ok(url) => show_child(&mode, &webview, &url),
                    Err(error) => {
                        local_log::record(&home, &format!("cannot open the Child: {error}"));
                        let script = page::child_failed_script(&error.to_string());
                        let _ = webview.evaluate_script(&script);
                    }
                }
            }
            // Child の設定画面を読み込めなければ (直後に終了したなど)、Console へ戻す。
            Event::UserEvent(UserEvent::LoadFailed(status))
                if matches!(&*mode.borrow(), Mode::Child { .. }) =>
            {
                local_log::record(&home, &format!("child page failed: status={status}"));
                return_to_console(&mode, &webview);
            }
            Event::UserEvent(UserEvent::LoadFailed(status)) => {
                // 入力画面の読み込みの失敗は扱わない。Console のときだけ、理由を添えて入力画面へ戻す。
                let origin = match &*mode.borrow() {
                    Mode::Console(console) => Some(console.origin()),
                    Mode::Setup | Mode::Child { .. } => None,
                };
                if let Some(origin) = origin {
                    local_log::record(&home, &format!("load failed: {origin} status={status}"));
                    let local = config.console_url.is_none()
                        && local_host::is_installed()
                        && local_host::url().is_some_and(|url| url.origin() == origin);
                    if local && !std::mem::replace(&mut host_retried, true) {
                        *mode.borrow_mut() = Mode::Setup;
                        let _ = webview.load_html(page::STARTING_HTML);
                        wait_for_host(proxy.clone());
                        return;
                    }
                    let message = page::load_failure_message(&origin, status);
                    let choice = sign_in_choice(launcher.as_deref());
                    show_setup(&mode, &webview, Some(&origin), Some(&message), choice);
                }
            }
            // 待つ間に URL を入れていたら、そちらを使う。
            Event::UserEvent(UserEvent::Host(_)) if config.console_url.is_some() => {}
            Event::UserEvent(UserEvent::Host(Ok(console))) => {
                let target = restarted
                    .page_on(&console)
                    .map_or_else(|| console.start_url(), str::to_owned);
                *mode.borrow_mut() = Mode::Console(console);
                let _ = webview.load_url(&target);
            }
            Event::UserEvent(UserEvent::Host(Err(reason))) => {
                local_log::record(&home, &reason);
                let current = local_host::url().map(|url| url.origin());
                let choice = sign_in_choice(launcher.as_deref());
                show_setup(&mode, &webview, current.as_deref(), Some(&reason), choice);
            }
            Event::UserEvent(UserEvent::Loaded) => {
                if matches!(&*mode.borrow(), Mode::Console(_)) {
                    host_retried = false;
                }
                if toast_broken {
                    let _ = webview.evaluate_script(&page::toast_off_script(None));
                }
                // 読み込み直したページにも伝える。
                if watch.ready().is_some() {
                    tell_update(&webview, &mode.borrow(), true, None, false);
                }
            }
            Event::UserEvent(UserEvent::Recorded(found)) => {
                let changed = watch.observe(found);
                if changed {
                    let line = match watch.ready() {
                        Some(version) => format!("update installed: {version}"),
                        None => "update withdrawn".to_owned(),
                    };
                    local_log::record(&home, &line);
                }
                if watch.ready().is_some() {
                    let busy = asking_child || !jobs.is_idle() || downloads.get() > 0;
                    let alone = !busy
                        && may_restart_alone(&window, &mode.borrow(), &watch, &config, persistence);
                    let check = alone.then(|| asks.ask(Instant::now()));
                    tell_update(&webview, &mode.borrow(), true, check, false);
                } else if changed {
                    tell_update(&webview, &mode.borrow(), false, None, false);
                }
            }
            Event::UserEvent(UserEvent::Place(report)) => {
                match &report.outcome {
                    Outcome::Progress { copied: 0, .. } => {
                        local_log::record(&home, "direct file transfer started");
                    }
                    Outcome::Progress { .. } => {}
                    Outcome::Done { .. } => {
                        local_log::record(&home, "direct file transfer copied");
                    }
                    Outcome::Refused(refused) => local_log::record(&home, &refused.log_line()),
                }
                let current = webview.url().unwrap_or_default();
                if let Some(script) =
                    place::reply_script(&report, jobs.generation(), &mode.borrow(), &current)
                {
                    let _ = webview.evaluate_script(&script);
                }
            }
            // 終了する前に複写を止め、書きかけを消し終えるのを少し待つ。
            Event::LoopDestroyed => jobs.shutdown(Duration::from_secs(2)),
            Event::UserEvent(UserEvent::Toast(ToastEvent::Failed {
                reason,
                notification,
            })) => {
                toast_broken = true;
                local_log::record(&home, &reason);
                let _ = webview.evaluate_script(&page::toast_off_script(Some(&notification)));
            }
            Event::UserEvent(UserEvent::Toast(ToastEvent::Muted(reason))) => {
                local_log::record(&home, reason);
            }
            Event::UserEvent(UserEvent::Toast(ToastEvent::Activated { conversation_key })) => {
                bring_to_front(&window);
                if let Some(key) = conversation_key {
                    open_conversation(&mode, &webview, &key);
                }
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
                    memory.observe(snapshot(&window));
                }
                WindowEvent::Focused(true) => taskbar::stop_flash(&window),
                WindowEvent::CloseRequested => {
                    // 保存できなくても終了は止めない。
                    let maximized = window.is_maximized();
                    save_window(&home, &mut config, persistence, &memory, maximized);
                    if launcher.is_some() {
                        properties::clear_relaunch(window.hwnd());
                    }
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            },
            _ => {}
        }
        if let Some(quiet) = restart
            && let (Some(launcher), Some(version)) = (&launcher, watch.ready())
        {
            let minimized = window.is_minimized();
            let maximized = window.is_maximized()
                || (minimized && foreground::restores_to_maximized(window.hwnd()));
            if quiet {
                config.auto_restarted_for = Some(version.to_owned());
            }
            let saved = save_window(&home, &mut config, persistence, &memory, maximized);
            // 自動の再起動は、試したことを残せないと繰り返しを止められないので、しない。
            if quiet && !saved {
                return;
            }
            jobs.shutdown(Duration::from_secs(2));
            let next = Restart {
                quiet,
                minimized,
                page: mode.borrow().console().and_then(|console| {
                    let current = webview.url().ok();
                    current.filter(|current| console.is_console_page(current))
                }),
            };
            match relaunch(launcher, &next) {
                Ok(()) => {
                    local_log::record(&home, "restarting for the update");
                    properties::clear_relaunch(window.hwnd());
                    *control_flow = ControlFlow::Exit;
                }
                Err(error) => {
                    local_log::record(&home, &format!("cannot restart for the update: {error}"));
                    tell_update(&webview, &mode.borrow(), true, None, true);
                }
            }
        }
    })
}

/// 窓の位置と大きさを `desktop.json` に残す。書けたら true。
fn save_window(
    home: &Path,
    config: &mut Config,
    persistence: Persistence,
    memory: &WindowMemory,
    maximized: bool,
) -> bool {
    config.window = memory.to_save(maximized);
    if persistence != Persistence::Writable {
        return false;
    }
    config
        .save(home)
        .inspect_err(|error| {
            local_log::record(home, &format!("cannot save desktop.json: {error}"));
        })
        .is_ok()
}

/// 版の記録を [`update::CHECK_EVERY`] ごとに読む。開発中の build (起動 exe や版のフォルダが無い) では何もしない。
fn watch_updates(launcher: &Path, proxy: EventLoopProxy<UserEvent>) {
    let (Some(root), Ok(exe)) = (launcher.parent(), std::env::current_exe()) else {
        return;
    };
    let Some(own) = update::own_folder(&exe).map(str::to_owned) else {
        return;
    };
    let root = root.to_path_buf();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(update::CHECK_EVERY);
            let recorded = registry::installed_folder();
            let found = update::newer(&root, &own, recorded.as_deref(), |app| app.is_file());
            if proxy.send_event(UserEvent::Recorded(found)).is_err() {
                break;
            }
        }
    });
}

fn wait_for_host(proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let _ = proxy.send_event(UserEvent::Host(local_host::start_and_wait()));
    });
}

/// 新しい版の有無を Console のページに伝える。Child の設定画面と入力画面には伝えない。
fn tell_update(webview: &WebView, mode: &Mode, ready: bool, check: Option<u64>, failed: bool) {
    if matches!(mode, Mode::Console(_)) {
        let _ = webview.evaluate_script(&page::update_script(ready, check, failed));
    }
}

/// アプリの側から見て、自動で再起動してよい場面か (このほかに、ページの答えが要る)。
fn may_restart_alone(
    window: &Window,
    mode: &Mode,
    watch: &Watch,
    config: &Config,
    persistence: Persistence,
) -> bool {
    matches!(mode, Mode::Console(_))
        && persistence == Persistence::Writable
        && watch.ready().is_some_and(|version| {
            update::not_yet_tried(version, config.auto_restarted_for.as_deref())
        })
        && !foreground::is_in_front(window.hwnd())
}

/// 固定の場所の起動 exe を開く。起動 exe が今の版の本体を開き、引数をそのまま渡す。
fn relaunch(launcher: &Path, restart: &Restart) -> std::io::Result<()> {
    let mut command = Command::new(launcher);
    command.args(restart.args());
    // 版のフォルダを作業フォルダにしたままにしない。
    if let Some(root) = launcher.parent() {
        command.current_dir(root);
    }
    let child = command.spawn()?;
    if !restart.quiet {
        foreground::allow(child.id());
    }
    Ok(())
}

/// いま設定されている Console の origin (入力欄の初期値)。
fn current_origin(mode: &Mode, config: &Config) -> Option<String> {
    mode.console()
        .map(ConsoleUrl::origin)
        .or_else(|| config.console_url.clone())
}

/// Child の設定画面へ切り替える。待つ間に Console を離れていたら (入力画面など) 何もしない。
fn show_child(mode: &Rc<RefCell<Mode>>, webview: &WebView, url: &str) {
    let (Mode::Console(console), Some(page)) = (mode.borrow().clone(), ChildPage::parse(url))
    else {
        return;
    };
    let back = webview
        .url()
        .ok()
        .filter(|current| console.is_console_page(current))
        .unwrap_or_else(|| console.start_url());
    *mode.borrow_mut() = Mode::Child {
        page,
        console,
        back,
    };
    let _ = webview.load_url(url);
}

/// Child の設定画面から、離れたときの Console の画面へ戻る。
fn return_to_console(mode: &Rc<RefCell<Mode>>, webview: &WebView) {
    let Mode::Child { console, back, .. } = mode.borrow().clone() else {
        return;
    };
    *mode.borrow_mut() = Mode::Console(console);
    let _ = webview.load_url(&back);
}

/// 入力画面へ切り替える。先にモードを替えるので、内蔵の HTML への遷移が許される。
fn show_setup(
    mode: &Rc<RefCell<Mode>>,
    webview: &WebView,
    url: Option<&str>,
    error: Option<&str>,
    autostart: Option<bool>,
) {
    *mode.borrow_mut() = Mode::Setup;
    let _ = webview.load_html(&page::setup_html(url, error, autostart));
}

/// 入力画面の「サインイン時に開く」の値。登録する起動 exe が無ければ欄を出さない。
fn sign_in_choice(launcher: Option<&Path>) -> Option<bool> {
    launcher.map(autostart::enabled)
}

fn bring_to_front(window: &Window) {
    if window.is_minimized() {
        window.set_minimized(false);
    }
    window.set_focus();
}

/// トーストが指した会話を開く。開く先は Console の `/admin` の中だけで、入力画面の間は何もしない。
fn open_conversation(mode: &Rc<RefCell<Mode>>, webview: &WebView, key: &str) {
    let Some(console) = mode.borrow().console().cloned() else {
        return;
    };
    let Some(target) = console.conversation_url(key) else {
        return;
    };
    // Child の設定画面を出していても、会話へ移る。
    *mode.borrow_mut() = Mode::Console(console);
    let current = webview.url().unwrap_or_default();
    let _ = match page::open_in_place_script(&current, &target) {
        Some(script) => webview.evaluate_script(&script),
        None => webview.load_url(&target),
    };
}

/// 通常の (最大化・最小化でない) 窓の位置と大きさ。
fn snapshot(window: &Window) -> Option<WindowState> {
    if window.is_minimized() || window.is_maximized() {
        return None;
    }
    let position = window.outer_position().ok()?;
    let size = window.inner_size();
    Some(WindowState {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized: false,
    })
}

/// 読み込みに失敗したとき (接続できない、証明書が通らない、など) を知る。
/// 窓の中の遷移を自分で止めた場合 (`OPERATION_CANCELED`) は失敗として扱わない。
fn watch_load_failures(
    webview: &WebView,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    let core = webview.webview();
    let mut token = 0i64;
    let handler = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut success = windows_core::BOOL::default();
        unsafe { args.IsSuccess(&mut success)? };
        if success.as_bool() {
            let _ = proxy.send_event(UserEvent::Loaded);
        } else {
            let mut status = Default::default();
            unsafe { args.WebErrorStatus(&mut status)? };
            if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                let _ = proxy.send_event(UserEvent::LoadFailed(status.0));
            }
        }
        Ok(())
    }));
    unsafe { core.add_NavigationCompleted(&handler, &mut token)? };
    Ok(())
}

/// 進行中のダウンロードを数える (自動の再起動で途中のものを切らないため)。WebView2 の既定の画面は変えない。
fn watch_downloads(
    webview: &WebView,
    running: Rc<Cell<u32>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let core: ICoreWebView2_4 = webview.webview().cast()?;
    let mut token = 0i64;
    let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let operation = unsafe { args.DownloadOperation()? };
        running.set(running.get() + 1);
        let running = running.clone();
        // 中断のあとに再開することがあるので、状態が替わったときだけ数え直す。
        let counted = Cell::new(true);
        let changed = StateChangedEventHandler::create(Box::new(move |operation, _| {
            let Some(operation) = operation else {
                return Ok(());
            };
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            unsafe { operation.State(&mut state)? };
            let busy = state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
            if counted.replace(busy) != busy {
                running.set(if busy {
                    running.get() + 1
                } else {
                    running.get().saturating_sub(1)
                });
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe { operation.add_StateChanged(&changed, &mut token)? };
        Ok(())
    }));
    unsafe { core.add_DownloadStarting(&handler, &mut token)? };
    Ok(())
}
