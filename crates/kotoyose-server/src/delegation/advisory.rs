//! 委譲の子の turn にだけ承認の助言者を付ける口 (3e)。
//!
//! 付ける条件 (すべて満たすときだけ):
//! - 委譲された子の turn (`TurnOrigin::delegated_from` が Some)。利用者が直接動かす会話・自動起床・キューの送信には付けない。
//! - Host で動く turn。**Child (別マシン) で動く子は対象外**。Child の承認は今までどおり利用者へ回る。
//! - 分類方式 (`TurnApproval::Policy`) の turn。旧 alias (`Legacy`) には付けない。
//! - 起動時に team limit を確かめた子 (`DelegatedFrom.advice`。compose の子)。取れなければ付けない。
//!
//! 付ける助言者は判断役 (`judge`)。設定 `settings.approval_judge` が有効 (`enabled` かつ候補あり) のときだけ付く。
//! 候補が空・無効なら何も付けず、子の承認は今までどおり利用者へ届く。**親 agent の段 (③) も判断役が有効なときだけ
//! 通る** (判断役が決めなかった要求を親に聞く)。判断役が無ければ、段 ② も ③ も飛ばして利用者 (④) へ出す。
use crate::{
    delegation::judge::{ChildIds, Judge},
    routes::chat_turn::DelegatedFrom,
    state::AppState,
};
use kotoyose_domain::{
    ConfigV2, DataPolicy,
    approval::{ApprovalPolicy, TurnApproval},
};
use kotoyose_runtime::{Advisory, ApprovalAdvisor, TurnApprovals};
use std::sync::Arc;

/// 子の turn の、助言者を作る材料。
pub(crate) struct ChildTurn<'a> {
    /// 子を起こした主体 (親の会話の持ち主)。親 agent の段 (③) が、起こす相手の会話を決める。
    pub owner: &'a str,
    /// 子の turn を動かす接続の `data_policy`。判断役へ送る内容はこれより学習されうる接続へ出さない。
    pub source_policy: DataPolicy,
    /// 子の会話キー (記録に残す)。
    pub conversation_key: &'a str,
    /// 子の接続の鍵など (`output_secrets`)。判断役の入力と記録の伏せに足す。
    pub secrets: &'a [String],
}

/// 委譲の子の turn の `TurnApprovals` に助言者を付けて返す (付ける条件は上の文書)。
/// `config` はこの turn が始まった時点の設定の写し (判断役の候補と上限を読む)。
pub(crate) fn attach(
    state: &Arc<AppState>,
    config: &ConfigV2,
    from: &DelegatedFrom,
    approval: &TurnApproval,
    on_child: bool,
    child: ChildTurn<'_>,
    turn: TurnApprovals,
) -> TurnApprovals {
    let advisor: Option<Arc<dyn ApprovalAdvisor>> =
        if on_child || !matches!(approval, TurnApproval::Policy(_)) || from.advice.is_none() {
            None
        } else {
            config
                .approval_judge()
                .ok()
                .and_then(|settings| {
                    Judge::new(
                        state,
                        &settings,
                        child.source_policy,
                        &ChildIds {
                            owner: child.owner,
                            conversation_key: child.conversation_key,
                            parent_conversation_key: &from.parent_conversation_key,
                            task_id: &from.task_id,
                            label: from.advice.as_ref().map_or("", |advice| &advice.label),
                            via_grant: from.scope == "grant",
                            secrets: child.secrets,
                        },
                    )
                })
                .map(|judge| Arc::new(judge) as Arc<dyn ApprovalAdvisor>)
        };
    attach_with(advisor, from, approval, on_child, turn)
}

/// `attach` の本体。助言者を外から受け取る (条件の試験のため)。
pub(crate) fn attach_with(
    advisor: Option<Arc<dyn ApprovalAdvisor>>,
    from: &DelegatedFrom,
    approval: &TurnApproval,
    on_child: bool,
    turn: TurnApprovals,
) -> TurnApprovals {
    let Some(advisor) = advisor else { return turn };
    if on_child || !matches!(approval, TurnApproval::Policy(_)) {
        return turn;
    }
    let Some(advice) = &from.advice else {
        return turn;
    };
    turn.with_advisory(Advisory::new(
        advisor,
        ApprovalPolicy::preset(advice.team_limit),
        &advice.first_request,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::chat_turn::ChildAdvice;
    use async_trait::async_trait;
    use kotoyose_domain::{
        ApprovalMode, Surface,
        approval::{PresetId, TurnApproval},
    };
    use kotoyose_runtime::{Advice, AdviceRequest, ApprovalRegistry};
    use std::time::Duration;

    struct Quiet;

    #[async_trait]
    impl ApprovalAdvisor for Quiet {
        fn max_wait(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn advise(&self, _req: &AdviceRequest) -> Advice {
            Advice::Pass
        }
    }

    fn from(limit: Option<PresetId>) -> DelegatedFrom {
        DelegatedFrom {
            parent_conversation_key: "p".into(),
            parent_turn_id: "t".into(),
            parent_alias: "boss".into(),
            task_id: "task".into(),
            mode: "async",
            scope: "grant",
            advice: limit.map(|team_limit| ChildAdvice {
                team_limit,
                first_request: "do it".into(),
                label: "worker".into(),
            }),
        }
    }

    fn turn() -> TurnApprovals {
        TurnApprovals::new(Arc::new(ApprovalRegistry::default()), "owner")
    }

    fn advisor() -> Option<Arc<dyn ApprovalAdvisor>> {
        Some(Arc::new(Quiet))
    }

    fn policy() -> TurnApproval {
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll))
    }

    #[test]
    fn the_advisor_is_attached_only_to_a_host_policy_child_with_a_known_team_limit() {
        let limit = Some(PresetId::EditAutoAsk);
        let attached = attach_with(advisor(), &from(limit), &policy(), false, turn());
        assert!(attached.has_advisor());
        // 起動時に確かめた team limit が使われる (Deny の分類は断る)。
        assert!(!attached.over_team_limit(kotoyose_domain::approval::ToolClass::Other));
        let read_only = attach_with(
            advisor(),
            &from(Some(PresetId::ReadOnly)),
            &policy(),
            false,
            turn(),
        );
        assert!(read_only.over_team_limit(kotoyose_domain::approval::ToolClass::Execute));

        // Child (別マシン) で動く子には付けない。
        assert!(!attach_with(advisor(), &from(limit), &policy(), true, turn()).has_advisor());
        // 旧 alias (Legacy) には付けない。
        for legacy in [
            TurnApproval::Legacy {
                surface: Surface::Write,
                approval: ApprovalMode::Client,
            },
            TurnApproval::Legacy {
                surface: Surface::Read,
                approval: ApprovalMode::Auto,
            },
        ] {
            assert!(!attach_with(advisor(), &from(limit), &legacy, false, turn()).has_advisor());
        }
        // team limit を確かめていない子 (名前付き) には付けない。
        assert!(!attach_with(advisor(), &from(None), &policy(), false, turn()).has_advisor());
        // 助言者が無ければ (今の `attach`) 付かない。
        assert!(!attach_with(None, &from(limit), &policy(), false, turn()).has_advisor());
    }
}
