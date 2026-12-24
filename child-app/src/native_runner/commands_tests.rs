//! Child のコマンド実行器。cwd の検査と出力の上限は純粋に、プロセスの起動・取消・時間切れは Unix の実プロセスで確かめる。
use super::*;
use kotoyose_protocol::command::START;

#[cfg(unix)]
fn policy(roots: &[&Path]) -> Policy {
    Policy {
        workspace_roots: roots.iter().map(|p| p.to_path_buf()).collect(),
        background_commands: Some(true),
        ..Policy::default()
    }
}

#[cfg(unix)]
fn request(root: &Path, command: &str, cwd: Option<&str>) -> Value {
    serde_json::to_value(command::StartRequest {
        command_id: "cmd_0123456789abcdef".into(),
        command: command.into(),
        root: root.to_string_lossy().into_owned(),
        cwd: cwd.map(str::to_owned),
        timeout_seconds: 60,
        output_limit_bytes: 8 * 1024 * 1024,
    })
    .unwrap()
}

#[test]
fn the_command_operation_is_a_long_lived_stream_with_its_own_cancel_and_terminals() {
    use crate::frame::Operation;
    let op = Operation::Command;
    assert_eq!(Operation::start(START), Some(op));
    assert_eq!(op.cancel(), "command_cancel");
    // 動いている間の frame は終端ではなく、終わりと起動の失敗が終端。
    assert_eq!(op.output("command_status"), Some(false));
    assert_eq!(op.output("command_output"), Some(false));
    assert_eq!(op.output("command_exit"), Some(true));
    assert_eq!(op.output("command_error"), Some(true));
    assert_eq!(op.output("result"), None);
    let frame = op.error(3, "child runner failed", "");
    assert_eq!(frame.envelope.kind, "command_error");
    assert_eq!(
        frame.payload().unwrap(),
        json!({"message":"child runner failed"})
    );
}

/// 指定のない policy の既定は、素の Bash を動かせる adapter (codex 以外) があるときだけ許す。明示の指定が先。
#[test]
fn background_commands_default_to_the_adapters_and_an_explicit_setting_wins() {
    let policy = |adapters: &[&str], setting: Option<bool>| crate::state::Policy {
        adapters: adapters.iter().map(|name| (*name).to_owned()).collect(),
        background_commands: setting,
        ..Default::default()
    };
    assert!(policy(&["claude"], None).allows_background_commands());
    assert!(policy(&["codex", "cursor"], None).allows_background_commands());
    for name in [
        "claude-cli",
        "antigravity",
        "agy",
        "agy-cli",
        "cursor-cli",
        "grok",
        "grok-build",
    ] {
        assert!(policy(&[name], None).allows_background_commands(), "{name}");
    }
    // 知らない名前や codex の別名だけでは、既定では許さない。
    assert!(!policy(&["fake-cli", "codex-cli", "something"], None).allows_background_commands());
    assert!(policy(&["claude.agent-sdk"], None).allows_background_commands());
    assert!(!policy(&["codex"], None).allows_background_commands());
    assert!(!policy(&["codex.app-server", "codex.app_server"], None).allows_background_commands());
    assert!(!policy(&[], None).allows_background_commands());
    assert!(!policy(&["claude"], Some(false)).allows_background_commands());
    assert!(policy(&["codex"], Some(true)).allows_background_commands());
    // 保存した policy.json には、無指定のときは載せない (UI が既定を保てる)。
    let text = serde_json::to_string(&policy(&["claude"], None)).unwrap();
    assert!(!text.contains("background_commands"));
    let text = serde_json::to_string(&policy(&["claude"], Some(false))).unwrap();
    assert!(text.contains("\"background_commands\":false"));
}

#[tokio::test]
async fn hello_advertises_commands_only_when_the_policy_allows_them() {
    for (adapters, setting, advertised) in [
        (json!(["claude"]), json!(null), true),
        (json!(["codex"]), json!(null), false),
        (json!([]), json!(null), false),
        (json!(["claude"]), json!(false), false),
        (json!(["codex"]), json!(true), true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut policy = json!({"workspace_roots": [], "adapters": adapters, "mcp": {}});
        if !setting.is_null() {
            policy["background_commands"] = setting.clone();
        }
        std::fs::write(home.path().join("policy.json"), policy.to_string()).unwrap();
        let frame = crate::link::hello_frame(
            home.path(),
            crate::delegation_relay::Availability::Unavailable,
        )
        .await
        .unwrap();
        let features = frame.payload().unwrap()["features"].clone();
        assert_eq!(
            features
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == command::FEATURE),
            advertised,
            "{adapters} {setting}"
        );
    }
}

