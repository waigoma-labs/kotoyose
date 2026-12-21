//! `child_auto` の計画を、設定と `children.json` に適用する (hello・作り直す・purge)。
//!
//! 順番はどの経路でも同じ。
//! 1. `state.config.write()` を取る (設定を書く他の経路と直列にする)。
//! 2. hello なら `child_hub.is_current` で世代を確かめる (古い hello は何もしない)。
//! 3. `children.json` の記録と、今の設定から計画を作る。
//! 4. 設定が変わるなら `commit_config`。**成功してから** `children.json` の記録を保存する。
//!    commit が失敗したら記録は変えない (次の hello で「手で消された」と誤判定しないため)。
use crate::{
    AppState,
    child_auto::{Adapters, AutoRecord, Note, NoteKind, Plan, purge, reconcile, recreate, resync},
    child_registry::ChildRegistry,
    error::AppError,
};
use axum::http::StatusCode;
use kotoyose_domain::ConfigV2;
use serde_json::{Value, json};
use std::sync::Arc;

/// hello (または `children.json` の Child の記録) から、adapter の一覧と workspace_roots を取り出す。
/// `adapters` が無い古い Child は `None` (「一覧が分からない」)。
/// roots は `child_registry::touch` と同じく `workspace_policy.workspace_roots` を優先する。
pub(crate) fn hello_inputs(hello: &Value) -> (Option<Vec<String>>, Vec<String>) {
    let strings = |value: Option<&Value>| -> Option<Vec<String>> {
        Some(
            value?
                .as_array()?
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect(),
        )
    };
    let roots = strings(hello.pointer("/workspace_policy/workspace_roots"))
        .or_else(|| strings(hello.get("workspace_roots")))
        .unwrap_or_default();
    (strings(hello.get("adapters")), roots)
}

fn registry(state: &AppState) -> Option<Arc<ChildRegistry>> {
    state
        .child_registry
        .read()
        .expect("child registry slot")
        .clone()
}

fn load_record(registry: &ChildRegistry, child: &str) -> AutoRecord {
    registry
        .auto(child)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn reported(adapters: &Option<Vec<String>>) -> Adapters<'_> {
    adapters
        .as_deref()
        .map_or(Adapters::NotReported, Adapters::Reported)
}

fn enabled(config: &ConfigV2) -> bool {
    // 検証済みの設定なので不正な値は無いが、読めなければ既定 (on) にする。
    config.child_auto_connections().unwrap_or(true)
}

fn remember(state: &AppState, child: &str, notes: Vec<Note>) {
    state
        .child_auto_notes
        .lock()
        .expect("child auto notes")
        .insert(child.to_owned(), notes);
}

/// 計画を適用する。設定の書き込みロック (`config`) を持ったまま呼ぶ。
/// 戻りは Children の詳細に出す理由。commit が失敗したら記録は保存せずエラーを返す。
async fn apply(
    state: &Arc<AppState>,
    registry: &Arc<ChildRegistry>,
    child: &str,
    config: &mut ConfigV2,
    plan: Plan,
) -> Result<Vec<Note>, AppError> {
    let Plan {
        config: next,
        record,
        notes,
        config_changed,
        record_changed,
    } = plan;
    if config_changed {
        match state.commit_config(next).await {
            Ok(committed) => *config = committed,
            Err(error) => {
                remember(
                    state,
                    child,
                    vec![Note {
                        kind: NoteKind::Rejected,
                        subject: Some(child.to_owned()),
                        message: "Could not save the settings, so nothing was changed.".into(),
                    }],
                );
                return Err(error);
            }
        }
    }
    let created = notes.iter().any(|note| note.kind == NoteKind::Created);
    remember(state, child, notes.clone());
    if record_changed {
        let value = (record != AutoRecord::default()).then(|| json!(record));
        save_auto(registry, child, value).await?;
    }
    if created {
        // 作った接続の一覧を裏で取りに行く (待たない)。ロックは呼び出し元が離してから動く。
        crate::cli_listing::child_connected(state, child);
    }
    Ok(notes)
}

