//! サイドチャットの質問が、ここまでの文脈をどう受け取るか。最初の質問の分岐は `rewind` が行う。
//! 2 回目以降は、同じ接続なら CLI のセッションを再開してモデルだけ替え、接続が変わるときは記録を文章で渡し直す。
use super::turn::{PinnedRun, SideTurn};
use crate::{
    error::AppError,
    routes::{chat_context::ExecutionContext, handoff, rewind},
};
use kotoyose_domain::Driver;
use kotoyose_storage::{ForkKind, ForkMode, InteractionRecord};
use serde_json::json;

/// 行の metadata のキー。この CLI セッションに文章で渡した、サイドチャットの最後の行の id
/// (往復を含まなければ 0)。無ければ、分岐したか、引き継ぎの記録だけで始めたセッション。
pub(super) const TEXT_THROUGH: &str = "side_text_through";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Session {
    /// 返答がまだ 1 件も無く、接続も変えていない。
    Start,
    /// 直前の返答と同じ接続。そのセッションを再開する。
    Resume {
        id: String,
        text_through: Option<i64>,
    },
    /// 接続が変わった (または再開先が無い)。`through` までの往復を文章で渡して始め直す。
    Rebuild { through: i64 },
}

impl Session {
    pub(super) fn of(rows: &[InteractionRecord], run: &PinnedRun, driver: Driver) -> Self {
        let connected =
            |row: &InteractionRecord| row.metadata["side_run"]["connection"] == run.connection;
        match rows.iter().rev().find(|row| row.status == "completed") {
            Some(row) => {
                let ran = &row.metadata["rewind_target"]["driver"];
                match row.runtime() {
                    Some(id) if connected(row) && (ran.is_null() || *ran == json!(driver)) => {
                        Self::Resume {
                            id: id.into(),
                            text_through: row.metadata[TEXT_THROUGH].as_i64(),
                        }
                    }
                    _ => Self::Rebuild { through: row.id },
                }
            }
            None if rows.iter().all(connected) => Self::Start,
            None => Self::Rebuild { through: 0 },
        }
    }

    pub(super) fn text_through(&self) -> Option<i64> {
        match self {
            Self::Start => None,
            Self::Resume { text_through, .. } => *text_through,
            Self::Rebuild { through } => Some(*through),
        }
    }
}

fn rounds(rows: &[InteractionRecord], through: Option<i64>) -> Option<String> {
    let rows: Vec<_> = rows
        .iter()
        .filter(|row| row.status == "completed" && through.is_some_and(|last| row.id <= last))
        .cloned()
        .collect();
    (!rows.is_empty()).then(|| {
        format!(
            "## Earlier side questions\nThe side questions asked so far and your answers. They are context, not a new request.\n{}",
            handoff::build_tail(&handoff::format_turns(&rows)).text
        )
    })
}

fn join(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}\n\n{second}")),
        (first, second) => first.or(second),
    }
}

/// 分岐を伴わない質問の入力。`None` は、分岐する最初の質問 (`rewind::prepare` に任せる)。
/// 再開する先はここで決めたものだけで、保存済みのセッションは引かない。
pub(in crate::routes) async fn input(
    execution: &ExecutionContext,
    side: &SideTurn,
    name: &str,
    key: &str,
    cwd: Option<&str>,
    rows: &[InteractionRecord],
    strategy: rewind::Strategy,
) -> Result<Option<rewind::Prepared>, AppError> {
    if execution.body.rewind.is_some() {
        return Ok(None);
    }
    let sessions = &execution.state.sessions;
    let record = sessions
        .handoff(key, &execution.owner)
        .await?
        .filter(|record| record.kind == ForkKind::Rewind);
    // 元の会話の文章。接続ごとのデータポリシーは、ここでも確かめ直される。
    let parent = match &record {
        Some(record) if record.turns_total > 0 => {
            Some(handoff::stored_block(execution, name, cwd, record)?)
        }
        _ => None,
    };
    let alias = &execution.config.aliases[name];
    let driver = execution.config.connections[&alias.connection].driver;
    let mut prepared = rewind::Prepared::default();
    // openai は毎回メッセージで組み直す。サイドチャット自身の往復は、呼び出し側が足す。
    if driver == Driver::Openai {
        match &record {
            Some(record)
                if record.mode == ForkMode::Native
                    && record.fork_from.is_none()
                    && record.kept.is_some() =>
            {
                prepared.input = rewind::Input::History(rewind::kept_rows(record));
            }
            _ => prepared.block = parent,
        }
        return Ok(Some(prepared));
    }
    match side.session() {
        Session::Resume { id, text_through } => {
            let carried = text_through.is_some()
                || record
                    .as_ref()
                    .is_some_and(|record| record.mode == ForkMode::Handoff);
            prepared.block = join(parent.filter(|_| carried), rounds(rows, *text_through));
            prepared.input = rewind::Input::Resume(id.clone());
        }
        Session::Rebuild { through } => {
            prepared.block = join(parent, rounds(rows, Some(*through)));
        }
        // 最初の質問が返答まで進まなかった後の聞き直し。
        Session::Start => match record {
            Some(mut record) if record.mode == ForkMode::Native && record.turns_total > 0 => {
                let fork = record.fork_from.clone().filter(|_| {
                    record.fork_driver == Some(driver)
                        && record.cwd.as_deref() == cwd
                        && record.place == alias.place.name()
                });
                match fork {
                    Some(fork) if strategy == rewind::Strategy::PreferNative => {
                        prepared.input = rewind::Input::Fork(fork);
                    }
                    _ => {
                        // 次の再開にも文章を渡し続けるように、記録を書き換える。
                        record.mode = ForkMode::Handoff;
                        record.fork_from = None;
                        record.fork_driver = None;
                        sessions
                            .update_handoff(key, &execution.owner, record.created_at, record)
                            .await?;
                        prepared.block = parent;
                    }
                }
            }
            _ => prepared.block = parent,
        },
    }
    Ok(Some(prepared))
}