// ---- 出力の上限 ---------------------------------------------------------------------------

/// 本数を数える対象。試験の Gate が、ほかの試験の実行に左右されないよう、自前の数を使う。
static ALONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

#[test]
fn the_gate_passes_everything_within_the_limit() {
    let t0 = Instant::now();
    let mut gate = Gate::new(10, t0, &ALONE);
    assert_eq!(gate.push(t0, b"hello"), b"hello");
    assert_eq!(gate.push(t0, b"world"), b"world");
    assert!(!gate.has_tail());
    assert_eq!(gate.finish(), (Vec::new(), 0));
}

#[test]
fn the_gate_keeps_the_tail_past_the_limit_without_a_gap_when_it_fits() {
    let t0 = Instant::now();
    let mut gate = Gate::new(4, t0, &ALONE);
    assert_eq!(gate.push(t0, b"abcdefgh"), b"abcd");
    // 補充がまだ無いので、続きも取っておく (順序を保つ)。
    assert_eq!(gate.push(t0, b"ij"), b"");
    // 取っておいた分が上限に収まれば、欠けは無く、印も入れない。
    assert_eq!(gate.finish(), (b"efghij".to_vec(), 0));
}

#[test]
fn the_gate_marks_the_gap_and_counts_what_it_dropped() {
    let t0 = Instant::now();
    let mut gate = Gate::new(3, t0, &ALONE);
    let big = vec![b'x'; OUTPUT_TAIL_KEEP_BYTES + 1000];
    assert_eq!(gate.push(t0, &big), b"xxx");
    let (tail, dropped) = gate.finish();
    // 先頭の 3 バイトは送り済み。残りの `big.len() - 3` のうち、末尾の `KEEP` だけを残す。
    assert_eq!(dropped, (big.len() - 3 - OUTPUT_TAIL_KEEP_BYTES) as u64);
    let text = String::from_utf8(tail).unwrap();
    assert!(text.starts_with(&format!("\n[... {dropped} bytes omitted")));
    assert!(text.ends_with(&"x".repeat(OUTPUT_TAIL_KEEP_BYTES)));
    assert_eq!(text.matches('x').count(), OUTPUT_TAIL_KEEP_BYTES);
}

/// 上限を使い切っても、時間がたてば新しい末尾を送る (`command_status` の末尾が固まらない)。
#[test]
fn the_gate_sends_the_latest_tail_again_as_time_passes_after_the_limit() {
    let t0 = Instant::now();
    let mut gate = Gate::new(8, t0, &ALONE);
    assert_eq!(gate.push(t0, b"12345678"), b"12345678");
    // 上限を使い切った。続きは取っておく (新しいもので置き換わる)。
    let flood = vec![b'f'; 3 * REFILL_BYTES_PER_SEC as usize];
    assert!(gate.push(t0, &flood).is_empty());
    assert!(gate.has_tail());
    // 補充が足りるまでは送らない。足りたら、欠けの印と最新の末尾を送る。
    assert!(gate.tick(t0 + Duration::from_millis(100)).is_empty());
    let sent = gate.tick(t0 + Duration::from_secs(1));
    let text = String::from_utf8(sent).unwrap();
    assert!(text.starts_with("\n[... "), "{text}");
    assert!(text.ends_with(&"f".repeat(OUTPUT_TAIL_KEEP_BYTES)));
    assert!(!gate.has_tail());
    // そのあとの少量の出力は、補充の範囲でそのまま届く。
    assert_eq!(
        gate.push(t0 + Duration::from_secs(3), b"LATE"),
        b"LATE".to_vec()
    );
    let (rest, dropped) = gate.finish();
    assert!(rest.is_empty());
    assert_eq!(dropped, (flood.len() - OUTPUT_TAIL_KEEP_BYTES) as u64);
}

