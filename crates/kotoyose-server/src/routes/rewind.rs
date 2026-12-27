use super::chat_context::ExecutionContext;
use super::{handoff, import_fork, sessions_continue::source_rows};
use crate::error::AppError;
use axum::http::StatusCode;
use kotoyose_domain::{Alias, ConfigV2, Driver, Placement};
use kotoyose_protocol::rewind::ForkFrom;
use kotoyose_storage::{ForkKind, ForkMode, HandoffRecord, InteractionRecord};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Plan {
    Empty,
    Carry,
    History,
    Fork(ForkFrom),
}

impl Plan {
    pub(super) fn mode(&self) -> ForkMode {
        match self {
            Self::Carry => ForkMode::Handoff,
            _ => ForkMode::Native,
        }
    }
}

#[derive(Clone, Copy)]
enum Compatibility {
    Matching,
    DifferentTarget,
    MultipleRuntimeSessions,
}

#[derive(Clone, Copy)]
enum CliFork {
    Supported,
    Unavailable,
}

fn decide(
    last: Option<&InteractionRecord>,
    driver: Driver,
    compatibility: Compatibility,
    cli_fork: CliFork,
) -> Plan {
    match (last, driver, compatibility, cli_fork) {
        (None, ..) => Plan::Empty,
        (_, _, Compatibility::DifferentTarget | Compatibility::MultipleRuntimeSessions, _) => {
            Plan::Carry
        }
        (_, Driver::Openai, ..) => Plan::History,
        (
            Some(row),
            Driver::Claude | Driver::Codex,
            Compatibility::Matching,
            CliFork::Supported,
        ) => match (row.runtime(), row.runtime_turn_ref.as_deref()) {
            (Some(session_id), Some(at)) => Plan::Fork(ForkFrom {
                session_id: session_id.into(),
                at: Some(at.into()),
            }),
            _ => Plan::Carry,
        },
        _ => Plan::Carry,
    }
}

fn plan(
    execution: &ExecutionContext,
    name: &str,
    cwd: Option<&str>,
    rows: &[InteractionRecord],
) -> Plan {
    let alias = &execution.config.aliases[name];
    let connection = &execution.config.connections[&alias.connection];
    let Some(source) = rows.last() else {
        return Plan::Empty;
    };
    let expected_model = kotoyose_domain::alias_model_ref(&execution.config, alias);
    let current_source = execution.config.aliases.get(&source.model);
    let same_model = if let Some(model) = source.metadata["rewind_target"]["model"].as_str() {
        model == alias.model
    } else {
        match source.metadata["run_target"]["model_ref"].as_str() {
            Some(model) => Some(model) == expected_model.as_deref(),
            None => {
                source.model == name
                    || expected_model.as_ref().is_some_and(|model| {
                        current_source
                            .and_then(|alias| {
                                kotoyose_domain::alias_model_ref(&execution.config, alias)
                            })
                            .as_ref()
                            == Some(model)
                    })
            }
        }
    };
    // CLI の種類が記録されていない旧ターンでは、現在の接続設定から分岐元を推測しない。
    let same_driver = source.metadata["rewind_target"]["driver"]
        == serde_json::json!(connection.driver)
        || (connection.driver == Driver::Openai
            && source.metadata["rewind_target"]["driver"].is_null()
            && source.provider.as_deref() == Some("openai"));
    // サイドチャットでモデルを選んだ場合は、元の行が同じ接続で動いたなら、モデルが違っても分岐する。
    let same_model = match execution.origin.side() {
        Some(side) if side.switched() => {
            source.metadata["run_target"]["connection"]
                .as_str()
                .or_else(|| source.metadata["run_connection"]["connection"].as_str())
                == Some(alias.connection.as_str())
        }
        _ => same_model,
    };
    let compatible =
        same_model && same_driver && source.metadata["rewind_target"]["cwd"].as_str() == cwd;
    let single_runtime = rows
        .last()
        .is_none_or(|last| rows.iter().all(|row| row.runtime() == last.runtime()));
    let compatibility = match (compatible, single_runtime) {
        (false, _) => Compatibility::DifferentTarget,
        (true, false) => Compatibility::MultipleRuntimeSessions,
        (true, true) => Compatibility::Matching,
    };
    let cli_fork = match &alias.place {
        Placement::Child(child) => match execution
            .state
            .child_hub
            .child_feature(child, kotoyose_protocol::rewind::FEATURE)
        {
            crate::child_hub::ChildFeature::Supported => CliFork::Supported,
            _ => CliFork::Unavailable,
        },
        _ => CliFork::Supported,
    };
    decide(rows.last(), connection.driver, compatibility, cli_fork)
}

