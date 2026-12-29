# Kotoyose に参加する

日本語 | [English](CONTRIBUTING.en.md)

Kotoyose はごく少人数で保守しています。不具合の報告も、修正も、文書の改善も歓迎します。大きな変更だけ、書き始める前に相談してください。

## Issue

- **不具合**: フォームを使い、版、手順、実際の結果、期待した結果を書いてください。先に既存の Issue を検索してください。
- **提案**: 解決方法だけでなく、困っていることを書いてください。どの機能も保守し続ける必要があるので、良い案でも断ることがあります。
- **脆弱性**: 公開の Issue には書かず、[SECURITY.md](SECURITY.md) の方法で知らせてください。

こちらで試せる手順の無い Issue は、閉じることがあります。情報を足してもらえれば開き直します。

## Pull request

**そのまま出せるもの**: 不具合の修正、文書、誤字、小さな改善。Issue は要りません (目安は 10 ファイル・300 行まで)。

**先に相談するもの**: 新しい機能、画面や設定の大きな変更、目安を超える変更。

1. Issue で困っていることと案を書き、メンテナーが `accepted` ラベルを付けるまで待ちます。
2. 説明欄に `Fixes #123` を書いて Pull request を出します。

目安を超えていて `accepted` の Issue が無い Pull request は、自動で閉じます。中身は失われません。合意した後で説明欄を直せば、自動で開き直します。一度マージされた人の Pull request は、自動では閉じません。

何から始めるか迷ったら、[`good first issue`](https://github.com/waigoma-labs/kotoyose/labels/good%20first%20issue) と [`help wanted`](https://github.com/waigoma-labs/kotoyose/labels/help%20wanted) を見てください。許可を待たずに始められます。重ならないよう、取りかかるときに一言コメントしてください。

確認しきれる量に保つためのお願いです。

- 同時に開くのは 3 つまで。最初の 1 つを終えてから次へ進むのがいちばん早道です。
- 1 つの Pull request に変更は 1 つ。ついでの整理、書式の変更、依存の更新は含めない。
- 不具合の修正には、その変更が無いと失敗する試験を足す (難しければ、確かめ方を書く)。画面の変更には、前と後の画像を付ける。
- レビューへの返事が 14 日間無いものは、閉じることがあります。

作業のどこかで AI を使ったら、[AI policy](AI_POLICY.md) を読んでください。
提供された変更は [Apache-2.0](LICENSE) で公開します。

## 開発

[Cargo.toml](Cargo.toml) が求める版の Rust、C/C++ のツールチェーン、Node 22 (Console の試験だけに使います) が必要です。

```sh
cp config.example.yml config.yml   # 接続とフォルダを自分の環境に合わせる
./dev.sh                           # http://localhost:8000/admin/ui
```

| 場所 | 中身 |
| --- | --- |
| `crates/kotoyose-server` | HTTP API、管理機能、Child との接続 |
| `crates/kotoyose-runtime` | Claude・Codex・ACP・OpenAI 互換の driver、隔離 |
| `crates/kotoyose-storage` | PostgreSQL、会話の取り込み、secret、API key |
| `crates/kotoyose-protocol` | API・Host・Child が共有する型 |
| `crates/kotoyose-domain` | 設定、検証、権限のポリシー |
| `assets/console` | Web 画面。素の ES modules で、ビルドは不要 |
| `child-app`、`desktop-app`、`host-app` | Windows / Linux の Child、Windows のデスクトップアプリ、Windows の Host の見張り役 |

### 検査

次のすべてが通る必要があります (CI と同じです)。

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
RUST_TEST_THREADS=1 cargo test --workspace
node --test tests/*.mjs 'assets/console/js/**/*.test.mjs'
scripts/public-tree.sh /tmp/kotoyose-public && python3 scripts/check-public.py /tmp/kotoyose-public
```

clone ごとに 1 回 pre-push フックを入れると、push の前にも漏えいの検査が走ります。

```sh
git config core.hooksPath scripts/hooks
```

### 公開してはいけないもの

- 本物の設定、秘密の値、証明書、データベースを commit しない。`config.yml`、`.env`、`secrets.json` は除外済みです。commit するのは `*.example` だけです。
- 例・試験・文書では、文書用のアドレス (`192.0.2.x`) と中立なパス (`/srv/...`) を使う。private アドレスに見える必要がある試験の値は `release/public-fake-ips.txt` に書く。
- 秘密に見える試験の値は、分けた文字列から組み立てる (`concat!` や文字列の連結)。検査が本物と間違えないようにするためです。

### 非公開のメモ

メンテナーの設計メモと運用の資料は、別の非公開リポジトリにあり、作業ツリーの `internal/` に clone します。`/internal/` はこのリポジトリでは無視するので、誤って commit されることはありません。
