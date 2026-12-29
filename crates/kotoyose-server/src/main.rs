use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;
use chrono::{DateTime, Utc};
use futures_util::FutureExt;
use kotoyose_domain::ConfigV2;
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{SecretStore, SessionRepository, StorageKind, StoragePool};
use tracing_subscriber::EnvFilter;

#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some("mcp-bridge".as_ref()) {
        return kotoyose_server::mcp_bridge::run_from_env().await;
    }
    let executable = std::env::current_exe()?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("server executable path is not valid UTF-8"))?;
    // 実行中に同じパスへ再ビルドすると、Linux の current_exe は末尾に " (deleted)" が付く。
    // 置き換わった新しいバイナリも mcp-bridge を持つので、元のパスを使う。
    let executable = executable
        .strip_suffix(" (deleted)")
        .map(str::to_owned)
        .unwrap_or(executable);
    kotoyose_runtime::mcp_bridge::set_bridge_command(vec![executable, "mcp-bridge".into()])
        .map_err(|_| anyhow::anyhow!("MCP bridge command already configured"))?;
    let started_at = Utc::now();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kotoyose_server=info,tower_http=info".into()),
        )
        .init();
    let instance = kotoyose_server::instance_id();
    let state = bootstrap(started_at).await?;
    tokio::spawn(kotoyose_server::warm_provider_cache(state.clone()));
    tokio::spawn(kotoyose_server::warm_agent_models(state.clone()));
    tokio::spawn(kotoyose_server::usage_windows::run(state.clone()));
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    validate_bind(&host, &state.auth)?;
    let port: u16 = std::env::var("PORT")
        .unwrap_or_else(|_| "8000".into())
        .parse()
        .context("PORT must be a number")?;
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    state.set_self_url(listener.local_addr()?);
    tracing::info!(%instance, %host, port, "kotoyose server listening");
    let child_home = kotoyose_server::child_mtls::child_home();
    kotoyose_server::child_mtls::initialize(&child_home, &state)?;
    tracing::info!(update_dir = %state.update_dir.display(), "Child update publication directory");
    let update = state.host_update.clone();
    update.spawn_background_checks();
    // 待ち受け開始後に裏で取り込む。起動を待たせない。
    kotoyose_server::spawn_child_update_fetch(&state);
    // 前の実行が残したコマンドの出力を消し、以後は定期的に古いものを消す。
    let leftovers = state.commands.sweep_leftovers();
    if leftovers > 0 {
        tracing::info!(leftovers, "removed command output left by the previous run");
    }
    state.commands.spawn_sweeper();
    let restart = update.clone();
    let commands = state.commands.clone();
    let stopping = state.clone();
    let shutdown = async move {
        tokio::select! {
            () = shutdown_signal() => {}
            () = restart.restart_requested() => {}
        }
        stopping.begin_shutdown();
        // バックグラウンドのコマンドは再起動をまたいで生かさない。孤児を残さずに止める。
        commands.stop_all();
    }
    .shared();
    let child = if let Ok(port) = std::env::var("KOTOYOSE_CHILD_PORT") {
        let port = port
            .parse::<u16>()
            .context("KOTOYOSE_CHILD_PORT must be a port number")?;
        let bind = std::env::var("KOTOYOSE_CHILD_BIND").unwrap_or_else(|_| "0.0.0.0".into());
        let state = state.clone();
        let shutdown = shutdown.clone();
        Some(tokio::spawn(async move {
            let served = kotoyose_server::child_mtls::serve(
                &bind,
                port,
                child_home,
                state.clone(),
                shutdown.clone(),
            )
            .await;
            // 画面から有効にした人には直す手段が画面しか無いので、ここで失敗しても Console は動かし続ける。
            if let Err(error) = &served
                && state.settings_file.is_some()
            {
                tracing::error!(%error, "the port for children could not be used");
                let _ = state.child_listener_error.set(error.to_string());
                shutdown.await;
                return Ok(());
            }
            served
        }))
    } else {
        None
    };
    // 前回の実行で終わった turn が流してよい終わり方だったかは分からないので、溜まった追加メッセージは保留にする。
    kotoyose_server::hold_queues_on_startup(&state)
        .await
        .context("holding the queued messages after the restart failed")?;
    // 再起動で止まった turn を、起床や一覧より先に「再開予定」にする。
    kotoyose_server::delegation::plan_resumes(&state).await;
    // 前の実行で動いていたコマンドは再起動で止まっている。受け付ける前に `lost` にして、残りを止める。
    kotoyose_server::commands::recover(&state).await;
    // 前の実行の受け取り途中と、行の無い添付の実体を消す。
    kotoyose_server::start_file_inbox(&state).await;
    kotoyose_server::start_push(&state).await;
    kotoyose_server::warm_console();
    let router = build_router(state.clone());
    let http = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown)
        .await
    });
    tokio::spawn(kotoyose_server::delegation::run_limit_resumes(
        state.clone(),
    ));
    tokio::spawn(kotoyose_server::delegation::recover(state));
    let serve = async {
        if let Some(child) = child {
            tokio::try_join!(async { child.await? }, async {
                http.await?.map_err(anyhow::Error::from)
            },)?;
        } else {
            http.await??;
        }
        Ok(())
    };
    tokio::pin!(serve);
    tokio::select! {
        biased;
        () = update.restart_requested() => {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), serve).await;
            std::process::exit(75);
        }
        result = &mut serve => result,
    }
}