pub(super) fn cut(rows: &mut Vec<InteractionRecord>, id: i64) -> Result<String, AppError> {
    let index = rows.iter().position(|row| row.id == id).ok_or_else(|| {
        AppError::new(
            StatusCode::BAD_REQUEST,
            "cut interaction is outside the source conversation",
        )
    })?;
    let preview = rows[index].prompt.chars().take(40).collect();
    rows.truncate(index);
    Ok(preview)
}

/// `id` のターンまで (そのターンを含む) を残す。
pub(super) fn cut_through(rows: &mut Vec<InteractionRecord>, id: i64) -> Result<(), AppError> {
    let index = rows
        .iter()
        .position(|row| row.id == id)
        .ok_or_else(invalid_cut)?;
    rows.truncate(index + 1);
    Ok(())
}

/// 境界を指定しない Fork で、末尾の未完了のターン (実行中・失敗) を外す。分岐点にしないため。
pub(super) fn drop_unfinished_tail(rows: &mut Vec<InteractionRecord>) {
    while rows.last().is_some_and(|row| row.status != "completed") {
        rows.pop();
    }
}

#[derive(Default)]
pub(super) enum Input {
    #[default]
    None,
    Fork(ForkFrom),
    Resume(String),
    History(Vec<InteractionRecord>),
}

impl Plan {
    pub(super) fn input(self, record: &HandoffRecord) -> Input {
        match self {
            Self::Fork(fork) => Input::Fork(fork),
            Self::History => Input::History(kept_rows(record)),
            Self::Empty | Self::Carry => Input::None,
        }
    }
}

pub(super) fn invalid_cut() -> AppError {
    AppError::new(
        StatusCode::BAD_REQUEST,
        "cut interaction is outside the source conversation",
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Strategy {
    PreferNative,
    Carry,
}

/// 分岐した会話の turn が動いていた CLI のセッション。途中で止まった turn は、知らされた分だけを使う。
fn continued_session(row: &InteractionRecord) -> Option<&str> {
    if row.status == "completed" {
        row.runtime()
    } else {
        row.metadata[kotoyose_storage::meta::RESUME_SESSION].as_str()
    }
}

/// 行の turn が、この alias と同じ相手 (driver・接続・モデル・場所) で動いたか。CLI のセッションはここまで同じなら続けられる。
/// alias の名前では比べない。Chat の一時 alias の名前は effort と toolset でも変わる。
fn ran_on_same_target(row: &InteractionRecord, config: &ConfigV2, alias: &Alias) -> bool {
    let target = &row.metadata["rewind_target"];
    let driver = config.connections[&alias.connection].driver;
    target["driver"] == serde_json::json!(driver)
        && target["model"] == alias.model
        && target["place"] == serde_json::json!(alias.place)
        // 接続を書いていない古い行は、続けられるか分からないので違うとみなす。
        && target["connection"] == alias.connection
}

/// Console の会話で、直前の turn が別の名前の同じ相手 (effort や toolset だけを変えたなど) で動いていたとき、その続き。
/// 間に別の相手の turn があれば、そこで話した内容を知らないセッションになるので使わない。
pub(super) fn renamed_session<'a>(
    execution: &ExecutionContext,
    name: &str,
    existing: &'a [InteractionRecord],
) -> Option<&'a str> {
    if execution.owner != crate::ADMIN_OWNER || execution.policy.is_some() {
        return None;
    }
    let (row, session) = existing
        .iter()
        .rev()
        .find_map(|row| Some((row, continued_session(row)?)))?;
    (row.model != name
        && ran_on_same_target(row, &execution.config, &execution.config.aliases[name]))
    .then_some(session)
}

