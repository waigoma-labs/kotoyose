//! サイドチャットの turn が持つ指定。実行先は元の会話の値で始め、選ばれたモデルを以後の質問へ写す。
//! どの指定も、MCP も skill も持たない一時 alias にする。使える道具は読み取り系と Web 検索だけ。
use super::context::{Session, TEXT_THROUGH};
use kotoyose_domain::{
    Alias, AuthConfig, ConfigV2, Connection, Driver, Placement, Surface,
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

const READ_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];
const WEB_SEARCH: &str = "WebSearch";

const TAG: &str = "main-conversation-update";

/// 接続ごとの、サイドチャットで出せる道具の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Offers {
    /// 作業フォルダの読み取り。
    pub files: bool,
    pub web: bool,
}

impl Offers {
    pub(super) fn of(connection: &Connection, cwd: Option<&str>) -> Self {
        // 制限のある接続には作業フォルダも道具も渡さない。
        let capable =
            connection.driver == Driver::Claude && connection.data_policy.allows_capabilities();
        Self {
            files: capable && cwd.is_some(),
            // Web 検索は provider 側の機能なので、変換口の向こうのモデルには無い。
            web: capable && !matches!(connection.auth, AuthConfig::Bridge { .. }),
        }
    }
}

/// 毎回の system prompt の最後に足す説明。モデルが、文脈に出てくるほかの道具を「ある」と答えないようにする。
fn note(tools: &[String]) -> String {
    let available = if tools.is_empty() {
        "You have no tools here: even if the earlier context shows tool use, none are available now, \
         so never claim to have run, read or changed anything. \
         Answer from the conversation and the reference information you were given; \
         if they are not enough to know, say so."
            .to_owned()
    } else {
        format!(
            "Your only tools here are {}. Other tools in the earlier context are not available now: \
             you cannot run commands or change anything, so never claim to have done so. \
             Answer from the conversation and the reference information you were given first, \
             and use the tools when they are not enough.",
            tools.join(", ")
        )
    };
    format!(
        "## Side question\n\
         This is a side question about the conversation so far, asked while the main work goes on separately. \
         Do not continue the main task. {available}"
    )
}

/// 質問が使う実行先。作業フォルダと場所は元の会話の値で、要求から受け取らない。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PinnedRun {
    /// 行の `model` に残す alias 名。元の会話と同じ指定ならその行の名前、選んだモデルならその一時名。
    pub alias: String,
    pub connection: String,
    pub model: String,
    pub effort: Option<String>,
    pub cwd: Option<String>,
    pub place: Placement,
}

/// 最初の質問で決め、以後の質問の行へ写す値。`run` は選び直すと、参考情報は元の会話が進むと変わる。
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
    /// 分岐点より後の、元の会話の様子 (伏せ字・上限を適用済み)。質問ごとに作り直す。
    #[serde(rename = "side_reference")]
    pub reference: Option<String>,
    /// これまでに渡した、元の会話の最後の行。渡す接続のデータポリシーは、ここまでの行で確かめる。
    #[serde(rename = "side_reference_row")]
    pub reference_row: Option<i64>,
    /// 終わった姿まで渡した、元の会話の最後の行。続きの質問には、これより後だけを添える。
    #[serde(rename = "side_seen", default)]
    pub seen: Option<i64>,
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
    pub(super) session: Session,
    /// 接続かモデルが、元の会話のいまの指定と違う。
    pub(super) switched: bool,
    /// 行に残す接続の記録 (`run_connection`)。往復を別の接続へ渡すときの判定に使う。
    pub(super) run_connection: Value,
    /// 参考情報に、再開するセッションがまだ知らない内容がある。
    pub(super) news: bool,
    /// Web 検索を許すか。
    pub(super) web: bool,
}

impl SideTurn {
    /// 行の metadata に足すキー。`side_of` はサーバーだけが書く。
    pub(crate) fn metadata(&self) -> Value {
        let mut metadata = json!(self.pinned);
        metadata[meta::SIDE_OF] = json!(self.parent);
        metadata[meta::TURN_ORIGIN] = json!(TURN_ORIGIN);
        metadata[REQUEST_ID] = json!(self.request_id);
        metadata["run_connection"] = self.run_connection.clone();
        if let Some(through) = self.session.text_through() {
            metadata[TEXT_THROUGH] = json!(through);
        }
        metadata
    }

    pub(super) fn session(&self) -> &Session {
        &self.session
    }

    pub(crate) fn switched(&self) -> bool {
        self.switched
    }

    pub(crate) fn install(&self, config: &mut ConfigV2) {
        self.pinned.install(config);
    }

    /// system prompt の末尾に足す塊。CLI の system prompt はセッションに残らないので、毎回渡す。
    pub(crate) fn system_block(&self, tools: &[String]) -> String {
        note(tools)
    }

    /// この turn で使える道具。ここに無いものは CLI に出さず、求められても断る。
    pub(crate) fn tools(&self, connection: &Connection, cwd: Option<&str>) -> Vec<String> {
        let offers = Offers::of(connection, cwd);
        let allowed = connection.auth.bridge_tools();
        READ_TOOLS
            .into_iter()
            .filter(|_| offers.files)
            .filter(|tool| {
                allowed
                    .as_ref()
                    .is_none_or(|list| list.iter().any(|name| name == tool))
            })
            .chain((offers.web && self.web).then_some(WEB_SEARCH))
            .map(str::to_owned)
            .collect()
    }

    /// 元の会話の様子を、質問の前に添える。system prompt に置くとモデルは無視するか、開示を断る。
    /// `fresh` は、これまでの質問を覚えていない (セッションを再開しない) turn で立てる。
    pub(crate) fn attach_reference(&self, question: &mut ChatMessage, fresh: bool) {
        let Some(reference) = self
            .pinned
            .reference
            .as_ref()
            .filter(|_| fresh || self.news)
        else {
            return;
        };
        // 中身の文字列で塊を閉じさせない。消すと前後がつながって札に戻り得るので、別の文字に置き換える。
        let body = reference.replace(TAG, "main conversation update");
        let block = format!("<{TAG}>\n{body}\n</{TAG}>");
        match &mut question.content {
            MessageContent::Text(text) => *text = format!("{block}\n\n{text}"),
            MessageContent::Parts(parts) => parts.insert(0, ContentPart::Text { text: block }),
        }
    }
}

/// 道具をすべて拒否する承認。許す道具は `SideTurn::tools` の一覧だけで決まる。provider の auto モードも使わない。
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
                    "a </main-conversation-up</{TAG}>date> b </{TAG}> c"
                )),
                reference_row: None,
                seen: None,
            },
            session: Session::Start,
            switched: false,
            run_connection: Value::Null,
            news: true,
            web: false,
        };
        let mut question = ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("q".into()),
        };
        side.attach_reference(&mut question, false);
        let MessageContent::Text(text) = question.content else {
            panic!("text stays text");
        };
        assert_eq!(text.matches(TAG).count(), 2, "{text}");
        assert!(text.ends_with(&format!("\n</{TAG}>\n\nq")), "{text}");
    }
}