async fn bootstrap(started_at: DateTime<Utc>) -> anyhow::Result<std::sync::Arc<AppState>> {
    let explicit = std::env::var_os("KOTOYOSE_CONFIG").is_some_and(|path| !path.is_empty());
    let config_path = kotoyose_server::startup::config_path(
        std::env::var_os("KOTOYOSE_CONFIG"),
        std::path::Path::new(""),
        std::env::var_os("XDG_CONFIG_HOME"),
    );
    let config = if config_path.exists() {
        let text = tokio::fs::read_to_string(&config_path)
            .await
            .with_context(|| format!("failed to read {}", config_path.display()))?;
        ConfigV2::from_yaml_str(&text)
            .with_context(|| format!("invalid configuration in {}", config_path.display()))?
    } else if explicit {
        anyhow::bail!("{} does not exist", config_path.display());
    } else {
        // 画面で最初に保存するときに、ここへファイルを作る。
        if let Some(folder) = config_path.parent().filter(|p| !p.as_os_str().is_empty())
            && let Err(error) = std::fs::create_dir_all(folder)
        {
            tracing::warn!(%error, path = %folder.display(), "could not create the configuration folder");
        }
        tracing::info!(path = %config_path.display(), "starting without a configuration; the Console creates it");
        ConfigV2::default()
    };
    let (pool, storage) = kotoyose_server::storage_choice::start().await?;
    if pool.kind() != StorageKind::Memory {
        // DB は Host 1 台で使う前提。起動前から残っている処理中の行を回収する。
        SessionRepository::new(pool.clone())
            .fail_stale_in_progress(started_at, kotoyose_storage::RESTART_REASON)
            .await
            .context("failed to reconcile interrupted turns")?;
    }
    let secrets = load_secrets(&pool).await?;
    tracing::info!(
        storage = pool.kind().as_str(),
        secrets_enabled = secrets.is_some(),
        config = %config_path.display(),
        "kotoyose bootstrap complete"
    );
    let mut state = AppState::new(
        config,
        Some(config_path),
        pool,
        AdminAuthConfig::from_env(),
        secrets,
    );
    let unshared = std::sync::Arc::get_mut(&mut state).context("the state is not shared yet")?;
    unshared.storage = storage;
    unshared.settings_file = std::env::var_os("KOTOYOSE_SETTINGS_FILE").map(Into::into);
    kotoyose_server::persist_admin_sessions(&mut state);
    Ok(state)
}

async fn load_secrets(pool: &StoragePool) -> anyhow::Result<Option<SecretStore>> {
    let named_key = std::env::var("KOTOYOSE_MASTER_KEY_FILE")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let default_key = kotoyose_runtime::home::state_dir().map(|dir| dir.join("master.key"));
    let named = named_key.is_some();
    let key_file = named_key.or(default_key);
    let has_env = std::env::var("KOTOYOSE_SECRETS_KEY")
        .ok()
        .is_some_and(|v| !v.is_empty());
    let path = std::env::var("KOTOYOSE_SECRETS_PATH")
        .ok()
        .filter(|v| !v.trim().is_empty());
    if !has_env && !key_file.as_ref().is_some_and(|f| f.is_file()) {
        // 場所を指定した鍵が無いのは設定の間違いなので、代わりを作らない。
        return match key_file {
            Some(key) if !named && path.is_none() => {
                kotoyose_server::startup::create_secrets(pool, &key, "secrets.json".as_ref()).await
            }
            _ => Ok(None),
        };
    }
    let file = key_file.unwrap_or_default();
    let open = || {
        SecretStore::from_env_or_file(
            path.as_deref().unwrap_or("secrets.json"),
            "KOTOYOSE_SECRETS_KEY",
            &file,
        )
        .context("failed to load secrets master key")
    };
    let store = open()?;
    if path.is_some() || pool.kind() == StorageKind::Memory {
        return Ok(Some(store));
    }
    let database = open()?.with_database(pool.clone());
    database.ensure_schema().await?;
    // DB が無かった頃の Host はファイルに保存した。SQLite の側に 1 件も無い間は、それを使い続ける。
    if pool.kind() == StorageKind::Sqlite
        && std::path::Path::new("secrets.json").exists()
        && database.list_metadata_async().await?.is_empty()
    {
        return Ok(Some(store));
    }
    Ok(Some(database))
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c().map(|_| ());
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
        () = stdin_closed() => {}
    }
    tracing::info!("shutdown signal received");
}

/// Windows の見張り役 (`host-app`) は、窓もシグナルも使えないので、stdin を閉じて終了を頼む。
/// 見張り役が付ける環境変数が無ければ、stdin は見ない。
async fn stdin_closed() {
    if std::env::var("KOTOYOSE_STOP_WITH_STDIN").as_deref() != Ok("1") {
        return std::future::pending().await;
    }
    let (closed, wait) = tokio::sync::oneshot::channel::<()>();
    // 読み取りは取り消せないので、runtime の終了を待たせない自前のスレッドで読む。
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        drop(closed);
    });
    let _ = wait.await;
}

fn validate_bind(host: &str, auth: &AdminAuthConfig) -> anyhow::Result<()> {
    if auth.auth_disabled() && !matches!(host, "127.0.0.1" | "::1" | "localhost") {
        anyhow::bail!("Refusing to bind non-loopback address without KOTOYOSE_TOKEN");
    }
    Ok(())
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    #[test]
    fn unauthenticated_listener_requires_loopback() {
        let disabled = AdminAuthConfig::new("admin", None);
        for host in ["127.0.0.1", "::1", "localhost"] {
            assert!(validate_bind(host, &disabled).is_ok());
        }
        for host in ["0.0.0.0", "::", "198.51.100.5", "localhost.evil"] {
            assert!(validate_bind(host, &disabled).is_err());
            assert!(
                validate_bind(host, &AdminAuthConfig::new("admin", Some("token".into()))).is_ok()
            );
        }
    }
}