#[derive(Default)]
pub(super) struct Prepared {
    pub block: Option<String>,
    pub input: Input,
}

pub(super) async fn prepare(
    execution: &ExecutionContext,
    name: &str,
    key: &str,
    cwd: Option<&str>,
    existing: &[InteractionRecord],
    strategy: Strategy,
) -> Result<Prepared, AppError> {
    if execution.owner != crate::ADMIN_OWNER || execution.policy.is_some() {
        return Ok(Prepared::default());
    }
    let state = &execution.state;
    let stored = state.sessions.handoff(key, &execution.owner).await?;
    let alias = &execution.config.aliases[name];
    let driver = execution.config.connections[&alias.connection].driver;
    if driver == Driver::Openai
        && execution.body.messages.len() != 1
        && (execution.body.rewind.is_some()
            || (execution.body.handoff.is_none()
                && stored.as_ref().is_some_and(|record| {
                    record.kind == ForkKind::Rewind && record.mode == ForkMode::Native
                })))
    {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "rewind requires exactly one message for an OpenAI target",
        ));
    }
    let Some(request) = &execution.body.rewind else {
        if execution.body.handoff.is_none()
            && let Some(record) = &stored
            && record.kind == ForkKind::Rewind
            && record.mode == ForkMode::Native
        {
            let block = handoff::stored_block(execution, name, cwd, record)?;
            if record.turns_total == 0 {
                return Ok(Prepared::default());
            }
            if driver == Driver::Openai && record.fork_from.is_none() && record.kept.is_some() {
                return Ok(Prepared {
                    input: Input::History(kept_rows(record)),
                    block: None,
                });
            }
            let compatible = record.fork_driver == Some(driver)
                && record.cwd.as_deref() == cwd
                && record.place == alias.place.name();
            if compatible
                && let Some(session_id) = existing
                    .iter()
                    .rev()
                    .filter(|row| {
                        row.metadata["rewind_target"]["cwd"].as_str() == cwd
                            && if row.model == name {
                                row.metadata["rewind_target"]["driver"] == serde_json::json!(driver)
                                    && row.metadata["rewind_target"]["model"] == alias.model
                            } else {
                                ran_on_same_target(row, &execution.config, alias)
                            }
                    })
                    .find_map(continued_session)
            {
                return Ok(Prepared {
                    input: Input::Resume(session_id.into()),
                    block: None,
                });
            }
            if strategy == Strategy::PreferNative
                && compatible
                && let Some(fork) = &record.fork_from
            {
                return Ok(Prepared {
                    input: Input::Fork(fork.clone()),
                    block: None,
                });
            }
            return Ok(Prepared {
                block: Some(block),
                input: Input::None,
            });
        }
        if strategy == Strategy::PreferNative
            && let Some(request) = &execution.body.handoff
            && let Some(prepared) = fork_import(
                execution,
                name,
                key,
                cwd,
                existing,
                stored.as_ref(),
                request,
            )
            .await?
        {
            return Ok(prepared);
        }
        return Ok(Prepared {
            block: handoff::prepare(execution, name, key, cwd, existing, stored).await?,
            input: Input::None,
        });
    };
    if execution.body.handoff.is_some() {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "rewind and handoff are mutually exclusive",
        ));
    }
    let request: kotoyose_protocol::rewind::Rewind = serde_json::from_value(request.clone())
        .map_err(|_| AppError::new(StatusCode::BAD_REQUEST, "invalid rewind request"))?;
    handoff::check_new(
        execution,
        key,
        existing,
        stored.as_ref(),
        &request.source_session,
        ForkKind::Rewind,
    )?;
    if strategy == Strategy::Carry
        && let Some(previous) = &stored
        && execution.handoff_attempt.generation() == Some(previous.created_at)
    {
        handoff::stored_block(execution, name, cwd, previous)?;
        let mut record = previous.clone();
        record.mode = ForkMode::Handoff;
        record.fork_from = None;
        record.fork_driver = None;
        let rows = kept_rows(&record);
        let block =
            handoff::save_record(execution, name, key, Some(previous), record, &rows).await?;
        return Ok(Prepared {
            block,
            input: Input::None,
        });
    }
    let rows = source_rows(
        state,
        &request.source_session,
        request.source_runtime_session_id.as_deref(),
        request.source_provider.as_deref(),
        None,
    )
    .await?;
    if request.before_interaction.is_some() && request.through_interaction.is_some() {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "before_interaction and through_interaction are mutually exclusive",
        ));
    }
    let owner = match request.before_interaction.or(request.through_interaction) {
        Some(id) => rows.iter().find(|row| row.id == id),
        None => rows.last(),
    }
    .ok_or_else(invalid_cut)?
    .api_key_name
    .clone();
    let mut history = handoff::chain_from(
        state,
        &request.source_session,
        rows.into_iter()
            .filter(|row| row.api_key_name == owner)
            .collect(),
    )
    .await?;
    // Fork は切断位置も切断の要約も記録しない。through はそのターンまで、境界なしは完了したターンだけを残す。
    let preview = match (request.before_interaction, request.through_interaction) {
        (Some(id), _) => Some(cut(&mut history.rows, id)?),
        (None, Some(id)) => {
            cut_through(&mut history.rows, id)?;
            None
        }
        (None, None) => {
            drop_unfinished_tail(&mut history.rows);
            None
        }
    };
    if let Some(last) = history.rows.last_mut() {
        handoff::fill_run_target(state, last).await?;
    }
    let plan = match strategy {
        Strategy::PreferNative => plan(execution, name, cwd, &history.rows),
        Strategy::Carry => Plan::Carry,
    };
    let source = kotoyose_protocol::ChatHandoff {
        source_session: request.source_session,
        source_provider: request.source_provider,
        source_runtime_session_id: request.source_runtime_session_id,
    };
    let cut = Cut {
        before: request.before_interaction,
        preview,
    };
    save_fork(
        execution,
        name,
        key,
        cwd,
        stored.as_ref(),
        source,
        history,
        cut,
        plan,
    )
    .await
}

