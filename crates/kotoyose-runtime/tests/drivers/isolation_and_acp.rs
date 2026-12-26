#![cfg(unix)]
use super::common::*;
use kotoyose_domain::{AuthConfig, Surface};
use kotoyose_runtime::{AcpDriver, AgentDriver, RuntimeDispatcher, isolation};
use std::os::unix::fs::PermissionsExt;

#[cfg(target_os = "linux")]
#[test]
fn sandbox_mounts_and_invalid_paths() {
    if !isolation::bwrap_available() {
        return;
    }
    let cwd = tempfile::tempdir().unwrap();
    let auth = tempfile::tempdir().unwrap();
    for (surface, mount) in [
        (Surface::Read, "--ro-bind"),
        (Surface::Write, "--bind"),
        (Surface::Full, "--bind"),
    ] {
        let cmd = isolation::isolated_command(
            "/bin/echo",
            &["hello".into()],
            cwd.path().to_str(),
            surface,
            auth.path().to_str(),
        )
        .unwrap();
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let cwd = cwd
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let auth = auth
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(args.windows(3).any(|a| a == [mount, &cwd, &cwd]));
        assert!(args.windows(3).any(|a| a == ["--bind", &auth, &auth]));
        assert!(args.windows(2).any(|a| a == ["--chdir", &cwd]));
        assert!(args.windows(2).any(|a| a == ["--tmpfs", "/"]));
        assert!(args.iter().any(|a| a == "--unshare-all"));
    }
    assert!(
        isolation::isolated_command("/nonexistent/binary", &[], None, Surface::Read, None).is_err()
    );
    assert!(
        isolation::isolated_command(
            "/bin/echo",
            &[],
            Some("/nonexistent/cwd"),
            Surface::Read,
            None
        )
        .is_err()
    );
}

#[cfg(target_os = "linux")]
const SHOWN: &str = "11111111-1111-4111-8111-111111111111";
#[cfg(target_os = "linux")]
const HIDDEN: &str = "22222222-2222-4222-8222-222222222222";

/// 添付の置き場 `<root>/<id>` を 2 つと、置き場の外のフォルダを 1 つ作る。
#[cfg(target_os = "linux")]
fn inbox(base: &std::path::Path) -> (kotoyose_runtime::FileDirs, std::path::PathBuf) {
    let root = base.join("inbox");
    let shown = root.join(SHOWN);
    let hidden = root.join(HIDDEN);
    let outside = base.join("outside");
    for dir in [&shown, &hidden, &outside] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("data.txt"), "payload").unwrap();
    }
    let files = kotoyose_runtime::FileDirs {
        root,
        dirs: vec![shown],
    };
    (files, outside)
}

#[cfg(target_os = "linux")]
fn sandbox(
    script: &str,
    cwd: Option<&str>,
    files: &kotoyose_runtime::FileDirs,
) -> Result<tokio::process::Command, kotoyose_runtime::RuntimeError> {
    isolation::isolated_command_in(
        "/bin/sh",
        &["-c".into(), script.into()],
        cwd,
        None,
        Surface::Write,
        None,
        &[],
        None,
        files,
    )
}

