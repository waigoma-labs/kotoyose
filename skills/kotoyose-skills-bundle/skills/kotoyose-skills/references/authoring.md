# 束 (plugin) を作って配る

束は Claude Code の plugin と同じ構造です。Claude Code の `claude plugin install` でも、Kotoyose の Sources でも取り込めます。
このリポジトリの `skills/` と `.claude-plugin/marketplace.json` が実例です。

## 1. 束の構造

```text
<repo>/
  .claude-plugin/
    marketplace.json          # 束の一覧 (配るときだけ)
  skills/
    <bundle-name>/
      .claude-plugin/
        plugin.json           # 束の定義
      skills/
        <skill-name>/
          SKILL.md            # frontmatter に name と description
          references/         # 任意。SKILL.md から参照する資料
```

- skill は `<bundle>/skills/<skill-name>/` に置きます。`plugin.json` に `skills` がなければ、`skills/` の直下の各フォルダーが skill です。
- `SKILL.md` は UTF-8 のテキストにします。frontmatter の `name` は slug (英数字と `-` `_` `.`) にします。そうでないと、フォルダー名が使われます。
- `SKILL.md` は短くし、詳細は `references/` に分けます。`SKILL.md` から、いつ何を読むかを案内します。
- 上限は 1 skill あたり 256 ファイル、階層 8、既定でファイル 1 つが 2 MiB、全体が 16 MiB です。[wiring.md](wiring.md) を参照してください。
- Kotoyose が取り込むのは skill (と MCP の下書き) だけです。`commands/`、`agents/`、`hooks/`、`output-styles/` は取り込まれません。

## 2. `plugin.json`

```json
{
  "name": "example-bundle",
  "version": "0.1.0",
  "description": "束の説明。",
  "author": { "name": "example" },
  "homepage": "https://example.invalid/repo",
  "repository": "https://example.invalid/repo",
  "license": "Apache-2.0",
  "keywords": ["example"]
}
```

| 項目 | 内容 |
| --- | --- |
| `name` | 束の名前。`marketplace.json` の plugin の `name` と同じにする |
| `version` | 版。`marketplace.json` の同じ plugin の `version` と同じ値にする |
| `description` | 束の説明 |
| `author` / `homepage` / `repository` / `license` / `keywords` | 配る束では書く |

## 3. `marketplace.json`

```json
{
  "name": "example",
  "owner": { "name": "example" },
  "metadata": {
    "description": "カタログの説明。",
    "pluginRoot": "./skills"
  },
  "plugins": [
    {
      "name": "example-bundle",
      "source": "example-bundle",
      "description": "束の説明。",
      "version": "0.1.0",
      "category": "development",
      "keywords": ["example"]
    }
  ]
}
```

- `plugins[].source` に `/` を含まない相対パスを書くと、`metadata.pluginRoot` が前に付きます (上の例では `./skills/example-bundle`)。
- 取得元は、相対パスのほかに GitHub と npm を書けます。[sources.md](sources.md) を参照してください。
- Kotoyose の Sources が読むのは、カタログの `name`、`plugins[].name`・`description`・`version`・`source`、`metadata.pluginRoot` です。

## 4. 版の付け方

- 内容を変えたら `plugin.json` と `marketplace.json` の `version` を一緒に上げます。両者がずれると、配る側の表示と実体が食い違います。
- GitHub から取り込んだ束の更新確認は、追っているブランチの先頭と取り込んだ SHA を (取り込んだフォルダーについて) 比べます。版の文字列は使いません。
  それでも、利用者が変更を判断できるよう版は上げます。
- 目安: 手順や仕様表の追加は minor、誤りの訂正は patch、skill の削除や名前の変更は major です。

## 5. 公開前の点検

1. `claude plugin validate <束のフォルダー>` と、リポジトリ直下で `claude plugin validate .` が通ること。
2. `plugin.json` と `marketplace.json` で、`name` と `version` が一致すること。
3. 各 `SKILL.md` に `name` と `description` があること。`description` は、いつ使うかが分かる文にします。
4. 個人のパス、実在のホスト名、LAN の IP、秘密の値を書いていないこと。例のホストは `example.invalid` を使います。
5. 書いた仕様を、実装 (ソース) で確かめたこと。確かめられない点は書きません。
6. Sources のプレビューで、意図した skill とファイル数だけが出ること。