/// `children.json` の記録を保存する。同期の fsync なので `spawn_blocking` に出し、失敗したら 1 回だけやり直す。
/// 設定は commit 済みなので、それでも失敗したら warn を残してエラーを返す。記録だけが古いまま残る。
/// - 作成のとき: 次の適用で、設定にある接続を「既にある」として扱うので重複しない (記録は追いつく)。
/// - 削除のとき: 設定から消えたのに記録に残るので、次の hello で「手で消された」と誤判定して
///   dismissed になりうる (その provider は「作り直す」で戻すまで作られない)。
async fn save_auto(
    registry: &Arc<ChildRegistry>,
    child: &str,
    value: Option<Value>,
) -> Result<(), AppError> {
    let mut last = None;
    for _ in 0..2 {
        let (registry, child, value) = (registry.clone(), child.to_owned(), value.clone());
        match tokio::task::spawn_blocking(move || registry.set_auto(&child, value)).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => last = Some(error.to_string()),
            Err(error) => last = Some(error.to_string()),
        }
    }
    tracing::warn!(
        child,
        error = last.as_deref().unwrap_or(""),
        "could not save the Child auto record"
    );
    Err(AppError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "child auto record write failed",
    ))
}

/// hello の後に裏で走らせる。mTLS のループは止めず、失敗はログに残す。
pub(crate) fn spawn_hello(state: &Arc<AppState>, child: &str, generation: &str, hello: &Value) {
    let (adapters, roots) = hello_inputs(hello);
    let state = state.clone();
    let (child, generation) = (child.to_owned(), generation.to_owned());
    tokio::spawn(async move {
        if let Err(error) = on_hello(&state, &child, &generation, adapters, roots).await {
            tracing::warn!(child = %child, error = %error.detail, "Child auto connections failed");
        }
        state
            .child_auto_runs
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
}

/// hello を受けたときの適用。古い世代の hello・設定が off のときは何もしない。
pub(crate) async fn on_hello(
    state: &Arc<AppState>,
    child: &str,
    generation: &str,
    adapters: Option<Vec<String>>,
    roots: Vec<String>,
) -> Result<(), AppError> {
    let Some(registry) = registry(state) else {
        return Ok(());
    };
    let mut config = state.config.write().await;
    if !state.child_hub.is_current(child, generation) || !enabled(&config) {
        return Ok(());
    }
    let record = load_record(&registry, child);
    let plan = reconcile(&config, child, reported(&adapters), &roots, &record);
    apply(state, &registry, child, &mut config, plan).await?;
    Ok(())
}

/// `children.json` の Child の記録から、保存済みの hello の入力を取り出す。
/// 一度も接続していない (登録し直した) Child の adapters は空の初期値なので、一覧が分からない扱いにする。
fn saved_inputs(saved: &Value) -> (Option<Vec<String>>, Vec<String>) {
    if saved["last_heartbeat"].is_null() {
        (None, Vec::new())
    } else {
        hello_inputs(saved)
    }
}

/// 設定を off から on に戻したとき、接続中の Child に保存済みの hello で作成をやり直す。
/// 手で消した扱い (dismissed) は外さず、消しもしない (その hello は既に数えられているかもしれない)。
/// 失敗は Child ごとにログへ残し、他の Child は続ける。
/// 呼び出し元 (設定の API) は待たずに裏へ回す。終わったら `child_auto_runs` を 1 つ増やす。
pub(crate) async fn resync_connected(state: &Arc<AppState>) {
    for child in state.child_hub.names() {
        if let Err(error) = resync_child(state, &child).await {
            tracing::warn!(child = %child, error = %error.detail, "Child auto connections failed");
        }
    }
    state
        .child_auto_runs
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

async fn resync_child(state: &Arc<AppState>, child: &str) -> Result<(), AppError> {
    let Some(registry) = registry(state) else {
        return Ok(());
    };
    let mut config = state.config.write().await;
    let Some(saved) = registry.child(child) else {
        return Ok(());
    };
    // 切れた・失効した Child、設定が (また) off の間は何もしない。
    if saved["revoked"] == true
        || !enabled(&config)
        || !state.child_hub.names().iter().any(|name| name == child)
    {
        return Ok(());
    }
    let (adapters, roots) = saved_inputs(&saved);
    let record = load_record(&registry, child);
    let plan = resync(&config, child, reported(&adapters), &roots, &record);
    apply(state, &registry, child, &mut config, plan).await?;
    Ok(())
}

/// 「作り直す」。dismissed を外し、`children.json` に保存済みの adapters / workspace_roots で今すぐ計画を適用する。
/// Child は再接続しないので、hello は待たない。未接続でも動く。
pub(crate) async fn recreate_child(state: &Arc<AppState>, child: &str) -> Result<Value, AppError> {
    let not_found = || AppError::new(StatusCode::NOT_FOUND, "child not found");
    let registry = registry(state).ok_or_else(not_found)?;
    let mut config = state.config.write().await;
    let saved = registry.child(child).ok_or_else(not_found)?;
    if saved["revoked"] == true {
        return Err(AppError::new(StatusCode::CONFLICT, "child is revoked"));
    }
    if !enabled(&config) {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "child auto connections are turned off",
        ));
    }
    let (adapters, roots) = saved_inputs(&saved);
    let record = load_record(&registry, child);
    let plan = recreate(&config, child, reported(&adapters), &roots, &record);
    apply(state, &registry, child, &mut config, plan).await?;
    drop(config);
    Ok(view_of(state, &registry, child))
}

/// Child の削除 (purge) の前に、自動で作った接続と place を片付ける。失効済みの Child だけが対象。
/// 設定が off でも、記録にある (自動で作った) ものは同じ条件で片付ける。
/// 設定の保存に失敗したらエラーを返し、呼び出し元は Child の記録を消さない。
pub(crate) async fn purge_child(state: &Arc<AppState>, child: &str) -> Result<Vec<Note>, AppError> {
    let Some(registry) = registry(state) else {
        return Ok(Vec::new());
    };
    let mut config = state.config.write().await;
    // 無い・失効していない Child は、呼び出し元の `purge_revoked` が 404 / 409 で断る。
    if registry
        .child(child)
        .is_none_or(|saved| saved["revoked"] != true)
    {
        return Ok(Vec::new());
    }
    let record = load_record(&registry, child);
    let plan = purge(&config, &record);
    apply(state, &registry, child, &mut config, plan).await
}

/// Child を削除したあと、メモリの理由を捨てる。
pub(crate) fn forget(state: &AppState, child: &str) {
    state
        .child_auto_notes
        .lock()
        .expect("child auto notes")
        .remove(child);
}

/// 管理 API に出す自動作成の状態。`auto` は `children.json` の記録 (hash は出さない)。
pub(crate) fn auto_view(auto: Option<&Value>, notes: &[Note], enabled: bool) -> Value {
    let record: AutoRecord = auto
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    json!({
        "enabled": enabled,
        "connections": record
            .connections
            .iter()
            .map(|(name, entry)| (name.clone(), json!({"provider": entry.provider})))
            .collect::<serde_json::Map<_, _>>(),
        "place": record.place.as_ref().map(|place| json!({"name": place.name})),
        "dismissed_providers": record.dismissed_providers,
        "place_dismissed": record.place_dismissed,
        "notes": notes,
    })
}

fn view_of(state: &AppState, registry: &ChildRegistry, child: &str) -> Value {
    let notes = state
        .child_auto_notes
        .lock()
        .expect("child auto notes")
        .get(child)
        .cloned()
        .unwrap_or_default();
    auto_view(registry.auto(child).as_ref(), &notes, true)
}

/// Children の一覧の各項目に足す、自動作成の状態。
pub(crate) fn view_for(state: &AppState, child: &Value, enabled: bool) -> Value {
    let notes = child["name"]
        .as_str()
        .and_then(|name| {
            state
                .child_auto_notes
                .lock()
                .expect("child auto notes")
                .get(name)
                .cloned()
        })
        .unwrap_or_default();
    auto_view(child.get("auto"), &notes, enabled)
}

pub(crate) fn auto_enabled(config: &ConfigV2) -> bool {
    enabled(config)
}

#[cfg(test)]
#[path = "child_auto_apply_tests.rs"]
mod tests;