/// 補充の速さは Child 全体の予算で、動いているコマンドの本数で割る。最初に一度に送れる量も小さい。
#[test]
fn the_refill_budget_is_shared_between_running_commands_and_the_burst_is_small() {
    static ONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    static FOUR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(4);
    let t0 = Instant::now();
    // 上限が大きくても、最初に一度に送れるのは `INITIAL_BURST_BYTES` まで。
    let mut gate = Gate::new(8 * 1024 * 1024, t0, &ONE);
    let burst = vec![b'a'; 2 * 1024 * 1024];
    assert_eq!(gate.push(t0, &burst).len() as u64, INITIAL_BURST_BYTES);
    // 1 秒たつと、1 本なら予算の全部、4 本なら 4 分の 1 が戻る。
    let sent_one = gate.tick(t0 + Duration::from_secs(1)).len();
    let mut shared = Gate::new(8 * 1024 * 1024, t0, &FOUR);
    assert_eq!(shared.push(t0, &burst).len() as u64, INITIAL_BURST_BYTES);
    let sent_four = shared.tick(t0 + Duration::from_secs(1)).len();
    assert!(sent_one > 0 && sent_four == 0, "{sent_one} {sent_four}");
    let sent_four = shared.tick(t0 + Duration::from_secs(3)).len();
    assert!(sent_four > 0);
}

// ---- cwd の検査 ---------------------------------------------------------------------------

struct Tree {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
}

fn tree() -> Tree {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("work");
    std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
    std::fs::create_dir_all(base.join("outside")).unwrap();
    Tree {
        _tmp: tmp,
        base,
        root,
    }
}

#[test]
fn the_working_folder_must_be_inside_the_workspace_roots() {
    let t = tree();
    let roots = [t.root.clone()];
    assert_eq!(
        resolve_workdir(&roots, t.root.to_str().unwrap(), None).unwrap(),
        t.root
    );
    // Host が許しても、Child の policy の外の作業フォルダは動かさない。
    let error = resolve_workdir(&roots, t.base.join("outside").to_str().unwrap(), None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("workspace folders"), "{error}");
    // 相対パスの作業フォルダは受けない。
    assert!(resolve_workdir(&roots, "work", None).is_err());
}

#[test]
fn a_cwd_inside_the_working_folder_resolves_to_its_real_path() {
    let t = tree();
    let roots = [t.base.clone()];
    let root = t.root.to_str().unwrap();
    for (cwd, expected) in [
        (Some("sub"), t.root.join("sub")),
        (Some("sub/deeper"), t.root.join("sub/deeper")),
        (Some("sub/../sub"), t.root.join("sub")),
        (Some("."), t.root.clone()),
        (Some("  "), t.root.clone()),
        (None, t.root.clone()),
    ] {
        assert_eq!(
            resolve_workdir(&roots, root, cwd).unwrap(),
            expected,
            "{cwd:?}"
        );
    }
    let absolute = t.root.join("sub");
    assert_eq!(
        resolve_workdir(&roots, root, absolute.to_str()).unwrap(),
        absolute
    );
}

