//! 会話の作業フォルダ (`session_settings.cwd`) を agent が変えた (`set_working_folder`) ことの記録。
//!
//! Console は送信のたびに画面が持つ cwd を送り、サーバーが保存し直す。待ちキューや自動起床の turn も、前の
//! 設定から組み立てる。変更を知らない側の古い値で戻らないように、利用者が設定を選び直すまで、変更前の値で
//! 届いた turn の cwd を変更後に読み替える。記録は Host のメモリにだけ持つ (再起動で消える)。
use kotoyose_storage::{SessionRepository, SessionSettings, SessionSettingsPatch, StorageError};
use std::collections::HashMap;
use tokio::sync::Mutex;

/// agent が変えた後の値と、古い値 (画面や前の turn が持ちうるもの)。
struct Move {
    stale: Vec<Option<String>>,
    to: String,
}

#[derive(Default)]
pub(crate) struct FolderMoves(Mutex<HashMap<String, Move>>);

pub(crate) enum MoveError {
    /// 保存値が想定と違う (turn の間に利用者が選び直した)。
    ChangedByUser,
    Storage(StorageError),
}

impl From<StorageError> for MoveError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

impl FolderMoves {
    /// 保存値が `expected` のままなら `to` を保存し、置き換えた保存値を返す。
    /// `turn_cwd` は、この turn が送ってきた cwd。
    pub(crate) async fn save(
        &self,
        sessions: &SessionRepository,
        key: &str,
        expected: Option<&str>,
        turn_cwd: Option<&str>,
        to: &str,
    ) -> Result<Option<String>, MoveError> {
        let mut moves = self.0.lock().await;
        let current = sessions.get_session_settings(key).await?.cwd;
        if current.as_deref() != expected {
            return Err(MoveError::ChangedByUser);
        }
        let patch = SessionSettingsPatch {
            cwd: Some(Some(to.to_owned())),
            ..Default::default()
        };
        sessions.patch_session_settings(key, &patch).await?;
        // 続けて変えたときは、それより前の古い値も残す。
        let mut stale = moves
            .remove(key)
            .filter(|earlier| Some(earlier.to.as_str()) == current.as_deref())
            .map_or_else(Vec::new, |earlier| earlier.stale);
        stale.extend([turn_cwd.map(str::to_owned), current.clone()]);
        stale.retain(|value| value.as_deref() != Some(to));
        stale.dedup();
        moves.insert(
            key.to_owned(),
            Move {
                stale,
                to: to.to_owned(),
            },
        );
        Ok(current)
    }

    /// 始める turn の cwd が古い値なら、変更後の値に読み替える。`server_built` は、前の設定からサーバーが
    /// 組み立てた turn (待ちキュー・自動起床)。画面からの送信で cwd が無いものは、保存値を書き換えないので
    /// そのままにする (利用者が「フォルダ無し」を選んだ場合を含む)。
    pub(crate) async fn refresh(
        &self,
        sessions: &SessionRepository,
        key: &str,
        cwd: &mut Option<String>,
        server_built: bool,
    ) -> Result<(), StorageError> {
        let mut moves = self.0.lock().await;
        let Some(moved) = moves.get(key) else {
            return Ok(());
        };
        let saved = sessions.get_session_settings(key).await?.cwd;
        if saved.as_deref() != Some(&moved.to) {
            moves.remove(key);
        } else if cwd.as_deref() != Some(&moved.to) {
            if moved.stale.contains(cwd) {
                if cwd.is_some() || server_built {
                    *cwd = Some(moved.to.clone());
                }
            } else if cwd.is_some() {
                // 画面で別のフォルダを選んだ送信。以後は読み替えない。
                moves.remove(key);
            }
        }
        Ok(())
    }

    /// 利用者による設定の保存。フォルダ・場所・alias を選んだら、以後は読み替えない
    /// (前のフォルダを選び直した場合も、利用者の選択を通す)。
    pub(crate) async fn save_user_choice(
        &self,
        sessions: &SessionRepository,
        key: &str,
        patch: &SessionSettingsPatch,
    ) -> Result<SessionSettings, StorageError> {
        let mut moves = self.0.lock().await;
        let settings = sessions.patch_session_settings(key, patch).await?;
        if patch.cwd.is_some() || patch.place.is_some() || patch.alias.is_some() {
            moves.remove(key);
        }
        Ok(settings)
    }
}
