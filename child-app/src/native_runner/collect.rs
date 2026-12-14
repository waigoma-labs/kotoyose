use super::emit;
use crate::{frame::Frame, runner::Event, state::Policy};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use kotoyose_storage::importer::{
    cursor_editor::{self, ComposerUnit, Platform},
    discover::{CHILD_VISITED_LIMIT, SOURCES, discover, parse, redact_value, source_names},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::mpsc;

const MAX_BATCH: usize = 256 * 1024;

/// 収集の 1 単位。ファイル 1 つ、または Cursor エディタの composer 1 つ。
enum Item {
    File(PathBuf),
    Composer(PathBuf, ComposerUnit),
}

impl Item {
    /// `(パスの hash, 更新時刻 ns, サイズ)`。composer は `(hash(<db>#<id>), 更新時刻 ns, bubble キー数)`。
    fn identity(&self) -> Result<(String, u64, u64)> {
        let hash =
            |path: &Path| format!("sha256:{}", super::hash(path.to_string_lossy().as_bytes()));
        Ok(match self {
            Self::File(path) => {
                let metadata = std::fs::metadata(path)?;
                let nanos = metadata
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos();
                (hash(path), nanos as u64, metadata.len())
            }
            Self::Composer(db, unit) => {
                let (nanos, bubbles) = unit.fingerprint();
                (hash(&unit.key_path(db)), nanos as u64, bubbles)
            }
        })
    }

    /// `Ok(None)`: composerData の status がまだ確定していない composer (読まない)。
    fn parse(&self, source: &str) -> Result<Option<Vec<kotoyose_storage::ImportedTurn>>> {
        Ok(match self {
            Self::File(path) => Some(parse(source, path)?),
            Self::Composer(db, unit) => {
                let status = cursor_editor::composer_status(db, &unit.id)?;
                cursor_editor::status_settled(status.as_deref())
                    .then(|| cursor_editor::parse_composer(db, unit))
                    .transpose()?
            }
        })
    }
}

/// host が送る既知の指紋。キーは完全な hash か、先頭 16 文字 (`sha256:` を除く) の短い形。
fn is_known(known: &Value, hash: &str, nanos: u64, size: u64) -> bool {
    let short = hash.strip_prefix("sha256:").unwrap_or(hash);
    let short = short.get(..16).unwrap_or(short);
    let want = json!([nanos, size]);
    known[hash] == want || known[short] == want
}

/// 1 つの turn を batch の半分に収める。収まらない分は response を切り詰めて `truncated` を立てる。
/// prompt などで収まらなければ false。
fn fit_turn(value: &mut Value) -> Result<bool> {
    // 後から足す `redacted` の分の余裕を残す。
    let limit = MAX_BATCH / 2 - 256;
    let size = serde_json::to_vec(value)?.len();
    if size < limit {
        return Ok(true);
    }
    let Some(response) = value["response"].as_str().map(str::to_owned) else {
        return Ok(false);
    };
    // JSON の文字列は元より短くならないので、超過分を切れば収まる。念のため繰り返す。
    let mut keep = response.len().saturating_sub(size - limit + 1);
    loop {
        let mut cut = keep;
        while !response.is_char_boundary(cut) {
            cut -= 1;
        }
        value["response"] = json!(response[..cut]);
        value["truncated"] = json!(true);
        if serde_json::to_vec(value)?.len() < limit {
            return Ok(true);
        }
        if cut == 0 {
            return Ok(false);
        }
        keep = cut / 2;
    }
}

/// Cursor エディタの DB から、`since` 以降に更新された composer を新しい順に返す。
/// DB が無ければ空。読めなければ Err (他のツールの収集は止めない)。
/// 書き込み途中 (更新から間もない・生成中) の composer は読まず、その数を別に返す。
async fn editor_items(
    user_home: &Path,
    since: Option<DateTime<Utc>>,
) -> Result<(Vec<Item>, usize)> {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let db = cursor_editor::editor_db_path(Platform::current(), user_home, appdata.as_deref());
    let found = db.clone();
    let units = tokio::task::spawn_blocking(move || -> Result<Vec<ComposerUnit>> {
        if !cursor_editor::editor_db_present(&found)? {
            return Ok(vec![]);
        }
        Ok(cursor_editor::list_composers(&found)?)
    })
    .await??;
    let since_ns = since.and_then(|s| s.timestamp_nanos_opt()).map(i128::from);
    let now_ms = Utc::now().timestamp_millis();
    let mut deferred = 0;
    let items = units
        .into_iter()
        .filter(|u| since_ns.is_none_or(|ns| u.fingerprint().0 as i128 >= ns))
        .filter(|u| {
            let settled = u.is_settled(now_ms);
            deferred += usize::from(!settled);
            settled
        })
        .map(|u| Item::Composer(db.clone(), u))
        .collect();
    Ok((items, deferred))
}

struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(super) async fn run(
    sender: &mpsc::Sender<Event>,
    id: u32,
    policy: &Policy,
    payload: &Value,
    user_home: &Path,
) -> Result<()> {
    let source = payload["source_kind"].as_str().unwrap_or("all");
    let names = source_names();
    ensure!(
        source == "all" || names.contains(&source),
        "unsupported session source"
    );
    let sources: Vec<&'static str> = names
        .into_iter()
        .filter(|s| {
            (source == "all" || source == *s)
                && policy
                    .session_import_sources
                    .iter()
                    .any(|allowed| allowed == "all" || allowed == s)
        })
        .collect();
    ensure!(
        !sources.is_empty() && (source == "all" || sources.contains(&source)),
        "session collection refused by child policy"
    );
    let max_files = limit(payload, "max_files", 200, 2000)?;
    let max_turns = limit(payload, "max_turns", 2000, 10000)?;
    let since = payload
        .get("since")
        .filter(|v| !v.is_null())
        .map(|s| {
            DateTime::parse_from_rfc3339(s.as_str().context("invalid since")?)
                .map(|d| d.with_timezone(&Utc))
                .map_err(anyhow::Error::from)
        })
        .transpose()?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let _guard = Cancel(cancelled.clone());
    let user_home = user_home.to_owned();
    let known = payload["known_files"].clone();
    let mut files_scanned = 0;
    let mut skipped = 0;
    let mut turns_emitted = 0;
    let mut errors = Vec::new();
    let mut redactions = 0;
    let mut skipped_since = 0;
    let mut truncations = 0;
    // この呼び出しで読めなかった (上限・書き込み途中) 単位の数。host はこれが 0 になるまで続ける。
    let mut remaining = 0;
    for source in sources {
        let items: Vec<Item> = if source == cursor_editor::SOURCE {
            match editor_items(&user_home, since).await {
                Ok((items, deferred)) => {
                    remaining += deferred;
                    items
                }
                Err(_) => {
                    errors.push(format!("{source}: scan failed"));
                    continue;
                }
            }
        } else {
            let relative = SOURCES
                .iter()
                .find(|(s, _)| *s == source)
                .map_or("", |(_, relative)| *relative);
            let root = user_home.join(relative);
            let stop = cancelled.clone();
            tokio::task::spawn_blocking(move || {
                // 既知のファイルを飛ばしたあとの新しい順に進めるので、ここでは件数で切らない。
                discover(&root, source, &stop, usize::MAX, CHILD_VISITED_LIMIT)
            })
            .await??
            .into_iter()
            .map(Item::File)
            .collect()
        };
        let mut items = items.into_iter();
        while let Some(item) = items.next() {
            let (hash, nanos, size) = item.identity()?;
            if is_known(&known, &hash, nanos, size) {
                skipped += 1;
                continue;
            }
            if files_scanned >= max_files || turns_emitted >= max_turns {
                // 上限に達した。未読の単位を数えて終わる。
                remaining += 1;
                for rest in items.by_ref() {
                    let unknown = rest
                        .identity()
                        .is_ok_and(|(h, n, s)| !is_known(&known, &h, n, s));
                    remaining += usize::from(unknown);
                }
                break;
            }
            files_scanned += 1;
            let stop = cancelled.clone();
            let parsed = tokio::task::spawn_blocking(move || {
                ensure!(!stop.load(Ordering::Relaxed), "collection cancelled");
                item.parse(source)
            })
            .await?;
            let turns = match parsed {
                Ok(Some(turns)) => turns,
                // 生成中。読まず、次の収集で読む。
                Ok(None) => {
                    files_scanned -= 1;
                    remaining += 1;
                    continue;
                }
                // batch を出さないので、host は指紋を記録せず、次に読み直す。
                Err(_) => {
                    errors.push(format!("{source}:{hash}: parse failed"));
                    continue;
                }
            };
            let last = turns.last().map(|t| t.turn_index);
            let file_skipped = turns
                .iter()
                .filter(|t| since.is_some_and(|s| t.completed_at < s))
                .count();
            skipped_since += file_skipped;
            let chosen: Vec<_> = turns
                .into_iter()
                .filter(|t| since.is_none_or(|s| t.completed_at >= s))
                .collect();
            // The host may only replace old rows of a session when every turn of it is sent.
            let windowed =
                since.is_some() || chosen.len() > max_turns.saturating_sub(turns_emitted);
            let mut selected = chosen.into_iter();
            let base = json!({"source_kind":source,"source_path_hash":hash,"file_mtime_ns":nanos,"file_size":size,"last_turn_index":last,"file_skipped_since":file_skipped,"windowed":windowed,"complete":true});
            let mut batch = base.clone();
            batch["turns"] = json!([]);
            while turns_emitted < max_turns {
                let Some(turn) = selected.next() else {
                    break;
                };
                let mut value = serde_json::to_value(turn)?;
                redact_value(&mut value);
                value["truncated"] = json!(false);
                // 1 つの大きな turn で収集全体を止めない。response を切り詰め、prompt でも収まらなければ飛ばす。
                if !fit_turn(&mut value)? {
                    errors.push(format!("{source}:{hash}: turn too large"));
                    continue;
                }
                truncations += usize::from(value["truncated"] == true);
                let redacted = serde_json::to_string(&value)?.contains("[REDACTED]");
                redactions += usize::from(redacted);
                value["redacted"] = json!(redacted);
                if serde_json::to_vec(&batch)?.len() + serde_json::to_vec(&value)?.len() > MAX_BATCH
                {
                    emit(sender, Frame::try_new(id, "session_collect_batch", batch)?).await?;
                    batch = base.clone();
                    batch["turns"] = json!([]);
                }
                batch["turns"]
                    .as_array_mut()
                    .expect("batch turns")
                    .push(value);
                turns_emitted += 1;
            }
            if selected.next().is_some() {
                batch["file_skipped_since"] = json!(file_skipped + 1);
                // 件数の上限で切れた。host は指紋を記録せず、次に続きを読む。
                batch["complete"] = json!(false);
            }
            emit(sender, Frame::try_new(id, "session_collect_batch", batch)?).await?;
        }
    }
    emit(sender, Frame::new(id,"session_collect_done",json!({"files_scanned":files_scanned,"files_skipped_unchanged":skipped,"turns_collected":turns_emitted,"turns_skipped_since":skipped_since,"redactions_count":redactions,"truncations_count":truncations,"files_remaining":remaining,"errors":errors,"child_origin_hint":policy.session_import_origin_hint}))).await
}

fn limit(payload: &Value, name: &str, default: usize, maximum: usize) -> Result<usize> {
    let Some(value) = payload.get(name) else {
        return Ok(default);
    };
    Ok(value
        .as_u64()
        .context("collection limits must be nonnegative integers")?
        .min(maximum as u64) as usize)
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    #[test]
    fn newest_files_are_selected_before_limit() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for (name, seconds) in [("a.jsonl", 1), ("z.jsonl", 3), ("m.jsonl", 2)] {
            let path = root.join(name);
            let file = std::fs::File::create(path).unwrap();
            file.set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
            )
            .unwrap();
        }
        let selected = discover(
            root,
            "claude",
            &AtomicBool::new(false),
            2,
            CHILD_VISITED_LIMIT,
        )
        .unwrap();
        assert_eq!(selected, vec![root.join("z.jsonl"), root.join("m.jsonl")]);
    }
}