#[cfg(target_os = "linux")]
#[test]
fn attached_folders_are_bound_read_only_at_their_own_path() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let (files, outside) = inbox(&base);
    let shown = files.dirs[0].to_str().unwrap().to_owned();
    // 作業フォルダが置き場を含んでいても、後から読み取り専用で重ねる。
    let cmd = sandbox("true", base.to_str(), &files).unwrap();
    let args: Vec<_> = cmd
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let at = |mount: &str, path: &str| {
        args.windows(3)
            .position(|a| a == [mount, path, path])
            .unwrap_or_else(|| panic!("{mount} {path}: {args:?}"))
    };
    assert!(at("--bind", base.to_str().unwrap()) < at("--ro-bind", &shown));

    let link = files.root.join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    // file-id の名前でないフォルダは、置き場の直下でも見せない。
    let named = files.root.join("shown");
    std::fs::create_dir(&named).unwrap();
    for invalid in [
        outside,
        link,
        named,
        files.root.join("33333333-3333-4333-8333-333333333333"),
        files.root.clone(),
        files.dirs[0].join("data.txt"),
        files.dirs[0].join("..").join(HIDDEN),
    ] {
        let files = kotoyose_runtime::FileDirs {
            root: files.root.clone(),
            dirs: vec![invalid.clone()],
        };
        assert!(sandbox("true", None, &files).is_err(), "{invalid:?}");
    }

    // 状態フォルダの目印の名前は、添付としてなら見せる。置き場そのものにあれば断る。
    for name in ["master.key", "host.secret", "auth.json", "child"] {
        std::fs::write(files.dirs[0].join(name), "x").unwrap();
        assert!(sandbox("true", None, &files).is_ok(), "{name}");
    }
    std::fs::write(files.root.join("master.key"), "x").unwrap();
    assert!(sandbox("true", None, &files).is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn real_bwrap_reads_attached_files_but_cannot_write_them() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let (files, outside) = inbox(&base);
    // 受け取り終えたものと同じ権限と、状態フォルダの目印の名前。
    let key = files.dirs[0].join("master.key");
    std::fs::write(&key, "attached").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in [(&key, 0o400), (&files.dirs[0], 0o500)] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }
    let shown = files.dirs[0].display();
    let hidden = files.root.join(HIDDEN);
    let hidden = hidden.display();
    let outside = outside.display();
    let script = format!(
        "cat '{shown}/data.txt' || exit 1
         cat '{shown}/master.key' >/dev/null || exit 1
         (echo x >> '{shown}/data.txt') 2>/dev/null && exit 2
         (touch '{shown}/new') 2>/dev/null && exit 3
         (rm -f '{shown}/data.txt') 2>/dev/null && exit 4
         (chmod 700 '{shown}/data.txt') 2>/dev/null && exit 5
         test -e '{hidden}' && exit 6
         test -e '{outside}' && exit 7
         exit 0"
    );
    let output = sandbox(&script, None, &files)
        .unwrap()
        .output()
        .await
        .unwrap();
    // 一時フォルダを消せるように戻す。
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&files.dirs[0], std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        && (error.contains("Operation not permitted")
            || error.contains("No permissions to create new namespace")
            || error.contains("Creating new namespace failed"))
    {
        eprintln!("bwrap execution unavailable: {error}");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{error}");
    assert_eq!(output.stdout, b"payload");
    assert_eq!(
        std::fs::read_to_string(files.dirs[0].join("data.txt")).unwrap(),
        "payload"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn real_bwrap_echo() {
    if !isolation::bwrap_available() {
        return;
    }
    let output =
        isolation::isolated_command("/bin/echo", &["hello".into()], None, Surface::Read, None)
            .unwrap()
            .output()
            .await
            .unwrap();
    // CI やコンテナでは bwrap がインストール済みでも user namespace が禁止される。
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        if error.contains("Operation not permitted")
            || error.contains("No permissions to create new namespace")
            || error.contains("Creating new namespace failed")
        {
            eprintln!("bwrap execution unavailable: {error}");
            return;
        }
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"hello\n");
}

#[cfg(target_os = "linux")]
#[test]
fn sandbox_binds_launcher_and_target_parents() {
    if !isolation::bwrap_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(".local/bin");
    let target = dir.path().join("package");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    let executable = target.join("cli");
    std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = bin.join("agent");
    std::os::unix::fs::symlink(&executable, &link).unwrap();
    let cmd = isolation::isolated_command(link.to_str().unwrap(), &[], None, Surface::Read, None)
        .unwrap();
    let args: Vec<_> = cmd.as_std().get_args().collect();
    for parent in [&bin, &target] {
        assert!(args.windows(3).any(|a| a[0] == "--ro-bind"
            && a[1] == parent.as_os_str()
            && a[2] == parent.as_os_str()));
    }
    assert_eq!(args.last().unwrap(), &link.as_os_str());
}

#[cfg(target_os = "linux")]
#[test]
fn sandbox_execs_target_when_launcher_resolves_through_symlinked_directory() {
    // Codex 公式インストーラーの形: ~/.local/bin/codex -> .../standalone/current/bin/codex、
    // current -> releases/<ver>。sandbox には実体の bin しか bind されないため実体を実行する。
    if !isolation::bwrap_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(".local/bin");
    let release = dir.path().join("pkg/releases/1.0/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&release).unwrap();
    let executable = release.join("cli");
    std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(
        dir.path().join("pkg/releases/1.0"),
        dir.path().join("pkg/current"),
    )
    .unwrap();
    let link = bin.join("cli");
    std::os::unix::fs::symlink(dir.path().join("pkg/current/bin/cli"), &link).unwrap();
    let cmd = isolation::isolated_command(link.to_str().unwrap(), &[], None, Surface::Read, None)
        .unwrap();
    let args: Vec<_> = cmd.as_std().get_args().collect();
    let canonical = executable.canonicalize().unwrap();
    assert_eq!(args.last().unwrap(), &canonical.as_os_str());
    assert!(args.windows(3).any(|a| a[0] == "--ro-bind"
        && a[1] == canonical.parent().unwrap().as_os_str()
        && a[2] == canonical.parent().unwrap().as_os_str()));
}

#[tokio::test]
async fn acp_subscription_environment_and_path() {
    for use_home in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            r#"
home=os.environ['HOME']
assert os.environ['XDG_CONFIG_HOME']==home+'/.config'
assert os.environ['XDG_DATA_HOME']==home+'/.local/share'
assert os.environ['GROK_HOME']==home
assert os.environ['CURSOR_CONFIG_DIR']==home
assert os.environ['PATH']
assert sys.argv[1]==home
v=read();reply(v,{'protocolVersion':1})
v=read();reply(v,{'sessionId':'auth-session','models':{'currentModelId':'test-model','availableModels':[{'modelId':'test-model'}]}})
v=read();reply(v,{'stopReason':'end_turn'})
"#,
        );
        let path = dir.path().to_string_lossy().into_owned();
        let auth = AuthConfig::Subscription {
            config_dir: (!use_home).then(|| path.clone()),
            home: use_home.then(|| path.clone()),
        };
        let command = vec![binary, path];
        let driver = AcpDriver::with_auth(command.clone(), auth.clone());
        success(
            &collect(driver.run_turn(request()).await.unwrap(), None).await,
            Some("auth-session"),
        );
        let mut dispatcher = RuntimeDispatcher::default();
        dispatcher.acp_commands.insert("fake".into(), command);
        let connection = kotoyose_domain::Connection {
            driver: kotoyose_domain::Driver::Acp,
            auth,
            on: kotoyose_domain::Placement::Local,
            provider: Some("fake".into()),
            data_policy: Default::default(),
            show_quota: true,
            artifacts: false,
            env: Default::default(),
        };
        success(
            &collect(
                dispatcher.run_turn(&connection, request()).await.unwrap(),
                None,
            )
            .await,
            Some("auth-session"),
        );
    }
}

