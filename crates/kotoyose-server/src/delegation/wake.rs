//! 終了通知に応じて、直近の設定で親の会話を自動起床する。
use super::Delegation;
use crate::{
    ADMIN_OWNER, AppState,
    routes::chat_turn::{Resumption, StartFailure, TurnOrigin, TurnStart, try_start_reserved_turn},
    turns::ConversationLease,
};
use kotoyose_domain::{BackgroundSettings, ConfigV2 as Config, Machine, Placement};
use kotoyose_storage::meta;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

/// 親のターンを同じ条件で再開するための設定の写し。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnSettings {
    pub model: String,
    pub selection: Option<Value>,
    pub reasoning_effort: Option<String>,
    pub cwd: Option<String>,
    pub approvals: bool,
}

impl TurnSettings {
    fn selected(&self, field: &str) -> Option<&str> {
        self.selection.as_ref()?.get(field)?.as_str()
    }

    fn toolset<'a>(&self, config: &'a Config) -> Option<&'a kotoyose_domain::Toolset> {
        self.selected("toolset")
            .and_then(|name| config.toolsets.get(name))
    }

    fn alias<'a>(&self, config: &'a Config) -> Option<&'a kotoyose_domain::Alias> {
        self.selected("model")
            .and_then(|model| config.aliases.get(model))
            .or_else(|| config.aliases.get(&self.model))
    }
}

/// 組み合わせの toolset を優先し、得られない設定は alias と既定値で補う。
pub(crate) fn parent_background(config: &Config, settings: &TurnSettings) -> BackgroundSettings {
    settings
        .selected("toolset")
        .and_then(|name| config.toolsets.get(name))
        .and_then(|toolset| toolset.background.clone())
        .or_else(|| {
            settings
                .alias(config)
                .and_then(|alias| alias.background.clone())
        })
        .unwrap_or_default()
}

/// 連続の自動起床の上限。toolset → alias → 全体の既定 → 30 の順に、フィールド単位で引き継ぐ。
pub(crate) fn effective_auto_wake(config: &Config, settings: &TurnSettings) -> u32 {
    config.effective_auto_wake(settings.toolset(config), settings.alias(config))
}

/// 親の turn の接続が、道具の中身 (承認の求めの名前・入力・判断役の答え) を受け取れるか。起こす前に、次の起床 turn が
/// 受け取る判定 (`command_output_allowed`) を見積もる。通常の turn と同じ解決 (selection・compose・単独の alias・
/// combo の全候補) で接続を求め、どれも `data_policy.allows_capabilities()` のときだけ真。解決できないときは偽。
pub(crate) fn parent_details_allowed(config: &Config, settings: &TurnSettings) -> bool {
    let selection = settings
        .selection
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok());
    crate::routes::chat_candidates::turn_allows_capabilities(
        config,
        &settings.model,
        settings.reasoning_effort.as_deref(),
        selection.as_ref(),
    )
}

