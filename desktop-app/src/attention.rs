//! 件数の更新から、タスクバーに対する操作 (重ね絵の更新・点滅) を決める。純粋な状態遷移。
//!
//! 数え方は Host の `counts.total` を信じ、ここでは足し算をしない。点滅は「増えた」ときだけで、同じ件数の再送では光らせない。

use crate::ipc::Counts;

/// 重ね絵の変更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    Clear,
    /// アイコンに描く文字 (`3`、`99+`)。
    Show(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Effects {
    pub overlay: Option<Overlay>,
    pub flash: bool,
}

#[derive(Debug)]
pub struct Attention {
    /// 重ね絵に反映した合計。`None` は、反映に失敗して分からない状態 (次の更新で必ず送り直す)。
    shown: Option<u32>,
}

impl Default for Attention {
    fn default() -> Self {
        Self { shown: Some(0) }
    }
}

impl Attention {
    pub fn apply(&mut self, counts: Counts, new_items: u32) -> Effects {
        let overlay = (self.shown != Some(counts.total)).then(|| match badge_label(counts.total) {
            Some(label) => Overlay::Show(label),
            None => Overlay::Clear,
        });
        self.shown = Some(counts.total);
        Effects {
            overlay,
            flash: new_items > 0 && counts.total > 0,
        }
    }

    /// 重ね絵の反映に失敗したとき。同じ合計でも、次の更新でもう一度送る。
    pub fn overlay_failed(&mut self) {
        self.shown = None;
    }
}

/// 重ね絵に描く文字。0 は外す (`None`)、100 以上は `99+`。
pub fn badge_label(total: u32) -> Option<String> {
    match total {
        0 => None,
        1..=99 => Some(total.to_string()),
        _ => Some("99+".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(total: u32) -> Counts {
        Counts {
            approvals: total,
            questions: 0,
            unread: 0,
            total,
        }
    }

    #[test]
    fn labels() {
        assert_eq!(badge_label(0), None);
        assert_eq!(badge_label(7).as_deref(), Some("7"));
        assert_eq!(badge_label(99).as_deref(), Some("99"));
        assert_eq!(badge_label(100).as_deref(), Some("99+"));
        assert_eq!(badge_label(250_000).as_deref(), Some("99+"));
    }

    #[test]
    fn overlay_changes_only_when_the_total_changes() {
        let mut attention = Attention::default();
        assert_eq!(attention.apply(counts(0), 0), Effects::default());
        assert_eq!(
            attention.apply(counts(2), 2),
            Effects {
                overlay: Some(Overlay::Show("2".into())),
                flash: true
            }
        );
        assert_eq!(attention.apply(counts(2), 0), Effects::default());
        assert_eq!(
            attention.apply(counts(1), 0),
            Effects {
                overlay: Some(Overlay::Show("1".into())),
                flash: false
            }
        );
        assert_eq!(
            attention.apply(counts(0), 0),
            Effects {
                overlay: Some(Overlay::Clear),
                flash: false
            }
        );
    }

    #[test]
    fn flash_needs_a_new_item_and_a_nonzero_total() {
        let mut attention = Attention::default();
        // 件数が増えていなくても、新しい項目 (別の会話の承認など) が来たら光る。
        attention.apply(counts(1), 1);
        assert!(attention.apply(counts(1), 1).flash);
        // 合計が 0 なら、新しい項目の通知が遅れて来ても光らせない。
        assert!(!attention.apply(counts(0), 1).flash);
        assert!(!attention.apply(counts(3), 0).flash);
    }

    #[test]
    fn a_failed_overlay_is_sent_again_with_the_same_total() {
        let mut attention = Attention::default();
        let first = attention.apply(counts(3), 1);
        assert_eq!(first.overlay, Some(Overlay::Show("3".into())));
        attention.overlay_failed();
        // 件数が同じでも、反映できていないので送り直す。点滅は新しい項目がなければしない。
        assert_eq!(
            attention.apply(counts(3), 0),
            Effects {
                overlay: Some(Overlay::Show("3".into())),
                flash: false
            }
        );
        assert_eq!(attention.apply(counts(3), 0), Effects::default());
        // 外す操作が失敗した場合も、0 のまま送り直す。
        attention.apply(counts(0), 0);
        attention.overlay_failed();
        assert_eq!(attention.apply(counts(0), 0).overlay, Some(Overlay::Clear));
    }
}
