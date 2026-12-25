<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/kotoyose-mark-dark.svg">
    <img alt="Kotoyose" src="assets/brand/kotoyose-mark-light.svg" width="96">
  </picture>
</p>

<h1 align="center">Kotoyose</h1>

<p align="center"><strong>いつもの AI CLI も、skill や MCP も、ひとつの Chat に。自分のマシンで動きます。</strong></p>

<p align="center">
  <a href="https://github.com/waigoma-labs/kotoyose/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/waigoma-labs/kotoyose?style=flat-square"></a>
  <a href="https://github.com/waigoma-labs/kotoyose/actions/workflows/public-ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/waigoma-labs/kotoyose/public-ci.yml?branch=main&style=flat-square&label=ci"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square"></a>
</p>

<p align="center">日本語 | <a href="README.en.md">English</a></p>

<p align="center">
  <img alt="ひとつの Chat が Linux と Windows の 3 つのモデルに仕事を任せ、スマートフォンに承認の依頼が出ている画面" src="docs/images/chat.webp" width="900">
</p>

Kotoyose は、公式の AI CLI (Claude Code、Codex、Grok Build、Antigravity、Cursor) と OpenAI 互換の接続先を、ひとつの Web チャットとひとつの API から使えるようにするセルフホストサーバーです。
ログインは各 CLI のものをそのまま使います。Kotoyose は、選んだマシンでその CLI を動かします。

## できること

- **どのモデルも、ひとつの Chat で。** モデル・フォルダ・マシン・承認の強さを会話ごとに選べます。ブラウザを閉じても作業は続きます。
- **skill・prompt・MCP の登録は 1 回だけ。** toolset に束ねて、どの CLI でも使えます。
- **エージェントが、別のエージェントに任せる。** 会話から別のモデルやマシンの会話を始め、終わると自動で続きに戻ります。
- **ほかのマシンでも動く。** Windows や Linux の PC を *Child* として足すと、mTLS 経由でそのマシンで実行できます。
- **スマートフォンから。** ホーム画面に置いて、通知を受け取り、承認に答えられます。
- **OpenAI 互換 API。** 既存のクライアントを `/v1/chat/completions` に向け、作った設定を名前で呼び出せます。
- **動かすのが簡単。** Web 画面を内蔵した Rust のバイナリです。Kotoyose 自体に Node や Python は要りません。

## クイックスタート

Linux x64 と、そこに入った AI CLI (Claude Code、Codex など) が 1 つ以上必要です。

```sh
curl -fsSL https://raw.githubusercontent.com/waigoma-labs/kotoyose/main/scripts/get.sh | bash
```

終わると、画面の URL、ユーザー名、パスワードが出ます。開くと案内が始まり、CLI のログイン、フォルダ、通知を順に選んで、最初の会話まで進めます。設定ファイルを書く必要はありません。

`sudo` は使わず、自分のホームの下だけに入れます。会話は SQLite のファイルに残ります。PostgreSQL を使いたいときは、あとから設定画面で切り替えられます。

Child の追加、Windows のデスクトップアプリ、手動での導入、ソースからのビルドは [利用ガイド](docs/usage-guide.md) にあります。

## 安全性

**`place: local` のエージェントは、Kotoyose を動かすユーザーと同じ権限でマシンに触れます。**
承認の設定はサンドボックスの代わりになりません。信頼できない入力やコードを扱うときは `place: isolated` (Linux、`bwrap` が必要) を使ってください。制限するのはファイルシステムで、ネットワークは共有のままです。

Host を外から開けるようにする前に [SECURITY.md](SECURITY.md) を読んでください。脆弱性の報告方法もそこにあります。

## 文書

[利用ガイド](docs/usage-guide.md) · [provider の追加](docs/adding-a-provider.md) · [ロードマップ](docs/ROADMAP.md) · [変更履歴](CHANGELOG.md)

## 参加する

不具合の報告と提案は、日本語でも英語でも歓迎です。
**Pull request には、先に `accepted` ラベルの付いた Issue が必要です。** 無いものは自動で閉じます。
AI を使うのは自由ですが、内容を自分で理解し、動かして確かめたものに限ります。[CONTRIBUTING.md](CONTRIBUTING.md) と [AI policy](AI_POLICY.md) を読んでください。

## ライセンス

[Apache-2.0](LICENSE)