#[test]
fn discovery_sets_host_root_and_preserves_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let mut dispatcher = RuntimeDispatcher::default();
    dispatcher
        .acp_commands
        .insert("grok-build".into(), vec!["configured".into()]);
    dispatcher.discover_host_acp_commands(Some(dir.path()));
    assert_eq!(dispatcher.host_acp_data_dir.as_deref(), Some(dir.path()));
    assert_eq!(dispatcher.acp_commands["grok-build"], ["configured"]);
    dispatcher.discover_host_acp_commands(None);
    assert!(dispatcher.host_acp_data_dir.is_none());
    assert_eq!(dispatcher.acp_commands["grok-build"], ["configured"]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sandbox_credentials_and_explicit_mcp_file_mount() {
    if !isolation::bwrap_available() {
        return;
    }
    let auth = tempfile::tempdir().unwrap();
    std::fs::write(auth.path().join("master.key"), "secret").unwrap();
    assert!(matches!(
        isolation::isolated_command("/bin/cat", &[], None, Surface::Read, auth.path().to_str()),
        Err(kotoyose_runtime::RuntimeError::IsolationError(_))
    ));
    for forbidden in [Some("/".to_owned()), std::env::var("HOME").ok()]
        .into_iter()
        .flatten()
    {
        assert!(
            isolation::isolated_command("/bin/cat", &[], None, Surface::Read, Some(&forbidden))
                .is_err()
        );
    }
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "{\"mcpServers\":{}}").unwrap();
    let dst = std::path::Path::new("/run/kotoyose/mcp-config.json");
    let mut cmd = isolation::isolated_command_with_mounts(
        "/bin/cat",
        &[dst.to_string_lossy().into_owned()],
        None,
        Surface::Read,
        None,
        &[(file.path(), dst)],
    )
    .unwrap();
    let args: Vec<_> = cmd
        .as_std()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let tmp = args
        .windows(2)
        .position(|a| a == ["--tmpfs", "/tmp"])
        .unwrap();
    let mount = args
        .windows(3)
        .position(|a| {
            a[0] == "--ro-bind"
                && a[1] == file.path().to_string_lossy()
                && a[2] == dst.to_string_lossy()
        })
        .unwrap();
    assert!(mount > tmp);
    if let Ok(home) = std::env::var("HOME") {
        for forbidden in [
            home.clone(),
            format!("{home}/.local"),
            format!("{home}/.local/share/kotoyose"),
        ] {
            assert!(
                !args
                    .windows(3)
                    .any(|a| a[0] == "--ro-bind" && a[1] == forbidden)
            );
        }
    }
    let output = cmd.output().await.unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        && (error.contains("Operation not permitted")
            || error.contains("No permissions to create new namespace")
            || error.contains("Creating new namespace failed"))
    {
        eprintln!("bwrap execution unavailable: {error}");
        return;
    }
    assert!(output.status.success(), "{error}");
    assert_eq!(output.stdout, b"{\"mcpServers\":{}}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sandbox_binds_only_the_turn_skill_directories_read_only() {
    use kotoyose_domain::SkillsMode;
    use kotoyose_runtime::skills::{SkillTree, prepare};
    if !isolation::bwrap_available() {
        return;
    }
    let cache = tempfile::tempdir().unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = kotoyose_runtime::skills::remove_cache(&self.0);
        }
    }
    let _cleanup = Cleanup(cache.path().to_owned());
    let tree = SkillTree {
        name: "demo".into(),
        description: None,
        files: [
            ("SKILL.md".to_owned(), "skill body".into()),
            ("references/a.md".to_owned(), "ref".into()),
        ]
        .into(),
    };
    // 別の turn の展開はこの turn の sandbox に公開しない。
    let other = SkillTree {
        name: "other".into(),
        description: None,
        files: [("SKILL.md".to_owned(), "other body".into())].into(),
    };
    let other_dir = kotoyose_runtime::skills::materialize(cache.path(), &other).unwrap();
    let prepared = prepare(
        cache.path(),
        std::slice::from_ref(&tree),
        SkillsMode::Index,
        true,
        true,
        &kotoyose_domain::SkillLimits::DEFAULT,
    )
    .unwrap();
    assert_eq!(prepared.mounts.len(), 1);
    let mount = &prepared.mounts[0];
    let target = "/run/kotoyose/skills/demo/SKILL.md";
    assert!(prepared.blocks[0].contains(target));
    let mut cmd = isolation::isolated_command_with_mounts(
        "/bin/cat",
        &[target.into()],
        None,
        Surface::Read,
        None,
        &[(mount.source.as_path(), mount.target.as_path())],
    )
    .unwrap();
    let args: Vec<_> = cmd
        .as_std()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(args.windows(3).any(|a| a[0] == "--ro-bind"
        && a[1] == mount.source.to_string_lossy()
        && a[2] == "/run/kotoyose/skills/demo"));
    let cache_root = cache.path().to_string_lossy();
    let other_root = other_dir.to_string_lossy();
    assert!(
        !args
            .iter()
            .any(|a| *a == cache_root || a.starts_with(other_root.as_ref()))
    );
    // symlink のディレクトリと /run/kotoyose 外への bind は拒否する。
    let link = cache.path().join("link");
    std::os::unix::fs::symlink(&mount.source, &link).unwrap();
    for (src, dst) in [
        (
            link.as_path(),
            std::path::Path::new("/run/kotoyose/skills/x"),
        ),
        (mount.source.as_path(), std::path::Path::new("/usr/share/x")),
        (mount.source.as_path(), std::path::Path::new("relative")),
    ] {
        assert!(
            isolation::isolated_command_with_mounts(
                "/bin/cat",
                &[],
                None,
                Surface::Read,
                None,
                &[(src, dst)],
            )
            .is_err()
        );
    }
    let output = cmd.output().await.unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        && (error.contains("Operation not permitted")
            || error.contains("No permissions to create new namespace")
            || error.contains("Creating new namespace failed"))
    {
        eprintln!("bwrap execution unavailable: {error}");
        return;
    }
    assert!(output.status.success(), "{error}");
    assert_eq!(output.stdout, b"skill body");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn session_projects_are_the_only_persistent_part_of_the_config_dir() {
    if !isolation::bwrap_available() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let dir = kotoyose_runtime::session_store::config_dir(base.path(), "conv", "owner").unwrap();
    std::fs::write(dir.join("settings.json"), "{}").unwrap();
    let script = format!(
        "ls {0} > /tmp/listing; echo kept > {0}/projects/transcript; cat /tmp/listing",
        isolation::SESSION_CONFIG_DIR
    );
    let mut cmd = isolation::isolated_command_with_session(
        "/bin/sh",
        &["-c".into(), script],
        None,
        Surface::Read,
        None,
        &[],
        Some(&dir.join("projects")),
    )
    .unwrap();
    let output = cmd.output().await.unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        && (error.contains("Operation not permitted")
            || error.contains("No permissions to create new namespace")
            || error.contains("Creating new namespace failed"))
    {
        eprintln!("bwrap execution unavailable: {error}");
        return;
    }
    assert!(output.status.success(), "{error}");
    // 設定ファイルは見えず、transcript だけがホストへ残る。
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "projects");
    assert_eq!(
        std::fs::read_to_string(dir.join("projects/transcript"))
            .unwrap()
            .trim(),
        "kept"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn isolated_command_keeps_the_empty_setting_sources_argument() {
    if !isolation::bwrap_available() {
        return;
    }
    let args: Vec<String> = ["--setting-sources", "", "--strict-mcp-config"]
        .map(String::from)
        .into();
    let cmd = isolation::isolated_command_with_session(
        "/bin/sh",
        &args,
        None,
        Surface::Read,
        None,
        &[],
        None,
    )
    .unwrap();
    let argv: Vec<_> = cmd
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let at = argv
        .iter()
        .position(|arg| arg == "--setting-sources")
        .unwrap();
    assert_eq!(argv[at + 1], "");
    assert_eq!(argv[at + 2], "--strict-mcp-config");
}

#[tokio::test]
async fn host_listing_with_an_acp_override_drops_the_acp_argument_and_adds_the_list_one() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("agent");
    // 引数は一覧の引数だけがちょうど 1 つ。`acp` が残っていれば失敗する。
    std::fs::write(
        &binary,
        "#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = --list-models ] || exit 3\nprintf 'composer-2.5 - Composer 2.5\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut dispatcher = RuntimeDispatcher::default();
    dispatcher.acp_commands.insert(
        "cursor".into(),
        vec![binary.to_string_lossy().into_owned(), "acp".into()],
    );
    let connection = kotoyose_domain::Connection {
        driver: kotoyose_domain::Driver::Acp,
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
        on: kotoyose_domain::Placement::Local,
        provider: Some("cursor".into()),
        data_policy: Default::default(),
        show_quota: true,
        artifacts: false,
        env: Default::default(),
    };
    let models = dispatcher.list_cli_models(&connection, &[]).await.unwrap();
    assert_eq!(models[0].id, "composer-2.5");
}

#[tokio::test]
async fn host_listing_with_an_override_without_acp_uses_the_whole_command_as_the_base() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("agent");
    // `acp` の無い上書きは全体がベース。一覧の引数がその後ろに付く。
    std::fs::write(
        &binary,
        "#!/bin/sh\n[ \"$#\" = 2 ] && [ \"$1\" = --flag ] && [ \"$2\" = --list-models ] || exit 3\nprintf 'composer-2.5 - Composer 2.5\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut dispatcher = RuntimeDispatcher::default();
    dispatcher.acp_commands.insert(
        "cursor".into(),
        vec![binary.to_string_lossy().into_owned(), "--flag".into()],
    );
    let connection = kotoyose_domain::Connection {
        driver: kotoyose_domain::Driver::Acp,
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
        on: kotoyose_domain::Placement::Local,
        provider: Some("cursor".into()),
        data_policy: Default::default(),
        show_quota: true,
        artifacts: false,
        env: Default::default(),
    };
    let models = dispatcher.list_cli_models(&connection, &[]).await.unwrap();
    assert_eq!(models[0].id, "composer-2.5");
}

/// 本物の `run_oneshot` は、同じ会話キーにキャッシュがあっても再開せず (`session/new`)、
/// `Done` が返す session id でキャッシュを書き換えない。
#[tokio::test]
async fn run_oneshot_does_not_read_or_write_the_session_cache() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();reply(v,{'protocolVersion':1})
v=read()
assert v['method']=='session/new', v
reply(v,{'sessionId':'fresh-session','models':{'currentModelId':'test-model','availableModels':[{'modelId':'test-model'}]}})
v=read();reply(v,{'stopReason':'end_turn'})
"#,
    );
    let mut dispatcher = RuntimeDispatcher::default();
    dispatcher.acp_commands.insert("fake".into(), vec![binary]);
    let connection = kotoyose_domain::Connection {
        driver: kotoyose_domain::Driver::Acp,
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
        on: kotoyose_domain::Placement::Local,
        provider: Some("fake".into()),
        data_policy: Default::default(),
        show_quota: true,
        artifacts: false,
        env: Default::default(),
    };
    let mut req = request();
    req.oneshot = Some(kotoyose_runtime::OneShotControl);
    dispatcher
        .sessions
        .insert(req.conversation_key.clone(), "stale".into());
    success(
        &collect(
            dispatcher
                .run_oneshot(&connection, req.clone(), &[])
                .await
                .unwrap(),
            None,
        )
        .await,
        Some("fresh-session"),
    );
    assert_eq!(
        dispatcher.sessions.get(&req.conversation_key).as_deref(),
        Some("stale")
    );
}