/// 切断位置と、その要約。Fork は両方とも持たない。
struct Cut {
    before: Option<i64>,
    preview: Option<String>,
}

/// 分岐の記録を保存し、最初のターンが使う入力を返す。
#[allow(clippy::too_many_arguments)]
async fn save_fork(
    execution: &ExecutionContext,
    name: &str,
    key: &str,
    cwd: Option<&str>,
    stored: Option<&HandoffRecord>,
    source: kotoyose_protocol::ChatHandoff,
    history: handoff::History,
    cut: Cut,
    plan: Plan,
) -> Result<Prepared, AppError> {
    let driver = execution.config.connections[&execution.config.aliases[name].connection].driver;
    let mut record = handoff::make_record(execution, name, cwd, source, &history)?;
    record.kind = ForkKind::Rewind;
    record.mode = plan.mode();
    record.cut_before = cut.before;
    record.cut_preview = cut.preview;
    if let Plan::Fork(fork) = &plan {
        record.fork_from = Some(fork.clone());
        record.fork_driver = Some(driver);
    }
    let input = plan.input(&record);
    let block = handoff::save_record(execution, name, key, stored, record, &history.rows).await?;
    Ok(Prepared { block, input })
}

/// 取り込んだ Claude Code の会話への初回の引き継ぎを、元のセッションからの分岐に置き換える。
/// 分岐できない (条件を満たさない) ときは None で、従来のテキストの引き継ぎへ進む。
async fn fork_import(
    execution: &ExecutionContext,
    name: &str,
    key: &str,
    cwd: Option<&str>,
    existing: &[InteractionRecord],
    stored: Option<&HandoffRecord>,
    request: &serde_json::Value,
) -> Result<Option<Prepared>, AppError> {
    let Ok(source) = serde_json::from_value::<kotoyose_protocol::ChatHandoff>(request.clone())
    else {
        return Ok(None);
    };
    if !source.source_session.starts_with(import_fork::KEY_PREFIX) {
        return Ok(None);
    }
    handoff::check_new(
        execution,
        key,
        existing,
        stored,
        &source.source_session,
        ForkKind::Handoff,
    )?;
    let rows = source_rows(
        &execution.state,
        &source.source_session,
        source.source_runtime_session_id.as_deref(),
        source.source_provider.as_deref(),
        None,
    )
    .await?;
    let Some(fork) = import_fork::plan(&execution.state, &execution.config, name, cwd, &rows).await
    else {
        return Ok(None);
    };
    let history = handoff::chain_from(&execution.state, &source.source_session, rows).await?;
    let cut = Cut {
        before: None,
        preview: None,
    };
    save_fork(
        execution,
        name,
        key,
        cwd,
        stored,
        source,
        history,
        cut,
        Plan::Fork(fork),
    )
    .await
    .map(Some)
}

