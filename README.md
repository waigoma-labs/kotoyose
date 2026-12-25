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

Linux x64 と、そこに入った AI CLI が 1 つ以上必要です。

```sh
version=2.7.0
name="kotoyose-${version}-linux-x64.tar.gz"
url="https://github.com/waigoma-labs/kotoyose/releases/download/v${version}"
curl -fLO "$url/$name" -O "$url/$name.sha256"
sha256sum -c "$name.sha256" && tar -xzf "$name" && cd "kotoyose-${version}"

echo 'version: 2' > config.yml
bin/kotoyose-server
```

<http://localhost:8000/admin/ui> を開き、**Models › Providers** で接続を足してから、**Chat** を始めます。

> [!IMPORTANT]
> これは試すための構成です。`DATABASE_URL` (PostgreSQL) を設定するまで会話はメモリにだけ残り、`KOTOYOSE_TOKEN` を設定するまでパスワードがありません。普段使いにする前や、ほかのマシンから開けるようにする前に、両方を設定してください。

systemd での常駐、Child の追加、Windows のデスクトップアプリ、ソースからのビルドは [利用ガイド](docs/usage-guide.md) にあります。

## 安全性

**`place: local` のエージェントは、Kotoyose を動かすユーザーと同じ権限でマシンに触れます。**
承認の設定はサンドボックスの代わりになりません。信頼できない入力やコードを扱うときは `place: isolated` (Linux、`bwrap` が必要) を使ってください。制限するのはファイルシステムで、ネットワークは共有のままです。

Host を外から開けるようにする前に [SECURITY.md](SECURITY.md) を読んでください。脆弱性の報告方法もそこにあります。

## 文書

[利用ガイド](docs/usage-guide.md) · [provider の追加](docs/adding-a-provider.md) · [ロードマップ](docs/ROADMAP.md) · [変更履歴](CHANGELOG.md)

## 参加する

不具合の報告と提案は、日本語でも英語でも歓迎です。
不具合の修正・文書・小さな改善は、そのまま Pull request を出せます。新しい機能と大きな変更は、先に Issue で相談してください。
AI を使うのは自由ですが、内容を自分で理解し、動かして確かめたものに限ります。[CONTRIBUTING.md](CONTRIBUTING.md) と [AI policy](AI_POLICY.md) を読んでください。

## ライセンス

[Apache-2.0](LICENSE)