#[test]
fn a_cwd_cannot_leave_the_working_folder() {
    let t = tree();
    // policy は親まで許しているので、作業フォルダの外へ出られるかは cwd の検査だけで決まる。
    let roots = [t.base.clone()];
    let root = t.root.to_str().unwrap();
    let outside = t.base.join("outside");
    let target = outside.to_str().unwrap();
    for cwd in [
        "..",
        "../outside",
        "sub/../../outside",
        "sub/../..",
        target,
        "/",
        "missing",
    ] {
        let error = resolve_workdir(&roots, root, Some(cwd))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("inside the conversation's working folder"),
            "{cwd}: {error}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_cannot_carry_the_cwd_out_of_the_working_folder() {
    let t = tree();
    let roots = [t.base.clone()];
    let root = t.root.to_str().unwrap();
    std::os::unix::fs::symlink(t.base.join("outside"), t.root.join("escape")).unwrap();
    std::os::unix::fs::symlink(&t.base, t.root.join("sub/up")).unwrap();
    for cwd in ["escape", "sub/up", "sub/up/outside"] {
        assert!(resolve_workdir(&roots, root, Some(cwd)).is_err(), "{cwd}");
    }
    // 作業フォルダの内側を指す symlink は実パスに解けて通る。
    std::os::unix::fs::symlink(t.root.join("sub/deeper"), t.root.join("inner")).unwrap();
    assert_eq!(
        resolve_workdir(&roots, root, Some("inner")).unwrap(),
        t.root.join("sub/deeper")
    );
}

#[test]
fn nul_bytes_in_a_path_are_refused_before_touching_the_filesystem() {
    let t = tree();
    assert!(resolve_workdir(std::slice::from_ref(&t.base), "/work\0", None).is_err());
}

#[test]
fn verbatim_windows_prefixes_are_dropped_only_for_drive_and_unc_paths() {
    for (input, expected) in [
        (r"\\?\C:\work\sub", r"C:\work\sub"),
        (r"\\?\d:\x", r"d:\x"),
        (r"\\?\UNC\server\share", r"\\server\share"),
        (r"\\?\GLOBALROOT\x", r"\\?\GLOBALROOT\x"),
        (r"C:\work", r"C:\work"),
        (r"\\?\C:", r"\\?\C:"),
    ] {
        assert_eq!(
            simplified_windows(Path::new(input)),
            Path::new(expected),
            "{input}"
        );
    }
}

#[test]
fn powershell_gets_the_script_as_an_encoded_command_that_keeps_quotes_and_newlines() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let script = "Write-Output \"a 'b' `c\"\nGet-ChildItem | Select-Object -First 1 # comment";
    let args = powershell_arguments(script);
    assert_eq!(args[args.len() - 2], "-EncodedCommand");
    assert!(args.contains(&"-NonInteractive".to_owned()));
    let bytes = STANDARD.decode(args.last().unwrap()).unwrap();
    let text = String::from_utf16(
        &bytes
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    // 命令は新しい行から始まり、末尾のコメントが終了コードの枠を巻き込まない。
    assert!(text.contains(&format!("\n{script}\n\n$kotoyose_ok = $?")));
    assert!(text.contains("exit $kotoyose_code"));
    // 前の古い終了コードを使わないよう、先に空にする。
    assert!(text.contains("$global:LASTEXITCODE = $null"));
    assert!(text.contains("[Console]::OutputEncoding"));
}

/// 命令の長さは、UTF-16 にして base64 にした長さで測る。文字数だけでは、日本語などで超える。
#[test]
fn powershell_length_is_judged_on_the_encoded_command_line() {
    // 上限いっぱいの ASCII でも、コマンドライン全体が 32767 文字に収まる。
    let mut longest = "x".to_string();
    while powershell_fits(&format!("{longest}{longest}")) {
        longest = format!("{longest}{longest}");
    }
    while powershell_fits(&format!("{longest}x")) {
        longest.push('x');
    }
    let line = format!(
        "powershell.exe {}",
        powershell_arguments(&longest).join(" ")
    );
    assert!(line.len() < 32_767, "{}", line.len());
    assert!(!powershell_fits(&format!("{longest}x")));
    // 日本語などの BMP の文字は ASCII と同じ長さ (UTF-16 で 1 単位)。
    let chars = longest.chars().count();
    assert!(chars > 8000);
    assert!(powershell_fits(&"あ".repeat(chars)));
    assert!(!powershell_fits(&"あ".repeat(chars + 1)));
    // サロゲートペアの文字 (絵文字など) は 2 単位なので、文字数ではもっと早く上限に達する。
    assert!(!powershell_fits(&"😀".repeat(chars * 3 / 4)));
    assert!(powershell_fits(&"😀".repeat(chars / 2)));
}

/// 行継続のバッククォートで終わる命令や、末尾のコメントが、終了コードの枠の行と繋がらない。
#[test]
fn a_script_ending_in_a_backtick_does_not_join_the_exit_code_line() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    for script in [
        "Write-Output a `",
        "Write-Output a # note",
        "if ($true) { 1 }",
    ] {
        let bytes = STANDARD.decode(powershell_encoded(script)).unwrap();
        let text = String::from_utf16(
            &bytes
                .chunks(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        // 末尾のバッククォートが改行を 1 つ打ち消しても、もう 1 つの改行で命令が終わる。
        assert!(
            text.contains(&format!("{script}\n\n$kotoyose_ok = $?")),
            "{text}"
        );
    }
}

#[test]
fn a_unc_workdir_is_simplified_and_a_start_failure_explains_it() {
    assert_eq!(
        simplified_windows(Path::new(r"\\?\UNC\server\share\dir")),
        PathBuf::from(r"\\server\share\dir")
    );
    let unc = start_failure_message(Path::new(r"\\server\share\dir"));
    assert!(unc.contains("UNC"), "{unc}");
    assert!(
        !unc.contains("server"),
        "the path must not be echoed: {unc}"
    );
    assert_eq!(
        start_failure_message(Path::new("/work")),
        "The command could not be started"
    );
}

// ---- 実プロセス (Unix) ----------------------------------------------------------------------

#[cfg(unix)]
mod processes {
    use super::*;
    use std::sync::Arc;

    struct Run {
        frames: Vec<Frame>,
    }

    impl Run {
        fn kinds(&self) -> Vec<&str> {
            self.frames
                .iter()
                .map(|f| f.envelope.kind.as_str())
                .collect()
        }

        fn output(&self) -> Vec<u8> {
            self.frames
                .iter()
                .filter(|f| f.envelope.kind == "command_output")
                .flat_map(|f| {
                    serde_json::from_value::<Output>(f.payload().unwrap())
                        .unwrap()
                        .decode()
                        .unwrap()
                })
                .collect()
        }

        fn last(&self) -> Value {
            self.frames.last().unwrap().payload().unwrap()
        }
    }

    async fn drain(rx: &mut mpsc::Receiver<Event>) -> Vec<Frame> {
        let mut frames = Vec::new();
        loop {
            let Some(Event::Read(Ok(Some(frame)))) =
                tokio::time::timeout(Duration::from_secs(20), rx.recv())
                    .await
                    .expect("the command did not finish in time")
            else {
                return frames;
            };
            let terminal = matches!(
                frame.envelope.kind.as_str(),
                "command_exit" | "command_error"
            );
            frames.push(frame);
            if terminal {
                return frames;
            }
        }
    }

    async fn run_to_end(policy: &Policy, payload: Value) -> Run {
        let (tx, mut rx) = mpsc::channel(64);
        let policy = Arc::new(Policy {
            workspace_roots: policy.workspace_roots.clone(),
            background_commands: policy.background_commands,
            ..Policy::default()
        });
        let task = tokio::spawn(async move { run(&tx, 9, &policy, &payload).await });
        let frames = drain(&mut rx).await;
        task.await.unwrap().unwrap();
        Run { frames }
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: シグナル 0 は存在の確認だけ。
        unsafe { libc::kill(pid, 0) == 0 }
    }

    async fn gone(pid: i32) -> bool {
        for _ in 0..60 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_command_runs_in_the_cwd_merges_stderr_and_reports_the_exit_code() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let run = run_to_end(
            &policy,
            request(&t.root, "pwd; echo out; echo err >&2; exit 3", Some("sub")),
        )
        .await;
        assert_eq!(run.kinds().first(), Some(&"command_status"));
        assert_eq!(run.kinds().last(), Some(&"command_exit"));
        let status = run.frames[0].payload().unwrap();
        assert_eq!(status["state"], "started");
        assert_eq!(status["shell"], "sh");
        assert_eq!(status["cwd"], t.root.join("sub").to_string_lossy().as_ref());
        let output = String::from_utf8(run.output()).unwrap();
        assert!(
            output.contains(&format!("{}\n", t.root.join("sub").display())),
            "{output}"
        );
        assert!(
            output.contains("out\n") && output.contains("err\n"),
            "{output}"
        );
        assert_eq!(run.last()["status"], "exited");
        assert_eq!(run.last()["exit_code"], 3);
        assert_eq!(run.last()["dropped_bytes"], 0);
    }

    #[tokio::test]
    async fn the_environment_is_cleared_to_the_safe_set_and_stdin_is_empty() {
        let t = tree();
        let policy = policy(&[&t.root]);
        // `KOTOYOSE_*` などの自分の変数は引き継がない (コマンドの印だけを新しく付ける)。stdin は閉じていて、読むと EOF。
        let run = run_to_end(
            &policy,
            request(
                &t.root,
                "env | grep '^KOTOYOSE_' | grep -vc '^KOTOYOSE_COMMAND_ID=' ; cat; echo eof",
                None,
            ),
        )
        .await;
        let output = String::from_utf8(run.output()).unwrap();
        assert!(output.starts_with("0\n"), "{output}");
        assert!(output.ends_with("eof\n"), "{output}");
    }

    #[tokio::test]
    async fn a_signal_death_reports_the_signal_not_an_exit_code() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let run = run_to_end(&policy, request(&t.root, "kill -TERM $$", None)).await;
        assert_eq!(run.last()["status"], "exited");
        assert_eq!(run.last()["signal"], 15);
        assert!(run.last().get("exit_code").is_none());
    }

    #[tokio::test]
    async fn a_cwd_outside_the_working_folder_is_refused_before_anything_runs() {
        let t = tree();
        let policy = policy(&[&t.base]);
        let marker = t.base.join("outside/ran");
        for cwd in ["..", "../outside"] {
            let run = run_to_end(
                &policy,
                request(&t.root, &format!("touch {}", marker.display()), Some(cwd)),
            )
            .await;
            assert_eq!(run.kinds(), ["command_error"], "{cwd}");
            assert!(
                run.last()["message"]
                    .as_str()
                    .unwrap()
                    .contains("inside the conversation's working folder")
            );
        }
        std::os::unix::fs::symlink(t.base.join("outside"), t.root.join("link")).unwrap();
        let run = run_to_end(
            &policy,
            request(
                &t.root,
                &format!("touch {}", marker.display()),
                Some("link"),
            ),
        )
        .await;
        assert_eq!(run.kinds(), ["command_error"]);
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn bad_requests_are_refused_with_a_reason() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let empty = run_to_end(&policy, request(&t.root, "  \n", None)).await;
        assert_eq!(empty.kinds(), ["command_error"]);
        assert!(
            empty.last()["message"]
                .as_str()
                .unwrap()
                .contains("command is required")
        );
        let long = run_to_end(
            &policy,
            request(&t.root, &"x".repeat(MAX_COMMAND_BYTES + 1), None),
        )
        .await;
        assert!(
            long.last()["message"]
                .as_str()
                .unwrap()
                .contains("too long")
        );
        let garbage = run_to_end(&policy, json!({"command": 5})).await;
        assert_eq!(garbage.kinds(), ["command_error"]);
        // Host が作業フォルダを policy の外と送っても動かさない。
        let outside = run_to_end(&policy, request(&t.base.join("outside"), "true", None)).await;
        assert_eq!(outside.kinds(), ["command_error"]);
    }

    #[tokio::test]
    async fn the_time_limit_stops_the_whole_tree_and_reports_timeout() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let mut payload = request(&t.root, "sleep 300 & echo $!; wait", None);
        payload["timeout_seconds"] = json!(1);
        let started = std::time::Instant::now();
        let run = run_to_end(&policy, payload).await;
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(run.last()["status"], "timeout");
        let pid: i32 = String::from_utf8(run.output())
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(gone(pid).await, "the background process was left running");
    }

    #[tokio::test]
    async fn a_background_process_left_by_a_finished_command_is_stopped() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let run = run_to_end(&policy, request(&t.root, "sleep 300 &\necho $!", None)).await;
        assert_eq!(run.last()["status"], "exited");
        let pid: i32 = String::from_utf8(run.output())
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(gone(pid).await, "the background process was left running");
    }

    /// `timeout` と `setsid` は別のプロセスグループへ移る。終わったら、それも止める。
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn processes_that_left_the_group_are_stopped_when_the_command_ends() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let script = "timeout 300 sh -c 'echo $$ > a; exec sleep 300' >/dev/null 2>&1 &\n\
            setsid sh -c 'echo $$ > b; exec sleep 300' >/dev/null 2>&1 &\n\
            while [ ! -s a ] || [ ! -s b ]; do sleep 0.02; done; cat a b";
        for timeout in [None, Some(2)] {
            let _ = std::fs::remove_file(t.root.join("a"));
            let _ = std::fs::remove_file(t.root.join("b"));
            let script = match timeout {
                None => script.to_owned(),
                Some(_) => format!("{script}; sleep 300"),
            };
            let mut payload = request(&t.root, &script, None);
            if let Some(seconds) = timeout {
                payload["timeout_seconds"] = json!(seconds);
            }
            let run = run_to_end(&policy, payload).await;
            let pids: Vec<i32> = String::from_utf8(run.output())
                .unwrap()
                .lines()
                .map(|line| line.trim().parse().unwrap())
                .collect();
            assert_eq!(pids.len(), 2);
            for pid in pids {
                assert!(gone(pid).await, "a detached process was left running");
            }
        }
    }

    #[tokio::test]
    async fn dropping_the_run_as_a_cancel_or_runner_shutdown_kills_the_tree() {
        let t = tree();
        let policy = Arc::new(policy(&[&t.root]));
        let (tx, mut rx) = mpsc::channel(64);
        let payload = request(&t.root, "setsid sleep 300 & echo $!; wait", None);
        let task = {
            let policy = policy.clone();
            tokio::spawn(async move { run(&tx, 9, &policy, &payload).await })
        };
        // 起動して、背景の pid が出るまで待つ。
        let mut seen = Vec::new();
        let pid = loop {
            let Some(Event::Read(Ok(Some(frame)))) = rx.recv().await else {
                panic!("the command ended early");
            };
            if frame.envelope.kind == "command_output" {
                seen.extend(
                    serde_json::from_value::<Output>(frame.payload().unwrap())
                        .unwrap()
                        .decode()
                        .unwrap(),
                );
                if let Ok(pid) = String::from_utf8_lossy(&seen).trim().parse::<i32>() {
                    break pid;
                }
            }
        };
        assert!(alive(pid));
        // 取消 (`command_cancel`) は、runner が future を捨てる形で効く。
        task.abort();
        let _ = task.await;
        assert!(gone(pid).await, "the tree survived the cancel");
    }

    #[tokio::test]
    async fn output_past_the_limit_is_cut_to_the_head_and_a_marked_tail() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let total = 2_000_000usize;
        let mut payload = request(
            &t.root,
            &format!("head -c {total} /dev/zero | tr '\\0' 'a'; printf 'THE-END'"),
            None,
        );
        payload["output_limit_bytes"] = json!(1000);
        let run = run_to_end(&policy, payload).await;
        let exit = run.last();
        assert_eq!(exit["status"], "exited");
        let dropped = exit["dropped_bytes"].as_u64().unwrap();
        let output = run.output();
        let text = String::from_utf8(output.clone()).unwrap();
        // 先頭の 1000 バイト + 欠けの印 + 末尾。全体より小さく、末尾の `THE-END` は残る。
        assert!(text.starts_with(&"a".repeat(1000)));
        assert!(text.contains("bytes omitted"));
        assert!(text.ends_with("THE-END"));
        // 捨てた分と送った分 (印を除く) で、出た全部になる。
        let marks: usize = text
            .match_indices("\n[... ")
            .map(|(at, _)| text[at..].find("...]\n").unwrap() + "...]\n".len())
            .sum();
        assert_eq!(
            dropped as usize + output.len() - marks,
            total + "THE-END".len()
        );
        assert!(output.len() < total / 2, "{}", output.len());
    }

    /// 上限を過ぎたあとも、あとから出たものが、コマンドが動いている間に Host へ届く (末尾が固まらない)。
    #[tokio::test]
    async fn output_after_the_limit_keeps_arriving_while_the_command_runs() {
        let t = tree();
        let policy = Arc::new(policy(&[&t.root]));
        let (tx, mut rx) = mpsc::channel(256);
        let mut payload = request(
            &t.root,
            // 上限を使い切り、しばらくしてから印を出し、そのあとも動き続ける。
            "head -c 300000 /dev/zero | tr '\\0' 'a'; sleep 1.5; echo LATE-MARKER; sleep 20",
            None,
        );
        payload["output_limit_bytes"] = json!(1000);
        let task = {
            let policy = policy.clone();
            tokio::spawn(async move { run(&tx, 9, &policy, &payload).await })
        };
        let mut seen = Vec::new();
        let found = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let Some(Event::Read(Ok(Some(frame)))) = rx.recv().await else {
                    return false;
                };
                assert_ne!(frame.envelope.kind, "command_exit", "ended too early");
                if frame.envelope.kind == "command_output" {
                    seen.extend(
                        serde_json::from_value::<Output>(frame.payload().unwrap())
                            .unwrap()
                            .decode()
                            .unwrap(),
                    );
                    if String::from_utf8_lossy(&seen).contains("LATE-MARKER") {
                        return true;
                    }
                }
            }
        })
        .await;
        assert_eq!(found, Ok(true), "the late output never arrived");
        task.abort();
        let _ = task.await;
    }

    #[tokio::test]
    async fn output_within_the_limit_arrives_in_order_in_bounded_frames() {
        let t = tree();
        let policy = policy(&[&t.root]);
        let run = run_to_end(&policy, request(&t.root, "seq 1 20000", None)).await;
        let text = String::from_utf8(run.output()).unwrap();
        let expected: String = (1..=20000).map(|n| format!("{n}\n")).collect();
        assert_eq!(text, expected);
        assert_eq!(run.last()["dropped_bytes"], 0);
        assert!(
            run.frames
                .iter()
                .filter(|f| f.envelope.kind == "command_output")
                .all(|f| f.body.len() < 64 * 1024)
        );
    }
}
