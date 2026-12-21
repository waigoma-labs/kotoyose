//! Child への `model_list` の時間まわり (再接続の間隔・同時数・指定した接続だけの取り直し)。
//! 時計を進めて確かめるので、偽 Child は同じプロセスの mpsc で動かす。
use super::*;
use crate::{AdminAuthConfig, child_hub::ChildHelloInfo};
use kotoyose_domain::ConfigV2;
use kotoyose_protocol::Frame;
use kotoyose_storage::StoragePool;
use std::collections::HashMap;

/// 偽 Child が受けた要求の `driver` の並び。
type Requests = Arc<Mutex<Vec<String>>>;

fn state(connections: &str) -> Arc<AppState> {
    let config = ConfigV2::from_yaml_str(&format!("version: 2\nconnections:\n{connections}"))
        .unwrap_or_else(|error| panic!("{error}"));
    AppState::with_drivers(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("u", Some("p".into())),
        None,
        HashMap::new(),
    )
}

/// `answer` が true なら一覧を返し、false なら黙る。
fn connect(state: &Arc<AppState>, answer: bool) -> Requests {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(64);
    state.child_hub.register_child_with_info(
        "win",
        tx,
        Some(ChildHelloInfo {
            features: vec![MODEL_LIST_FEATURE.into()],
            ..ChildHelloInfo::default()
        }),
    );
    let requests = Requests::default();
    let (log, hub) = (requests.clone(), state.child_hub.clone());
    tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if frame.kind != model_list_kinds::LIST {
                continue;
            }
            log.lock()
                .unwrap()
                .push(frame.payload["driver"].as_str().unwrap().to_owned());
            if answer {
                let _ = hub
                    .handle_incoming_frame(
                        "win",
                        Frame {
                            stream: frame.stream,
                            kind: model_list_kinds::LIST_RESULT.into(),
                            payload: json!({"models": [{"id": "m"}]}),
                        },
                    )
                    .await;
            }
        }
    });
    requests
}

const CODEX: &str =
    "  codex-win: {driver: codex, provider: codex, on: 'child:win', auth: {kind: subscription}}\n";
const CLAUDE: &str = "  claude-win: {driver: claude, provider: claude, on: 'child:win', auth: {kind: subscription}}\n";
const CURSOR: &str = "  cursor-win: {driver: acp, provider: cursor-cli, on: 'child:win', auth: {kind: subscription}}\n";

async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_within_a_minute_of_a_success_does_not_ask_again() {
    let state = state(CODEX);
    let requests = connect(&state, true);
    child_connected(&state, "win");
    settle().await;
    assert_eq!(requests.lock().unwrap().len(), 1);

    // 再接続が続いても、直近に成功していれば取り直さない。
    child_connected(&state, "win");
    settle().await;
    tokio::time::advance(Duration::from_secs(30)).await;
    child_connected(&state, "win");
    settle().await;
    assert_eq!(requests.lock().unwrap().len(), 1);

    // 1 分を過ぎたら、再接続で取り直す。
    tokio::time::advance(Duration::from_secs(31)).await;
    child_connected(&state, "win");
    settle().await;
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn reconnects_arriving_together_collapse_into_one_request() {
    let state = state(CODEX);
    let requests = connect(&state, true);
    child_connected(&state, "win");
    child_connected(&state, "win");
    child_connected(&state, "win");
    settle().await;
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_recent_failure_does_not_stop_the_reconnect_refetch() {
    let state = state(CODEX);
    let requests = connect(&state, false);
    // 黙る Child: 25 秒で時間切れ (失敗) になる。
    child_connected(&state, "win");
    tokio::time::sleep(Duration::from_secs(26)).await;
    assert_eq!(requests.lock().unwrap().len(), 1);
    child_connected(&state, "win");
    settle().await;
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn recheck_asks_only_the_named_connection() {
    let state = state(&format!("{CODEX}{CLAUDE}"));
    let requests = connect(&state, true);
    let (_, errors) = refresh(&state).await;
    assert!(errors.is_empty());
    assert_eq!(requests.lock().unwrap().len(), 2);
    requests.lock().unwrap().clear();
    // 止めた時計では「要求より後の結果」と区別できないので、進めてから再確認する。
    tokio::time::advance(Duration::from_millis(1)).await;

    recheck(&state, Some("claude-win")).await;
    settle().await;
    assert_eq!(*requests.lock().unwrap(), ["claude"]);
    tokio::time::advance(Duration::from_millis(1)).await;
    recheck(&state, Some("no-such")).await;
    settle().await;
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn one_child_gets_at_most_two_requests_at_a_time() {
    let state = state(&format!("{CODEX}{CLAUDE}{CURSOR}"));
    // 黙る Child で、要求が溜まる様子を見る。
    let requests = connect(&state, false);
    recheck(&state, None).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(requests.lock().unwrap().len(), 2);
    // 先の 2 件が時間切れで枠を返すと、3 件目が送られる。
    tokio::time::sleep(Duration::from_secs(26)).await;
    assert_eq!(requests.lock().unwrap().len(), 3);
}
