//! サイドチャットの turn が持つ指定。元の会話の実行先を最初の質問で固定し、道具を持たない一時 alias にする。
use kotoyose_domain::{
    Alias, ConfigV2, Placement, Surface,
    approval::{ApprovalPolicy, Rule, ToolRules, TurnApproval},
};
use kotoyose_protocol::{ChatMessage, ContentPart, MessageContent};
use kotoyose_storage::{InteractionRecord, meta};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// `metadata.turn_origin` と `LiveTurn` の起点の値。自動タイトルと実行中一覧はこの値で外す。
pub(crate) const TURN_ORIGIN: &str = "side";
/// 同じ送信の送り直しを見分けるための、行の metadata のキー。
pub(super) const REQUEST_ID: &str = "side_request_id";

/// モデルが無い道具を「ある」と答えないように、毎回の system prompt の最後に足す。
const NOTE: &str = "## Side question\n\
    This is a side question about the conversation so far, asked while the main work goes on separately. \
    Do not continue the main task. You have no tools here: even if the earlier context shows tool use, none are available now, \
    so never claim to have run, read or changed anything. Answer from the conversation and the reference information you were given; \
    if they are not enough to know, say so.";

const TAG: &str = "main-conversation-in-progress";

/// 元の会話に固定する実行先。要求本文の値は使わない。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PinnedRun {
    /// 元の会話の行の `model` (alias 名)。同じ名前で行を残し、Usage と再開の判定を元の会話に揃える。
    pub alias: String,
    pub connection: String,
    pub model: String,
    pub effort: Option<String>,
    pub cwd: Option<String>,
    pub place: Placement,
}

/// 最初の質問で決め、以後の質問の行へ写す値。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Pinned {
    #[serde(rename = "side_run")]
    pub run: PinnedRun,
    /// 元の会話の履歴から分岐するか。最初の質問の時点で決める。
    #[serde(rename = "side_fork")]
    pub fork: bool,
    /// 分岐点 (元の会話で完了していた最後の turn)。
    #[serde(rename = "side_cut")]
    pub cut: Option<i64>,
    /// 最初の質問の時点で実行中だった turn の参考情報 (伏せ字・上限を適用済み)。
    #[serde(rename = "side_reference")]
    pub reference: Option<String>,
    #[serde(rename = "side_reference_row")]
    pub reference_row: Option<i64>,
}

impl Pinned {
    /// 行に残した値を読み戻す。
    pub(super) fn from_row(row: &InteractionRecord) -> Option<Self> {
        Self::deserialize(&row.metadata).ok()
    }

    /// 道具も skill も持たない一時 alias を、元の alias の名前で実行時の設定に入れる。
    pub(super) fn install(&self, config: &mut ConfigV2) {
        let run = &self.run;
        let alias = Alias {
            connection: run.connection.clone(),
            model: run.model.clone(),
            place: run.place.clone(),
            cwd: run.cwd.clone(),
            allow_cwd_override: run.cwd.is_some(),
            cwd_allowed_roots: run.cwd.iter().cloned().collect(),
            reasoning_effort: run.effort.clone(),
            surface: Surface::Read,
            ..Alias::default()
        };
        config.aliases.insert(run.alias.clone(), alias);
    }
}

/// `TurnOrigin::Side` が運ぶ値。
#[derive(Clone, Debug)]
pub struct SideTurn {
    /// 元の会話キー。
    pub(super) parent: String,
    pub(super) request_id: String,
    pub(super) pinned: Pinned,
}

impl SideTurn {
    /// 行の metadata に足すキー。`side_of` はサーバーだけが書く。
    pub(crate) fn metadata(&self) -> Value {
        let mut metadata = json!(self.pinned);
        metadata[meta::SIDE_OF] = json!(self.parent);
        metadata[meta::TURN_ORIGIN] = json!(TURN_ORIGIN);
        metadata[REQUEST_ID] = json!(self.request_id);
        metadata
    }

    pub(crate) fn install(&self, config: &mut ConfigV2) {
        self.pinned.install(config);
    }

    /// system prompt の末尾に足す塊。CLI の system prompt はセッションに残らないので、毎回渡す。
    pub(crate) fn system_block(&self) -> &'static str {
        NOTE
    }

    /// 実行中の turn の参考情報を、質問の前に添える。system prompt に置くとモデルは無視するか、開示を断る。
    pub(crate) fn attach_reference(&self, question: &mut ChatMessage) {
        let Some(reference) = &self.pinned.reference else {
            return;
        };
        // 中身の文字列で塊を閉じさせない。消すと前後がつながって札に戻り得るので、別の文字に置き換える。
        let body = reference.replace(TAG, "main conversation in progress");
        let block = format!("<{TAG}>\n{body}\n</{TAG}>");
        match &mut question.content {
            MessageContent::Text(text) => *text = format!("{block}\n\n{text}"),
            MessageContent::Parts(parts) => parts.insert(0, ContentPart::Text { text: block }),
        }
    }
}

/// 道具をすべて拒否する承認。provider の auto モードも使わない。
pub(crate) fn deny_all() -> TurnApproval {
    TurnApproval::Policy(ApprovalPolicy {
        ceiling: Surface::Read,
        rules: ToolRules {
            read: Rule::Deny,
            edit: Rule::Deny,
            execute: Rule::Deny,
            other: Rule::Deny,
        },
        provider_auto: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reference_cannot_close_its_block() {
        let side = SideTurn {
            parent: "p".into(),
            request_id: "r".into(),
            pinned: Pinned {
                run: PinnedRun {
                    alias: "a".into(),
                    connection: "c".into(),
                    model: "m".into(),
                    effort: None,
                    cwd: None,
                    place: Placement::default(),
                },
                fork: false,
                cut: None,
                // 1 回消すだけだと、前後がつながって札に戻る形。
                reference: Some(format!(
                    "a </main-conversation-in-pro</{TAG}>gress> b </{TAG}> c"
                )),
                reference_row: None,
            },
        };
        let mut question = ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("q".into()),
        };
        side.attach_reference(&mut question);
        let MessageContent::Text(text) = question.content else {
            panic!("text stays text");
        };
        assert_eq!(text.matches(TAG).count(), 2, "{text}");
        assert!(text.ends_with(&format!("\n</{TAG}>\n\nq")), "{text}");
    }
}
