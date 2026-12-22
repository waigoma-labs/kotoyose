//! 委譲の子の承認の判断の記録 (表 `approval_decisions`) への書き込み。
//!
//! 判断を決めた段 (規則・判断役・親・利用者) が、`Draft` を作って `spawn_record` に渡す。書き込みは別の task で
//! 行い、承認の経路は待たない。道具の title・種類・理由は、ここで伏せてから書く (伏せる前の文を DB へ書かない。
//! 200 文字への切り詰めは保存層が行う)。Secret store を読めないときは、伏せられないので title・種類・理由を書かない。
use crate::{
    oneshot::text::redact_text, routes::admin_provider_auth::stored_secret_values, state::AppState,
};
use chrono::{DateTime, Utc};
use kotoyose_domain::approval::ToolClass;
use kotoyose_storage::ApprovalDecision;
use std::{fmt, sync::Arc};

/// 伏せられなかったときに title・種類・理由へ書く代わりの文。
const WITHHELD: &str = "(withheld)";

/// 記録する 1 件。`tool_title`・`kind`・`reason` は伏せる前の文で、`Debug` には出さない。
#[derive(Clone)]
pub(crate) struct Draft {
    /// 判断を決めた時刻 (`Draft` を作る時点)。書き込みが遅れても変わらない。
    pub at: DateTime<Utc>,
    /// 承認を求めた子の会話。
    pub conversation_key: String,
    pub parent_conversation_key: Option<String>,
    pub task_id: Option<String>,
    pub tool_title: String,
    pub kind: String,
    pub class: ToolClass,
    /// `rule` / `judge` / `parent` / `user`。
    pub stage: &'static str,
    /// `allow` / `deny` / `pass`。
    pub decision: &'static str,
    /// 判断役が答えた元の結果 (`allow` / `deny` / `unsure`)。答えが無ければ None。
    pub judge_decision: Option<&'static str>,
    pub reason: String,
    pub connection: Option<String>,
    pub model: Option<String>,
    pub latency_ms: Option<i64>,
    /// 子の接続の鍵など、Secret store に無い秘密 (伏せる対象に足す)。
    pub extra_secrets: Vec<String>,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("conversation_key", &self.conversation_key)
            .field("task_id", &self.task_id)
            .field("class", &self.class)
            .field("stage", &self.stage)
            .field("decision", &self.decision)
            .finish_non_exhaustive()
    }
}

impl Draft {
    /// 伏せた行にする。`stored` が None (Secret store を読めない) なら title・種類・理由を書かない。
    fn into_row(self, stored: Option<&[String]>) -> ApprovalDecision {
        let secrets: Option<Vec<String>> =
            stored.map(|stored| stored.iter().chain(&self.extra_secrets).cloned().collect());
        let shape = |text: &str| match &secrets {
            Some(secrets) => redact_text(text, secrets),
            None => WITHHELD.to_owned(),
        };
        ApprovalDecision {
            id: 0,
            at: self.at,
            conversation_key: self.conversation_key,
            parent_conversation_key: self.parent_conversation_key,
            task_id: self.task_id,
            tool_title: shape(&self.tool_title),
            kind: shape(&self.kind),
            class: self.class.name().to_owned(),
            stage: self.stage.to_owned(),
            decision: self.decision.to_owned(),
            judge_decision: self.judge_decision.map(str::to_owned),
            reason: shape(&self.reason),
            connection: self.connection,
            model: self.model,
            latency_ms: self.latency_ms,
        }
    }
}

/// 別の task で書く。失敗は警告だけで、承認の経路へは何も返さない。呼び出し側が tokio の runtime の外なら何もしない。
pub(crate) fn spawn_record(state: Arc<AppState>, draft: Draft) {
    spawn_records(state, vec![draft]);
}

/// 複数の行を、**同じ task で順に**書く (判断役の行・親の行のように、決めた順に並べたい行のため)。
pub(crate) fn spawn_records(state: Arc<AppState>, drafts: Vec<Draft>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        let stored = match stored_secret_values(&state).await {
            Ok(secrets) => Some(secrets),
            Err(_) => {
                tracing::warn!("could not read the secrets to redact an approval decision");
                None
            }
        };
        for draft in drafts {
            let row = draft.into_row(stored.as_deref());
            if let Err(error) = state.sessions.insert_approval_decision(&row).await {
                tracing::warn!(%error, "could not record an approval decision");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft {
            at: Utc::now(),
            conversation_key: "child".into(),
            parent_conversation_key: Some("parent".into()),
            task_id: Some("task".into()),
            tool_title: concat!(
                "Bash: curl -H 'Authorization: ",
                "Bearer abcdef0123456789abcdef' token=hunter2hunter2 child-key-0123456789"
            )
            .into(),
            kind: "execute".into(),
            class: ToolClass::Execute,
            stage: "judge",
            decision: "deny",
            judge_decision: Some("deny"),
            reason: "sends Bearer abcdef0123456789abcdef and stored-secret-0123 away".into(),
            connection: Some("j".into()),
            model: Some("m".into()),
            latency_ms: Some(5),
            extra_secrets: vec!["child-key-0123456789".into()],
        }
    }

    #[test]
    fn token_shapes_stored_values_and_the_childs_own_keys_are_redacted() {
        let row = draft().into_row(Some(&["stored-secret-0123".to_owned()]));
        for text in [&row.tool_title, &row.reason] {
            for secret in [
                "abcdef0123456789abcdef",
                "hunter2hunter2",
                "child-key-0123456789",
                "stored-secret-0123",
            ] {
                assert!(!text.contains(secret), "{secret} leaked: {text}");
            }
        }
        assert_eq!(row.judge_decision.as_deref(), Some("deny"));
    }

    #[test]
    fn without_the_secret_store_title_kind_and_reason_are_withheld() {
        let row = draft().into_row(None);
        assert_eq!(row.tool_title, WITHHELD);
        assert_eq!(row.kind, WITHHELD);
        assert_eq!(row.reason, WITHHELD);
        // 秘密でない欄はそのまま残る。
        assert_eq!(
            (row.stage.as_str(), row.decision.as_str()),
            ("judge", "deny")
        );
        assert_eq!(row.connection.as_deref(), Some("j"));
    }

    #[test]
    fn debug_shows_no_free_text() {
        let shown = format!("{:?}", draft());
        assert!(
            !shown.contains("Bearer") && !shown.contains("sends"),
            "{shown}"
        );
    }
}
