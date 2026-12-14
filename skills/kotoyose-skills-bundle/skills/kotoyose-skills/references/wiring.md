# skill の配線

正本は `crates/kotoyose-domain/src/config.rs` (`SkillsMode`)、`crates/kotoyose-runtime/src/skills.rs`、
`crates/kotoyose-server/src/library.rs`、`crates/kotoyose-server/src/routes/chat_prepare.rs` です。
本書と食い違う場合はソースを信じてください。

## 1. 登録する

```yaml
skills:
  review-guide:
    path: /srv/skills/review-guide     # SKILL.md を含むフォルダー
    description: レビューの観点         # 任意
```

| キー | 型 | 備考 |
| --- | --- | --- |
| `path` | 文字列 (省略可、書くなら空不可) | フォルダーか `SKILL.md` ファイル。省略すると管理型で、本文は Kotoyose が保存する |
| `description` | 文字列 | 任意。あれば index の説明に使い、`SKILL.md` の frontmatter より優先する |

- 名前は slug (英数字と `-` `_` `.`、`..` を含まない) です。長さは設定の検証では調べませんが、実行時に 128 バイトを超えると skill の検証で失敗します。
- `path` を書くとリンク型で、外部のファイルが正本です。実行のたびに読みます。
- `path` を省略すると管理型です。Console の Skills 画面 (Library) で本文を編集します。実行時に `SKILL.md` が保存されていないと、その turn は失敗します。
- 相対パスはサーバーの作業ディレクトリが基準です。`~` は展開しません。絶対パスを書いてください。
- `path` がフォルダーでなければ、ファイル名に関わらず、そのファイル 1 つの本文が `SKILL.md` として渡ります。付属ファイルが要るときはフォルダーを指してください。
- Kotoyose の状態や認証情報の置き場所に当たるパスは、サーバーが拒否します。

## 2. 付ける

| 場所 | キー |
| --- | --- |
| 平たい alias | `aliases.<name>.skills` (名前の一覧)、`skills_mode` |
| toolset | `toolsets.<name>.skills`、`skills_mode` |

```yaml
toolsets:
  coding:
    skills: [review-guide]
    skills_mode: index
aliases:
  coding-sonnet:
    compose: {model: claude/claude-sonnet-5-5, toolset: coding, place: host}
```

- `compose` の alias は、`compose.toolset` が指す toolset の `skills` と `skills_mode` を使います。
- 平たい alias は、alias 自身の `skills` と `skills_mode` を使います。
- 並べた順に system prompt へ加わります。`skills` の名前は `skills` セクションにあること。検証が参照を調べます。
- skill は `prompts` の後ろに加わります。

## 3. `skills_mode`: `index` か `inline`

| 値 | system prompt に入るもの | 向く場面 |
| --- | --- | --- |
| `index` (既定) | 名前・説明・`SKILL.md` のパスだけ。説明は 200 文字までに切る。本文はエージェントが必要なときに読む | skill が複数ある、資料が大きい、普段は使わない |
| `inline` | `SKILL.md` の本文をそのまま。ファイルが 2 つ以上あるときは、展開先のフォルダーも添える | 毎回必ず読ませたい短い skill |

- 説明は、設定の `description`、`SKILL.md` の frontmatter の `description`、本文の最初の行の順に使います。
- ファイルを読めない driver (`openai`) は、指定に関わらず `inline` として扱います。付属ファイルは渡りません。
- `index` は prompt を短く保てますが、エージェントがファイルを読めることが前提です。

## 4. 実行場所ごとの渡り方

- Host (`local` / `isolated`): skill をサーバーのデータ領域へ読み取り専用で展開し、そのパスを prompt に書きます。同じ内容は展開を再利用します。
  `isolated` の実行 (Linux のみ。bwrap を使います) では、展開先を sandbox 内の `/run/kotoyose/skills/<name>` へ読み取り専用で bind し、prompt にはそのパスを書きます。
- 子機 (`child:<slug>`): Host は skill のファイルのツリーを解決して子機へ送ります。子機が展開し、受け取ったツリーを検証し直します。

## 5. `data_policy` による制限

接続の `data_policy` が `no_training` 以外のとき、Host の実行は skill を適用しません (`mcps` と `cwd` も外れ、`surface` は `read` になります)。
子機の実行にはこの制限を適用しません。

**対処**: skill を使いたい alias には、`data_policy: no_training` の接続を使います。

## 6. 上限

| 項目 | 上限 |
| --- | --- |
| 1 つの skill のファイル数 | 256 |
| 相対パスの階層 | 8 |
| 相対パスの長さ | 512 バイト |
| 1 ファイル | 2 MiB (既定) |
| 1 skill の合計 | 16 MiB (既定) |

- サイズは `settings.skill_limits` の `file_bytes` (64 KiB〜64 MiB) と `skill_bytes` (`file_bytes`〜256 MiB) で変えられます。
- リンク型のフォルダーを読むときは、`SKILL.md` 以外について、symlink と `.git`、ファイル上限か合計上限を超えるファイル、深すぎる階層や不正なパスのファイル、256 ファイルを超える分を読み飛ばします (警告を記録するだけで、turn は続きます)。`SKILL.md` は必ず読み、読めないか上限を超えると turn が失敗します。
- 読み込んだ後の検証 (名前、`SKILL.md` の有無と UTF-8、ファイル数、階層、パスの長さ、各ファイルと合計のサイズ) に通らない skill は、その turn を失敗させます。管理型 (Library に保存) の skill は読み飛ばしがないため、上限を超えるとこの検証で失敗します。
- `SKILL.md` は UTF-8 のテキストである必要があります。

## 7. 確かめ方

- `kotoyose-cli validate --config config.yml` が `Configuration valid` を出すこと。
- 使う alias で短い依頼を送り、skill の名前が参照されていること。
