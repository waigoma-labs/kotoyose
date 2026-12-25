<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/kotoyose-mark-dark.svg">
    <img alt="Kotoyose" src="assets/brand/kotoyose-mark-light.svg" width="96">
  </picture>
</p>

<h1 align="center">Kotoyose</h1>

<p align="center"><strong>いつもの AI CLI も、skill や MCP も、ひとつの Web チャットに。自分のマシンで動きます。</strong></p>

<p align="center">
  <a href="https://github.com/waigoma-labs/kotoyose/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/waigoma-labs/kotoyose?style=flat-square"></a>
  <a href="https://github.com/waigoma-labs/kotoyose/actions/workflows/public-ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/waigoma-labs/kotoyose/public-ci.yml?branch=main&style=flat-square&label=ci"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square"></a>
</p>

<p align="center">日本語 | <a href="README.en.md">English</a></p>

<p align="center">
  <img alt="ひとつのチャットが Linux と Windows の 3 つのモデルに仕事を任せ、スマートフォンに承認の依頼が出ている画面" src="docs/images/chat.webp" width="900">
  <br>
  <sub>左: Linux と Windows の 3 つのモデルに並行して任せる。右: 終わると自動で再開し、スマートフォンで承認を待つ。</sub>
</p>

Kotoyose は、公式の AI CLI (Claude Code、Codex、Grok Build、Antigravity、Cursor) と OpenAI 互換の接続先を、ひとつの Web チャットと API にまとめるセルフホストサーバーです。
サブスクリプションも含めて、各 CLI のログインをそのまま使えます。端末を開いたままにする必要も、CLI ごとに skill や MCP を設定し直す必要もありません。

紹介動画 (1 分 27 秒):

https://github.com/user-attachments/assets/a4189e99-e0af-464f-827a-c97a5d1cea21

## できること

- **どのモデルも、ひとつのチャットで。** モデル・フォルダ・マシン・承認の強さを会話ごとに選べます。ブラウザを閉じても作業は続きます。
- **skill・prompt・MCP の登録は 1 回だけ。** ツールセットにまとめて、どの CLI でも使えます。
- **エージェントが、別のエージェントに任せる。** 別のモデルや別のマシンに作業を振り分け、終わると結果を受け取って自動で再開します。
- **ほかのマシンでも動く。** Windows や Linux の PC を子機 (Child) として足すと、その PC の CLI とフォルダを使えます。通信は mTLS で守ります。
- **スマートフォンから。** ホーム画面に置いて、通知を受け取り、承認に答えられます (Tailscale などで HTTPS の URL を用意します)。
- **OpenAI 互換 API。** 既存のクライアントを `/v1/chat/completions` に向け、モデルや道具を組み合わせた設定 (Alias) を `model` の名前で呼び出せます。
- **動かすのが簡単。** Web 画面を内蔵した Rust のバイナリです。Kotoyose 自体に Node や Python は要りません。

## クイックスタート

Linux x64 のマシンと、そこでログイン済みの AI CLI が 1 つ以上必要です。Windows の PC は、後から Child としてつなげます。

```sh
version=2.7.0
name="kotoyose-${version}-linux-x64.tar.gz"
url="https://github.com/waigoma-labs/kotoyose/releases/download/v${version}"
curl -fLO "$url/$name" -O "$url/$name.sha256"
sha256sum -c "$name.sha256" && tar -xzf "$name" && cd "kotoyose-${version}"

cat > config.yml <<'YAML'
version: 2
places:
  host: { on: host, roots: ["~"] }
YAML
bin/kotoyose-server
```

<http://localhost:8000/admin/ui> を開き、**Models › Providers** で接続を足してから、**Chat** を始めます。`roots` は、チャットで選べるフォルダの範囲です。

> [!IMPORTANT]
> これは試すための構成です。`DATABASE_URL` (PostgreSQL) を設定するまで会話はメモリにだけ残り、`KOTOYOSE_TOKEN` を設定するまでパスワードがありません。普段使いにする前や、ほかのマシンから開けるようにする前に、両方を環境変数で設定してください (`.env` は自動では読み込みません)。

systemd での常駐、Child の追加、Windows のデスクトップアプリ、ソースからのビルドは [利用ガイド](docs/usage-guide.md) にあります。

## 安全性

**エージェントは、既定では Kotoyose を動かすユーザーと同じ権限でマシンに触れます。**
承認の設定はサンドボックスの代わりになりません。信頼できない入力やコードを扱うときは隔離実行 (`isolated`。Linux だけ、`bwrap` が必要) を使ってください。ファイル・認証情報・プロセスを分けますが、ネットワークは共有のままです。

サーバー (Host) を外から開けるようにする前に [SECURITY.md](SECURITY.md) を読んでください。脆弱性の報告方法もそこにあります。

## 文書

[利用ガイド](docs/usage-guide.md) · [Provider の追加](docs/adding-a-provider.md) · [ロードマップ](docs/ROADMAP.md) · [変更履歴](CHANGELOG.md)

## 参加する

不具合の報告と提案は、日本語でも英語でも歓迎です。
不具合の修正・文書・小さな改善は、そのまま Pull request を出せます。新しい機能と大きな変更は、先に Issue で相談してください。
AI を使うのは自由ですが、内容を自分で理解し、動かして確かめたものに限ります。[CONTRIBUTING.md](CONTRIBUTING.md) と [AI policy](AI_POLICY.md) を読んでください。

## ライセンス

[Apache-2.0](LICENSE)