/// 選択した place または alias の実行先から Child 名を返す。
pub(crate) fn parent_child_machine(config: &Config, settings: &TurnSettings) -> Option<String> {
    let alias = settings.alias(config);
    let place = settings.selected("place").or_else(|| {
        alias?
            .compose
            .as_ref()
            .map(|compose| compose.place.as_str())
    });
    if let Some(place) = place.and_then(|name| config.places.get(name)) {
        return match &place.on {
            Machine::Host => None,
            Machine::Child(name) => Some(name.clone()),
        };
    }
    match &alias?.place {
        Placement::Child(name) => Some(name.clone()),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct WakeState {
    last: Option<(TurnSettings, u32)>,
    chain_stopped: bool,
    error: Option<String>,
}

impl Delegation {
    /// 管理者の親ターンが起動した時点で設定と連続回数を更新する。
    pub(crate) fn parent_started(
        &self,
        owner: &str,
        key: &str,
        settings: TurnSettings,
        chain: u32,
    ) -> Option<WakeState> {
        if self.is_forgotten(owner, key) {
            return None;
        }
        self.wakes.lock().unwrap().insert(
            (owner.into(), key.into()),
            WakeState {
                last: Some((settings, chain)),
                ..Default::default()
            },
        )
    }

    /// 起動に失敗した親ターンの設定を、会話予約の保持中に元へ戻す。
    pub(crate) fn restore_parent(&self, owner: &str, key: &str, previous: Option<WakeState>) {
        let mut wakes = self.wakes.lock().unwrap();
        let conversation = (owner.into(), key.into());
        if let Some(previous) = previous {
            wakes.insert(conversation, previous);
        } else {
            wakes.remove(&conversation);
        }
    }

    /// 次の送信まで表示する連続上限と起動失敗の状態を返す。
    pub fn wake_status(&self, owner: &str, key: &str) -> (bool, Option<String>) {
        self.wakes
            .lock()
            .unwrap()
            .get(&(owner.into(), key.into()))
            .map(|wake| (wake.chain_stopped, wake.error.clone()))
            .unwrap_or_default()
    }

    pub(super) fn record_wake_error(&self, owner: &str, key: &str, error: String) {
        self.wakes
            .lock()
            .unwrap()
            .entry((owner.into(), key.into()))
            .or_default()
            .error = Some(error);
    }

    /// 何も保留せず失敗も残さない会話の設定を忘れる。次の起床は保存済みの行から読む。
    pub(super) fn prune_wake(&self, owner: &str, key: &str) {
        let conversation = (owner.into(), key.into());
        if self
            .notices
            .lock()
            .unwrap()
            .pending
            .contains_key(&conversation)
        {
            return;
        }
        let mut wakes = self.wakes.lock().unwrap();
        if wakes
            .get(&conversation)
            .is_some_and(|wake| wake.error.is_none() && !wake.chain_stopped)
        {
            wakes.remove(&conversation);
        }
    }

    /// 管理者の会話に起床対象があれば、デタッチ起動を試みる。
    pub fn try_wake(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        owner: &str,
        key: &str,
    ) -> Option<tokio::task::JoinHandle<()>> {
        // 再開を待つ会話の通知は、再開の turn が載せる。
        if owner != ADMIN_OWNER
            || state.work.is_draining()
            || self.resume_pending(key)
            || !self.should_wake(owner, key)
        {
            return None;
        }
        let (delegation, state, owner, key) = (
            self.clone(),
            state.clone(),
            owner.to_owned(),
            key.to_owned(),
        );
        Some(tokio::spawn(async move {
            // 設定を読んでから起動するまで送信や削除を防ぐ。
            match state.turns.reserve(&owner, &key) {
                Ok(lease) => delegation.wake_reserved(state, &owner, &key, lease).await,
                // 親の終端後に `settle` が確かめ直す。見送った事実だけを残す。
                Err(_) => tracing::debug!(
                    conversation = %key,
                    "parent wake deferred: a turn is running in the conversation"
                ),
            }
        }))
    }

    pub(super) async fn wake_reserved(
        &self,
        state: Arc<AppState>,
        owner: &str,
        key: &str,
        lease: ConversationLease,
    ) {
        if state.work.is_draining() || self.resume_pending(key) || !self.should_wake(owner, key) {
            tracing::info!(
                conversation = %key,
                draining = state.work.is_draining(),
                "parent wake skipped: nothing eligible to deliver"
            );
            return;
        }
        let conversation = (owner.to_owned(), key.to_owned());
        let (settings, chain) = match self.last_parent(owner, key).await {
            Ok(last) => last,
            Err(error) => {
                self.record_wake_error(owner, key, error);
                return;
            }
        };
        let (limit, child) = {
            let config = state.config.read().await;
            (
                effective_auto_wake(&config, &settings),
                parent_child_machine(&config, &settings),
            )
        };
        if limit == 0 {
            tracing::info!(conversation = %key, "parent wake skipped: auto_wake limit is 0");
            return;
        }
        if chain >= limit {
            tracing::info!(
                conversation = %key,
                chain,
                limit,
                "parent wake skipped: consecutive wake limit reached"
            );
            let first = !std::mem::replace(
                &mut self
                    .wakes
                    .lock()
                    .unwrap()
                    .entry(conversation)
                    .or_default()
                    .chain_stopped,
                true,
            );
            if first {
                self.record_wake_limit(owner, key, limit, chain).await;
            }
            return;
        }
        let body = serde_json::from_value(json!({
            "model": settings.model,
            "selection": settings.selection,
            "cwd": settings.cwd,
            "reasoning_effort": settings.reasoning_effort,
            "stream": true,
            "messages": [{"role": "user", "content": ""}],
        }));
        let body = match body {
            Ok(body) => body,
            Err(error) => {
                self.record_wake_error(owner, key, error.to_string());
                return;
            }
        };
        let start = TurnStart {
            policy: None,
            owner: owner.into(),
            conversation_key: key.into(),
            body,
            approvals: settings.approvals,
            origin: TurnOrigin::Wake { chain: chain + 1 },
            default_timeout_seconds: None,
        };
        // 起動前の失敗を書き込むまで、次の送信や削除を防ぐ。
        match try_start_reserved_turn(state, start, Some(lease.clone())).await {
            Ok(_) => {}
            Err(StartFailure::Http(error)) => {
                tracing::warn!(?child, reason = %error.detail, "parent wake could not start");
                self.record_wake_error(owner, key, error.detail);
            }
            Err(StartFailure::NothingToDeliver) => tracing::info!(
                conversation = %key,
                "parent wake skipped: no notice was left to deliver"
            ),
            Err(StartFailure::Busy) => tracing::info!(
                conversation = %key,
                "parent wake skipped: the conversation became busy"
            ),
        }
    }

    /// 上限で起こさなかった事実を、親の最後の turn の metadata に残す (Console が履歴に 1 行出す)。
    async fn record_wake_limit(&self, owner: &str, key: &str, limit: u32, count: u32) {
        match self.sessions.latest_parent_turn(owner, key).await {
            Ok(Some(row)) => {
                super::merge_child_metadata(
                    &self.sessions,
                    row.id,
                    &json!({ (meta::WAKE_LIMIT_REACHED): {"limit": limit, "count": count} }),
                )
                .await;
            }
            Ok(None) => {}
            Err(error) => tracing::error!(
                conversation = %key,
                %error,
                "recording the wake limit failed"
            ),
        }
    }

    pub(super) async fn last_parent(
        &self,
        owner: &str,
        key: &str,
    ) -> Result<(TurnSettings, u32), String> {
        if let Some(last) = self
            .wakes
            .lock()
            .unwrap()
            .get(&(owner.into(), key.into()))
            .and_then(|wake| wake.last.clone())
        {
            return Ok(last);
        }
        let row = self
            .sessions
            .latest_parent_turn(owner, key)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("No previous parent turn.")?;
        settings_from_record(&row)
    }
}

/// 保存した起床ターン (と、それを再開したターン) だけが直前の連続回数を引き継ぐ。
pub(super) fn settings_from_record(
    row: &kotoyose_storage::InteractionRecord,
) -> Result<(TurnSettings, u32), String> {
    let settings = serde_json::from_value(row.metadata[meta::TURN_SETTINGS].clone())
        .map_err(|error| format!("Invalid parent turn settings: {error}"))?;
    let origin = row.metadata[meta::TURN_ORIGIN].as_str().unwrap_or_default();
    let chain = if origin == "wake" || Resumption::is_origin(origin) {
        row.metadata[meta::WAKE_CHAIN].as_u64().unwrap_or(0)
    } else {
        0
    };
    Ok((settings, u32::try_from(chain).unwrap_or(u32::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_domain::ConfigV2;

    fn settings() -> TurnSettings {
        TurnSettings {
            model: "boss".into(),
            selection: None,
            reasoning_effort: None,
            cwd: None,
            approvals: false,
        }
    }

    #[test]
    fn an_idle_conversation_keeps_no_wake_entry() {
        let delegation = Delegation::default();
        let notice = |id: &str| crate::delegation::Notice {
            kind: Default::default(),
            task_id: id.into(),
            label: "worker".into(),
            conversation_id: "child".into(),
            status: crate::delegation::TaskStatus::Completed,
            text: String::new(),
            earlier_text_omitted: false,
            error: None,
            worktree: None,
            wake: true,
        };
        delegation.parent_started("admin", "idle", settings(), 0);
        delegation.prune_wake("admin", "idle");
        assert!(delegation.wakes.lock().unwrap().is_empty());

        delegation.parent_started("admin", "pending", settings(), 0);
        delegation.notify("admin", "pending", notice("a"));
        delegation.prune_wake("admin", "pending");
        delegation.parent_started("admin", "failed", settings(), 0);
        delegation.record_wake_error("admin", "failed", "boom".into());
        delegation.prune_wake("admin", "failed");
        assert_eq!(delegation.wakes.lock().unwrap().len(), 2);
    }

    #[test]
    fn compose_parent_honours_its_toolset_background() {
        let mut config = Config::default();
        config.toolsets.insert(
            "manual".into(),
            kotoyose_domain::Toolset {
                background: Some(BackgroundSettings {
                    auto_wake: Some(0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        config.places.insert(
            "remote".into(),
            serde_json::from_value(json!({"on": "child:worker"})).unwrap(),
        );
        let settings = TurnSettings {
            model: "adhoc:test".into(),
            selection: Some(json!({"model": "combo", "toolset": "manual", "place": "remote"})),
            reasoning_effort: None,
            cwd: None,
            approvals: false,
        };
        assert_eq!(effective_auto_wake(&config, &settings), 0);
        assert_eq!(
            parent_child_machine(&config, &settings).as_deref(),
            Some("worker")
        );
    }

    const YAML: &str = "version: 2
connections:
  local: {driver: openai, data_policy: POLICY, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
MORE
models:
  openai/m-fast: {cost: low}
places:
  host: {on: host, cwd: /tmp, roots: [/tmp]}
toolsets:
  coding: {approval: edit-auto-ask}
aliases:
  flat: {connection: local, model: m}
  composed: {compose: {model: openai/m-fast, toolset: coding, place: host}}
pools:
  clean: {candidates: [{model: openai/m-fast}]}
POOLS
";

    /// 接続 `local` のデータポリシーだけを選べる設定。
    fn config(local: &str) -> ConfigV2 {
        ConfigV2::from_yaml_str(
            &YAML
                .replace("POLICY", local)
                .replace("MORE\n", "")
                .replace("POOLS\n", ""),
        )
        .unwrap_or_else(|error| panic!("{error}"))
    }

    /// 学習されうる接続 `other` を足し、`mixed` の combo (候補に `other` を含む) を持つ設定。
    fn mixed_config() -> ConfigV2 {
        ConfigV2::from_yaml_str(
            &YAML
                .replace("POLICY", "no_training")
                .replace(
                    "MORE\n",
                    "  other: {driver: openai, data_policy: training_allowed, auth: {kind: local_llm, base_url: 'http://localhost:9'}}\n",
                )
                .replace(
                    "POOLS\n",
                    "  mixed: {candidates: [{model: openai/m-fast, connection: local}, {model: openai/m-fast, connection: other}]}\n  safe: {candidates: [{model: openai/m-fast, connection: local}]}\n",
                ),
        )
        .unwrap_or_else(|error| panic!("{error}"))
    }

    fn parent(model: &str, selection: Option<Value>) -> TurnSettings {
        TurnSettings {
            model: model.into(),
            selection,
            ..settings()
        }
    }

    /// 承認の求めの道具の中身を、親の接続が受け取れるか。通常の turn と同じ解決 (単独の alias・compose・直接選んだ
    /// モデル・combo の全候補) で見て、どの候補も `allows_capabilities()` のときだけ真。解決できないときは偽。
    #[test]
    fn the_parent_details_follow_the_connections_the_parent_turn_really_uses() {
        let chosen =
            |model: &str| Some(json!({"model": model, "toolset": "coding", "place": "host"}));
        let safe = config("no_training");
        let open = config("training_allowed");
        for (label, settings) in [
            ("a flat alias", parent("flat", None)),
            ("a compose alias", parent("composed", None)),
            (
                "a model chosen in the Console",
                parent("adhoc", chosen("openai/m-fast")),
            ),
            (
                "a combo chosen in the Console",
                parent("adhoc", chosen("clean")),
            ),
        ] {
            assert!(parent_details_allowed(&safe, &settings), "{label}");
            assert!(!parent_details_allowed(&open, &settings), "{label}");
        }
        // combo の候補に、学習されうる接続が 1 つでも混ざれば偽。全部が渡せる combo なら真。
        let mixed = mixed_config();
        assert!(!parent_details_allowed(
            &mixed,
            &parent("adhoc", chosen("mixed"))
        ));
        assert!(parent_details_allowed(
            &mixed,
            &parent("adhoc", chosen("safe"))
        ));
        // 解決できない (未知の alias・場所) ときは、確かめられないので偽。
        assert!(!parent_details_allowed(&safe, &parent("nowhere", None)));
        assert!(!parent_details_allowed(
            &safe,
            &parent(
                "adhoc",
                Some(json!({"model": "openai/m-fast", "place": "nowhere"}))
            )
        ));
    }
}
