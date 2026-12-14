# Sources から取り込む

正本は `crates/kotoyose-sources/src/` と `crates/kotoyose-server/src/routes/admin_sources.rs` です。
本書と食い違う場合はソースを信じてください。
Console の Sources 画面での手順は、リポジトリの `skills/README.md` にもあります。

## 1. 取り込み元の種類

| 種類 | 指定するもの | 備考 |
| --- | --- | --- |
| marketplace | カタログの場所 (GitHub かサーバー上のフォルダー) と plugin の名前 | カタログは `.claude-plugin/marketplace.json`。plugin ごとに取得元を持つ |
| GitHub | `owner/repo`、任意で `Folder` (リポジトリ内のフォルダー)、任意で参照 (ブランチ・タグ・SHA)、任意で `Token secret` | 参照を省くと既定のブランチを追う |
| Local | サーバー上の絶対パス | Host のファイルを読む。相対パスは拒否。認証情報や Kotoyose の状態の置き場所は読めない |
| npm | パッケージ名、任意でバージョンか dist-tag、任意でパッケージ内のフォルダー | バージョンを省くと `latest` |

marketplace のカタログが指せる plugin の取得元は、カタログ内の相対パス、GitHub (`github` と、github.com の `url` / `git-subdir`)、npm です。
それ以外の種類は一覧には出ますが、取り込めません。
カタログの `metadata.pluginRoot` があると、`/` を含まない相対パスの前に付きます。

## 2. フォルダーの中身の読み方

取り込むフォルダーは、次の順で構成を判定します。

1. `.claude-plugin/plugin.json` がある (または plugin として指定した): Claude Code の plugin。`plugin.json` の `skills` があればそのフォルダー、なければ `skills/` の直下の各フォルダーを skill にします。
2. ルートに `SKILL.md` がある: 単一の skill。
3. `skills/<name>/SKILL.md` か `<name>/SKILL.md` がある: skill の集まり。

skill の名前は `SKILL.md` の frontmatter の `name` です。slug として使えない値や省略のときは、フォルダー名 (ルートの skill は取り込み元の候補名) になります。
plugin の `commands/`、`agents/`、`hooks/`、`output-styles/`、`lspServers` は取り込みません (プレビューに出ます)。
plugin の MCP の定義は、確認用の下書きとして出ます。有効にするには人が確認します。

## 3. 手順

1. **プレビュー**: 取得して中身を見ます。何も書き込みません。取り込まれる skill、ファイル数、名前の競合を確かめます。
2. **選ぶ**: 取り込む skill を選びます。名前は変えられます。
3. **取り込み**: 選んだ skill が `skills` に登録されます。その後、使う alias か toolset の `skills` に名前を足します (配線は [wiring.md](wiring.md))。

名前の競合は次の 3 種類です。

| 競合 | 意味 |
| --- | --- |
| `invalid_name` | 名前が slug ではない |
| `exists` | 同じ名前の skill が既にある (別の取り込みではないもの) |
| `other_source` | 同じ名前を別の取り込み元が管理している |

競合は、改名してから取り込みます。

取り込んだ skill は管理型です。ファイルは Library に保存され、`skills.<name>` に `path` は付きません (`description` は取り込んだ値が入ります)。

## 4. 更新の確認と更新

Kotoyose は取り込んだ内容を自動では更新しません。

- **確認**: 取り込み元の詳細の `Check now` か、一覧の `Check all for updates` で、更新があるかを確かめます。主な結果は次のとおりです。
  - `up_to_date`: 取り込んだ版が最新です。
  - `available`: 新しい版があります。
  - `unpinned`: 取り込んだ版を固定していない宣言済みの取り込み元 (参照のない GitHub、版のない npm) で、最新のタグか版だけを返します。
  - `unknown`: 取得元の消失などで判定できません。理由が付きます。
- **更新**: 詳細の `Update…` から取り込み直します (実行ボタンは `Update`)。手元で編集した skill は、`keep` (手元を残す) か `overwrite` (上書き) を選べます。
- 追う対象は取り込み時に決まります。GitHub はブランチ・タグ・固定した SHA のいずれか、npm は dist-tag か固定版、Local は内容の同一性です。
- marketplace は、カタログが指す取得元が変わると `available` になります。

## 5. GitHub のトークンと回数の制限

- 公開リポジトリはトークンなしで読めます。
- 非公開のリポジトリは、Secrets に登録したトークンの名前を `Token secret` に指定します。値ではなく名前を書きます。
  存在しない名前は 422 で拒否されます。
- トークンなしで GitHub の API の回数制限に当たると、`rate limited by GitHub; add a token secret` で失敗します。
  リポジトリが見つからないときも、非公開の可能性があるとして同様にトークンを案内します。
- ネットワークで取得できる先は、GitHub (`api.github.com` と `codeload.github.com`) と npm のレジストリ (`registry.npmjs.org`) だけです。

## 6. 取り込み後の上限

取り込む skill は、[wiring.md](wiring.md) の上限と同じ基準で選別されます。
1 skill あたり 256 ファイル、階層 8、既定でファイル 1 つが 2 MiB です (`crates/kotoyose-sources/src/policy.rs` の `Limits`)。
階層が深すぎるファイルとファイル上限を超えるファイルは読み飛ばし、プレビューに出ます。1 skill が 256 ファイルを超えると取り込みは失敗します。
選んだフォルダー全体の保持量が `skill_bytes` (既定 16 MiB) を超えても失敗します。`settings.skill_limits` で変えた上限は、取り込みにも適用されます。
