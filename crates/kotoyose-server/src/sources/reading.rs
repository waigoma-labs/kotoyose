//! 取り込む前の検査で、モデルに読ませる順と分け方。
//!
//! - 名前と大きさだけで決める。内容の digest が同じなら、記録した続きから同じ順で読める。
//! - 読む順は、指示 (`SKILL.md`) と MCP の定義、小さい指示とスクリプト、データ。大きなファイルは
//!   先に枠を使い切るので最後にし、別に頼まれるまで読まない。後回しにした分は「読んでいない」と出す。
use std::borrow::Cow;

use kotoyose_sources::{
    bundle::Bundle,
    inspect::{Coverage, SubjectContent, Unread, subjects},
};
use serde::{Deserialize, Serialize};

/// 1 回の呼び出しへ入れる内容の量 (文字)。
pub(super) const PART_CHARS: usize = 60_000;
/// 1 回のリクエストで動かす呼び出しの上限。同時に動かすので、応答はその 1 回分の締め切りで返る。
pub(super) const CALLS_PER_REQUEST: usize = 4;
/// 続きを読むボタンを 1 回押したときの上限。画面が `CALLS_PER_REQUEST` ずつに分けて頼む。
const CALLS_PER_PRESS: usize = CALLS_PER_REQUEST * 2;
/// これを超えるファイルは「大きなファイル」として分ける。
const LARGE_FILE_CHARS: usize = PART_CHARS * 4;
/// これを超えるデータの形式のファイルは、指示とスクリプトの後に読む。小さいものは設定のことが多い。
const LARGE_DATA_CHARS: usize = 20_000;
const DATA_EXTENSIONS: [&str; 9] = [
    "csv", "json", "jsonl", "lock", "map", "ndjson", "svg", "tsv", "xml",
];

/// どこを読むか。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scope {
    /// 最初から読む。
    #[default]
    Start,
    /// 大きなファイルを除く、まだ読んでいない所。
    Rest,
    /// まだ読んでいない大きなファイル。
    Large,
}

/// 続きを読むボタン 1 つ分の見込み。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Step {
    pub scope: Scope,
    /// 残っているファイルの数。
    pub files: usize,
    /// 1 回押すと行う呼び出しの数。
    pub calls: usize,
    /// 最後まで読むのに要る呼び出しの数。
    pub total_calls: usize,
}

/// ファイルの一部。`file` は `unread` の中の位置、範囲は文字の位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Piece {
    pub file: usize,
    pub from: usize,
    pub to: usize,
}

/// 内容を `subjects` の順に並べたもの。文字でないファイルは名前だけを使う。
pub(super) struct Texts<'a> {
    texts: Vec<Option<Cow<'a, str>>>,
    pub everything: Coverage,
    pub binary: Vec<String>,
}

impl<'a> Texts<'a> {
    pub fn of(bundle: &'a Bundle) -> Self {
        let mut texts = Vec::new();
        let mut unread = Vec::new();
        let mut binary = Vec::new();
        for (index, subject) in subjects(bundle).into_iter().enumerate() {
            match subject.content {
                SubjectContent::Text(text) => {
                    let chars = text.chars().count();
                    unread.push(Unread {
                        index,
                        path: subject.path,
                        bytes: text.len(),
                        chars,
                        ranges: vec![(0, chars)],
                    });
                    texts.push(Some(text));
                }
                SubjectContent::Binary(_) => {
                    binary.push(subject.path);
                    texts.push(None);
                }
            }
        }
        unread.sort_by_key(|file| (rank(file), file.chars, file.index));
        Self {
            texts,
            everything: Coverage {
                files: unread.len(),
                unread,
            },
            binary,
        }
    }

    pub fn slice(&self, file: &Unread, piece: Piece) -> &str {
        let text = self.texts.get(file.index).and_then(Option::as_deref);
        let text = text.unwrap_or_default();
        let at = |chars| {
            text.char_indices()
                .nth(chars)
                .map_or(text.len(), |(index, _)| index)
        };
        &text[at(piece.from)..at(piece.to)]
    }
}

fn rank(file: &Unread) -> u8 {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let data = || {
        name.rsplit_once('.')
            .is_some_and(|(_, ext)| DATA_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
    };
    if name == "SKILL.md" || file.path.starts_with("MCP server: ") {
        0
    } else if file.chars > LARGE_FILE_CHARS {
        3
    } else if file.chars > LARGE_DATA_CHARS && data() {
        2
    } else {
        1
    }
}

fn is_large(file: &Unread) -> bool {
    rank(file) == 3
}

/// まだ読んでいない所を、呼び出しの単位に分ける。1 つに収まらないファイルは次の単位へ続ける。
pub(super) fn parts(unread: &[Unread], scope: Scope) -> Vec<Vec<Piece>> {
    let large = match scope {
        // 大きなファイルしか無い取り込み元でも、最初の 1 回で何かを読む。
        Scope::Start => unread.iter().all(is_large),
        Scope::Rest => false,
        Scope::Large => true,
    };
    let mut parts: Vec<Vec<Piece>> = Vec::new();
    let mut left = 0;
    let files = unread.iter().enumerate();
    for (file, item) in files.filter(|(_, item)| is_large(item) == large) {
        for &(from, to) in &item.ranges {
            let mut at = from;
            loop {
                if left == 0 {
                    parts.push(Vec::new());
                    left = PART_CHARS;
                }
                let end = to.min(at + left);
                let part = parts.last_mut().expect("at least one part");
                part.push(Piece {
                    file,
                    from: at,
                    to: end,
                });
                left -= end - at;
                at = end;
                if at == to {
                    break;
                }
            }
        }
    }
    parts
}

/// 読み終えた所を除く。最後まで読んだファイルは `ranges` が空になる。
pub(super) fn mark_read(unread: &mut [Unread], piece: Piece) {
    let ranges = &mut unread[piece.file].ranges;
    *ranges = std::mem::take(ranges)
        .into_iter()
        .flat_map(|(from, to)| [(from, to.min(piece.from)), (from.max(piece.to), to)])
        .filter(|(from, to)| from < to)
        .collect();
}

/// 続きを読むボタン。普通のファイルと大きなファイルを分けて出す。
pub(crate) fn next_steps(coverage: &Coverage) -> Vec<Step> {
    [Scope::Rest, Scope::Large]
        .into_iter()
        .filter_map(|scope| {
            let total_calls = parts(&coverage.unread, scope).len();
            let files = coverage.unread.iter();
            (total_calls > 0).then(|| Step {
                scope,
                files: files
                    .filter(|file| is_large(file) == (scope == Scope::Large))
                    .count(),
                calls: total_calls.min(CALLS_PER_PRESS),
                total_calls,
            })
        })
        .collect()
}