pub(super) fn kept_rows(record: &HandoffRecord) -> Vec<InteractionRecord> {
    record
        .kept
        .iter()
        .flatten()
        .map(InteractionRecord::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_table() {
        let row = InteractionRecord {
            runtime_session_id: Some("session".into()),
            runtime_turn_ref: Some("turn".into()),
            ..Default::default()
        };
        use CliFork::*;
        use Compatibility::*;
        for (last, driver, compatibility, cli_fork, expected) in [
            (
                None,
                Driver::Claude,
                DifferentTarget,
                Unavailable,
                Plan::Empty,
            ),
            (
                Some(&row),
                Driver::Claude,
                DifferentTarget,
                Supported,
                Plan::Carry,
            ),
            (
                Some(&row),
                Driver::Codex,
                MultipleRuntimeSessions,
                Supported,
                Plan::Carry,
            ),
            (
                Some(&row),
                Driver::Claude,
                Matching,
                Supported,
                Plan::Fork(ForkFrom {
                    session_id: "session".into(),
                    at: Some("turn".into()),
                }),
            ),
            (
                Some(&row),
                Driver::Codex,
                Matching,
                Supported,
                Plan::Fork(ForkFrom {
                    session_id: "session".into(),
                    at: Some("turn".into()),
                }),
            ),
            (
                Some(&row),
                Driver::Claude,
                Matching,
                Unavailable,
                Plan::Carry,
            ),
            (Some(&row), Driver::Acp, Matching, Supported, Plan::Carry),
            (
                Some(&row),
                Driver::Openai,
                Matching,
                Unavailable,
                Plan::History,
            ),
        ] {
            assert_eq!(decide(last, driver, compatibility, cli_fork), expected);
        }
        assert_eq!(
            decide(
                Some(&InteractionRecord::default()),
                Driver::Claude,
                Matching,
                Supported
            ),
            Plan::Carry
        );
    }

    #[test]
    fn cut_excludes_target_and_later_turns() {
        let mut rows: Vec<_> = (1..=3)
            .map(|id| InteractionRecord {
                id,
                prompt: "語".repeat(41),
                ..Default::default()
            })
            .collect();
        assert!(cut(&mut rows, 4).is_err());
        assert_eq!(cut(&mut rows, 2).unwrap(), "語".repeat(40));
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn through_keeps_the_target_and_unfinished_tail_is_dropped() {
        let row = |id, status: &str| InteractionRecord {
            id,
            status: status.into(),
            ..Default::default()
        };
        let mut rows = vec![row(1, "completed"), row(2, "completed"), row(3, "failed")];
        assert!(cut_through(&mut rows, 9).is_err());
        cut_through(&mut rows, 2).unwrap();
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2]);
        let mut rows = vec![row(1, "completed"), row(2, "in_progress"), row(3, "failed")];
        drop_unfinished_tail(&mut rows);
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn a_request_without_a_cut_means_fork() {
        use kotoyose_protocol::rewind::Rewind;
        let request: Rewind =
            serde_json::from_value(serde_json::json!({"source_session": "s"})).unwrap();
        assert_eq!(request.before_interaction, None);
        let cut: Rewind = serde_json::from_value(
            serde_json::json!({"source_session": "s", "before_interaction": 3}),
        )
        .unwrap();
        assert_eq!(cut.before_interaction, Some(3));
        assert!(
            serde_json::from_value::<Rewind>(serde_json::json!({"source_session": "s", "x": 1}))
                .is_err()
        );
    }
}
