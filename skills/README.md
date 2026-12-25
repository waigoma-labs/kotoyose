# skills/ — 同梱 skill

各サブディレクトリが 1 つの束 (Claude Code の plugin と同じ構造) です。
束の中の skill を Kotoyose に取り込み、alias や toolset の `skills` から名前で参照して使います。

## 束の一覧

| 束 | skill | 用途 |
| --- | --- | --- |
| `kotoyose-config-bundle` | `kotoyose-config` | `config.yml` を安全に編集・検証する規約と仕様表 |
| `kotoyose-delegation-bundle` | `kotoyose-delegation` | `kotoyose` の MCP で別の alias や組み立てた組み合わせへ作業を委譲する手順 |
| `kotoyose-skills-bundle` | `kotoyose-skills` | skill の登録・alias や toolset への配線・Sources からの取り込み・束の作り方 |
| `example-bundle` | `hello-kotoyose` | skill の配線確認用の最小サンプル (marketplace には載せていません) |

`kotoyose-config-bundle`、`kotoyose-delegation-bundle`、`kotoyose-skills-bundle` は、リポジトリ直下の `.claude-plugin/marketplace.json` に載っています。

## 束の構造

```text
skills/<bundle-name>/
  .claude-plugin/
    plugin.json          # name・version・description・author などの定義
  skills/
    <skill-name>/
      SKILL.md           # frontmatter に name と description を書く
      references/        # 任意。SKILL.md から参照する資料
```

`plugin.json` の `version` は、`marketplace.json` の同じ plugin の `version` と同じ値にします。

## 入れ方

### 1. Claude Code の plugin として入れる

Claude Code 自身で使う場合の入れ方です。

```sh
claude plugin marketplace add waigoma-labs/kotoyose
claude plugin install kotoyose-config-bundle@kotoyose
claude plugin install kotoyose-delegation-bundle@kotoyose
claude plugin install kotoyose-skills-bundle@kotoyose
```

束のフォルダーを手元で検査するときは `claude plugin validate <path>` を使います。

### 2. Kotoyose の Sources から取り込む

Console の Sources 画面から、このリポジトリを取り込み元として足します。Kotoyose は取り込んだ内容を自動では更新しません。

1. Console の Sources を開き、`Add source` を選びます。
2. `Source kind` で `Claude marketplace` を選び、`Catalog location` を `GitHub` にします。
3. `Repository` に `waigoma-labs/kotoyose` (または GitHub の URL) を入れます。公開リポジトリなので `Token secret` は `None (public repository)` のままです。
4. `Load plugins` で plugin の一覧を読み、取り込む plugin を選びます。
5. `Preview` で、取り込まれる skill、名前の衝突、ファイル数を確かめます。不要な skill は外し、名前は変えられます。
6. `Install` で取り込みます。

取り込んだ skill は `skills` に登録されます。使うには、alias または toolset の `skills` にその名前を足します。
更新があるかは Sources 画面の `Check all for updates` で確かめ、`Update` で取り込み直します。
`GitHub` の `Source kind` で `Repository` と `Folder` (例: 束のフォルダー) を指定して取り込むこともできます。内容は `Preview` で確かめてください。

### 3. `skills.<name>.path` で直接指す

手元のチェックアウトを `config.yml` から直接指す方法です。

```yaml
skills:
  hello-kotoyose:
    path: skills/example-bundle/skills/hello-kotoyose
    description: skill 配線の見本

aliases:
  child-review:
    connection: claude-win
    model: example-claude
    place: "child:win"
    skills:
      - hello-kotoyose
```

この例は、`on: "child:win"` を指定した connection `claude-win` がある前提です。
`place: local` と `place: isolated` の alias も同じ書き方で skill を使えます。

| キー | 内容 |
| --- | --- |
| `skills.<name>.path` | `SKILL.md`、またはそれを含むディレクトリ |
| `skills.<name>.description` | 任意の説明 |
| `aliases.<name>.skills` | 適用する skill 名の一覧 |
| `aliases.<name>.skills_mode` | `index` (既定) か `inline`。toolset にも同名の項目があります |

編集後は検証します。

```sh
kotoyose-cli validate --config config.yml
```

## 注意

- **フォルダーごと渡してください。** `path` が `SKILL.md` というファイルなら、その 1 ファイルだけが渡り、`references/` は届きません。`SKILL.md` を含むディレクトリを指すと、付属ファイルも渡ります。
- 付属ファイルには上限があります。1 つの skill は 256 ファイルまで、階層は 8 まで、既定ではファイル 1 つが 2 MiB、skill 全体が 16 MiB までです。symlink と `.git` は読み飛ばし、上限を超えたファイルも読み飛ばします (`SKILL.md` は必ず読みます)。サイズの上限は設定の `settings.skill_limits` で変えられます。
- `skills_mode: index` では、名前・説明・`SKILL.md` のパスだけを system prompt に渡し、本文はエージェントが必要なときに読みます。`inline` では `SKILL.md` の本文をそのまま渡します。ファイルを読めない driver (`openai`) は、指定に関わらず `inline` として扱い、`references/` の中身は渡りません。
- Host (`local` / `isolated`) の実行では、skill は system prompt の `prompts` の後ろに加わります。`child:<slug>` では子機へ渡します。
- Host の実行では、接続の `data_policy` が `no_training` 以外のとき、skill を適用しません。
- 相対パスはサーバーの作業ディレクトリが基準です。`~` は展開しません。
- 検証はファイルの実在を確認しません。読めない場合は実行時に失敗します。

設定全体の仕様は [kotoyose-config の仕様表](kotoyose-config-bundle/skills/kotoyose-config/references/schema.md) を参照してください。
