# Kotoyose 利用ガイド

## はじめて使う

Linux x64 の PC やサーバーに入れて、最初の会話を始めるまでの手順です。ここだけ読めば使い始められます。

**1. AI の CLI を用意する**

Claude Code、Codex、Grok、Cursor、Antigravity のうち、使うものを 1 つ以上入れておきます。Kotoyose は CLI を入れません。ログインは、あとで画面からもできます。

**2. Kotoyose を入れる**

```sh
curl -fsSL https://raw.githubusercontent.com/waigoma-labs/kotoyose/main/scripts/get.sh | bash
```

終わると、開く URL と、ユーザー名 `admin`、パスワードが出ます。**パスワードが出るのは 1 回だけです。** 忘れたときは `~/.config/kotoyose/env` の `KOTOYOSE_TOKEN` を見てください。

**3. 案内に沿って進める**

URL を開くと `Get started` の画面になります。

| 段 | すること |
| --- | --- |
| AI | 入っている CLI を選び、ログインします。CLI がすでにログイン済みなら、そのまま使えます。無いときは `Install` を押すと、提供元の公式インストーラーが Host のマシンで動きます (v2.8)。自分で入れるなら `Install command` を端末で動かし、`Check again` を押します |
| フォルダ | AI に読み書きを許すフォルダを選びます |
| 最初の会話 | `Start a chat` を押すと Chat が開きます |

次にする段が枠の色で目立ちます。その下の通知 (終わったときや承認を待っているときに、この端末へ知らせる) は任意で、あとでもできます。案内を飛ばしたときは、`#/start` を開くと戻れます。

**4. 話しかける**

はじめは頼み方の例が出ます。選ぶと入力欄に入り、送る前に直せます。入力欄の下でモデルを、上でフォルダを選びます。モデル名の近くには、その接続の利用枠の残りが出ます ([利用枠](#利用枠の表示-v272))。AI がファイルを変えたりコマンドを動かしたりする前にどこまで確認するかは、盾のアイコンで選びます ([承認](#承認プリセットとこのセッション中は許可))。

**次にすること**

Dashboard の `What's next` にも、次にできることが出ます (`Dismiss` で消せます)。

| やりたいこと | 読むところ |
| --- | --- |
| スマートフォンから使う | [ホーム画面に置く・通知を受け取る](#ホーム画面に置く通知を受け取る-v27) |
| ほかの PC でも動かす | [Windows / Linux Child](#windows--linux-child) |
| skill や MCP を足す | [Library](#library-promptskillmcp) |
| 新しい版にする | [Host を更新する](#host-を更新する) |
| データの場所を知る、バックアップする | [保存先](#保存先-sqlite-と-postgresql-v272) |

## 画面と設定の地図

画面は英語と日本語で使えます (v2.8)。最初はブラウザの言語に合わせ、`Settings › General` の `Language` (日本語の画面では「設定 › 全般」の「言語」) で、端末ごとに選べます。Providers、Skills、MCPs などの機能の名前と、Host が返すエラー、Child の画面は英語のままです。このガイドでは、画面の名前とボタンを英語の表示で書いています。

| やりたいこと | 場所 | 詳細 |
| --- | --- | --- |
| Chat の入力欄でフォルダ・場所・モデル・承認を選ぶ | Console の Chat、入力欄 | [入力欄](#入力欄-v22)、[承認プリセット](#承認プリセットとこのセッション中は許可) |
| モデル・toolset・place を設定で定義する | `config.yml` の `models` / `toolsets` / `places` / `pools` と alias の `compose` | [部品と compose](#部品-models--toolsets--places--pools-と-compose-v22) |
| モデルの一覧、上限に当たったときの控え (Combos) を整える | Console の Models › Providers / Models / Combos | [モデルと Combos](#モデルと-combos-v22) |
| 部品を画面で編集し、タグで整理する | Console の Models / Combos / Toolsets / Places | [部品のページとタグ](#部品のページ-models--combos--toolsets--places-とタグ) |
| Console のメニューの並び | サイドバー | [メニューの地図](#console-のメニューの地図-v24) |
| 会話をプロジェクトとタグで整理する | Chat のサイドバー | [プロジェクトとサイドバー](#プロジェクトとサイドバー) |
| 取り込み元から prompt・skill・MCP を同期する | Console の Library、Sources | [Sources](#sources-取り込み元) |
| 親のエージェントから子のエージェントへ仕事を任せる | toolset の `delegates` / `team`、`kotoyose` MCP | [委譲](#委譲-v22) |
| 実行中の turn に追加の指示を送る、送った文を後でまとめて送る | Chat の入力欄 | [途中指示 (steer)](#実行中の途中指示-steer-v26)、[キュー](#実行中の追加メッセージ-キュー-v26) |
| データの保存先を選ぶ、バックアップする | Settings › General の `Where your data is saved` | [保存先](#保存先-sqlite-と-postgresql-v272) |
| skill や plugin を取り込む前に AI に調べさせる | Settings › AI helpers の `Check imports for danger` | [取り込む前の検査](#取り込む前の検査-v272) |
| サブスクの 5 時間枠を、仕事の前に始めておく | Settings › AI helpers の `Start your 5-hour limit early` | [5 時間枠を先に始める](#5-時間枠を先に始める-v272) |
| 会話のタイトルを自動で付ける | Settings › AI helpers の `Name chats automatically` | [タイトルの自動生成](#会話のタイトルの自動生成-v26) |
| Child を入れたらすぐ使う、Host の MCP を Child で使う | Settings › General の `Set up new machines automatically`、Child の設定画面 | [接続の自動作成](#接続の自動作成)、[Host の MCP](#host-の-mcp-を-child-の-turn-で使う-child-アプリの更新が必要) |
| ブラウザを閉じても turn を続け、後から付け直す | Chat (自動) | [デタッチ実行と Stop](#デタッチ実行と-stop-の動作) |
| 互換 API (プロキシ・ゲートウェイ) に向ける | `connections` の `auth.base_url` | [互換 API に向ける](#互換-api-に向ける-base_url) |
| 2.1 へ戻す | | [ロールバック](#21-へ戻すとき-ロールバック) |


### Console のメニューの地図 (v2.4)

| グループ | ページ |
| --- | --- |
| (上) | Dashboard、Chat |
| Models | Providers (接続とログイン)、Models (モデルの一覧と上書き)、Combos (モデルの控え) |
| Agents | Aliases、Toolsets |
| Library | Prompts、Skills、MCPs、Sources |
| Machines | Children、Places |
| Monitor | Usage、Imports、Executions |
| 左下の Host 名メニュー | Settings、更新がある場合は `Update to v<版>`、サインイン中は Sign out |

Host 名メニューから Settings を開くと、次の 7 ページを選べます。左のメニューでは Basics、Access、System の 3 つに分かれています。スマートフォンでは、はじめにページの一覧が出ます。

| ページ | できること |
| --- | --- |
| General | 画面の言語、データの保存場所とバックアップ、再起動や利用制限の後に会話を続けるか、新しいマシンの準備 |
| AI helpers | AI に任せる小さな作業。開くと、何を送り、どれだけ使うかが出ます |
| Limits | 1 回の返信の時間、エージェントが自分で続ける回数、取り込める skill の大きさの上限 (v2.8) |
| Secrets | API キー、トークン、パスワード (暗号化して保存)。タグで種類を見分けられます |
| Connect other apps | ほかのアプリから Kotoyose のモデルを使う |
| Updates | 更新と再起動 |
| Advanced | データベースの切り替え、このマシンの情報、設定ファイルの再読み込み |

切り替えスイッチとモデルの選択は、変えるとすぐ保存されます。右端の `⌄` (または項目の名前) を押すと、設定がその場で開きます。`Save` のある欄は、押すと保存されます。名前の横の `ⓘ` を押すと、補足が出ます。v2.7.2 までの `#/settings/automation` などのリンクは、今のページを開きます。

Executions は委譲したターンと記録済みの親会話・親ターンを既定で表示し、Show delegated のチェックを外すと委譲行を非表示にできます。

古い `#/engines` は `#/models` に転送します。

## 導入と起動

### 1 行で入れる (v2.7.2)

```sh
curl -fsSL https://raw.githubusercontent.com/waigoma-labs/kotoyose/main/scripts/get.sh | bash
```

GitHub Releases の最新版を取得し、SHA-256 を確かめてから、今のユーザーのホームの下に入れます。`sudo` は使いません。`bash` の後ろに `-s -- --port 9000` (ポート) や `-s -- --version 2.7.3` (版) を足せます。

| 場所 | 中身 |
| --- | --- |
| `~/.local/lib/kotoyose/` | 実行ファイル |
| `~/.config/kotoyose/config.yml` | 設定。画面で変えたときに作られます |
| `~/.config/kotoyose/env` | ポートとパスワードなどの環境変数。変えたら再起動します |
| `~/.config/systemd/user/kotoyose.service` | 常駐の設定。変えるときは `systemctl --user edit kotoyose.service` |
| `~/.local/share/kotoyose/` | 会話の DB、鍵、受け取ったファイル |

- はじめは、このマシンのブラウザからだけ開けます。ほかの機械からも開くには、`env` の `HOST=0.0.0.0` の行頭の `#` を外して再起動します。インターネットへ直接は出さず、[SECURITY.md](../SECURITY.md) を先に読んでください。
- 状態は `systemctl --user status kotoyose`、ログは `journalctl --user -u kotoyose`、再起動は `systemctl --user restart kotoyose` です。
- もう一度実行すると、実行ファイルだけを新しい版に入れ替えます。設定とデータは残ります。動いている Host は止めないので、終わりに出る案内に沿って再起動してください。ふだんの更新は Settings › Updates からできます。
- systemd のユーザーセッションが無い環境 (コンテナなど) では、起動するコマンドだけを案内します。
- **外す**: `systemctl --user disable --now kotoyose` の後、`~/.local/lib/kotoyose` と `~/.config/systemd/user/kotoyose.service` を消します。設定とデータも要らなければ、`~/.config/kotoyose` と `~/.local/share/kotoyose` も消します。後の 2 つを消すと、会話は戻せません。

### 配布バイナリを手で入れる (Linux x64)

実行先に、利用する provider CLI を導入してください。
Linux の配布バイナリ (Host / Child) は musl で静的リンクしており、NSS モジュールによる mDNS の `.local` 名や LDAP / SSSD のユーザーを解決できません。Child の接続先や Local LLM の `base_url` には IP アドレスまたは DNS で解決できる名前を指定してください。
Linux で隔離実行 (`place: isolated`) を使う場合は `bwrap` が必要です。

公開リポジトリの GitHub Releases から `kotoyose-<版>-linux-x64.tar.gz` と対応する `.sha256` を同じディレクトリにダウンロードし、照合して展開します。
以下の `2.8.0` は、ダウンロードした版に置き換えてください。

```sh
version=2.8.0
archive="kotoyose-${version}-linux-x64.tar.gz"
sha256sum -c "${archive}.sha256" && tar -xzf "$archive" && cd "kotoyose-${version}"
bin/kotoyose-server
```

設定ファイルが無くても起動します。設定ファイルは、`KOTOYOSE_CONFIG` の指定、起動したフォルダの `config.yml`、`~/.config/kotoyose/config.yml` の順に探します。
手で書くときは、同梱の `config.example.yml` を `config.yml` に、`.env.example` を `.env` にコピーして始めます。
ほかのマシンや、同じマシンのほかの利用者から開ける環境では、起動前に `KOTOYOSE_TOKEN` (パスワード) を設定してください。未設定では認証がなく、Secrets も使えません。
Host は `.env` を自動で読み込まないため、端末から起動する場合は変数をエクスポートします。

```sh
set -a
. ./.env
set +a
bin/kotoyose-cli validate --config config.yml && bin/kotoyose-server
```

systemd で常駐させる場合は、同梱の `kotoyose.service.example` を使います。
`/opt/kotoyose` を実際の展開先に変更し、`__DEPLOY_USER__` を実行ユーザー名、`__DEPLOY_UID__` をその UID、`__SERVICE_PATH__` を provider CLI などを含む実行環境の PATH に置き換えてください。
unit は展開先の `.env` を `EnvironmentFile` として読み込みます。

### Windows に入れる (v2.8)

Windows 11 x64 では、[最新の Release](https://github.com/waigoma-labs/kotoyose/releases/latest) の `Kotoyose-Setup-<版>.exe` で入れます。管理者権限は使いません。署名が無いので、Windows の警告が出たときは「詳細情報」から進めます。

インストーラーは Host と Child で共通です。日本語の Windows では日本語、ほかでは英語で表示します。最初に、この PC の使い方を選びます。

| 選ぶもの | こんなとき |
| --- | --- |
| `この PC で Kotoyose を動かす (Host)` | 初めての PC、または 1 台だけで使う |
| `ほかのマシンの Kotoyose に、この PC をつなぐ (Child)` | ほかのマシンの Kotoyose から、この PC も使う |

1 台の PC に入れられるのは、どちらか 1 つです。もう一度インストーラーを開くと切り替えられます。前の設定と会話は残ります。

Host を入れると、タスクバーの右端に Kotoyose のアイコンが出ます。

- **メニュー**: `Open Kotoyose` (画面を開く)、`Start at sign-in` (サインインで自動起動。既定は on)、`Edit host.env` (設定)、`Open logs`、`Restart`、`Exit`。
- **点の色**: 緑は動作中、黄は起動か停止の途中、赤は止まっています。理由はアイコンに重ねると出ます。
- インストーラーで `デスクトップアプリ` にもチェックを入れると、ブラウザの代わりに専用の窓で開きます ([デスクトップアプリ](#デスクトップアプリ-windows-v26))。URL の入力は要りません。
- Host が落ちたら、自動で起動し直します。`Exit` で終わらせると、動いている会話とコマンドも止まります。

| 場所 | 中身 |
| --- | --- |
| `%LOCALAPPDATA%\Programs\Kotoyose` | 実行ファイル (場所はインストーラーで変えられます) |
| `%LOCALAPPDATA%\kotoyose\host.env` | ポート、パスワードなど |
| `%LOCALAPPDATA%\kotoyose\config.yml` | 設定。画面で変えたときに作られます |
| `%LOCALAPPDATA%\kotoyose\kotoyose.db`、`master.key` | 会話などのデータと、Secrets の鍵 |
| `%LOCALAPPDATA%\kotoyose\work` | フォルダを選ばない会話の作業フォルダ |
| `%LOCALAPPDATA%\kotoyose\logs` | 記録 (`host.log`、`setup.log`) |

- **ポート**: 初回は 8000 を使います。使用中なら、空いている番号を選んで `host.env` に書きます。
- **パスワード**: 最初は無く、開けるのはこの PC からだけです。Secrets (API キーの保存) を使うときと、ほかのマシンから開くときは、`Settings › General` の `Password` で決めます。保存すると、動いている会話が終わってから Host が再起動し、ログインを求めます (ユーザー名は `admin`)。同じ PC をほかの人も使うなら、最初に決めてください。忘れたときは、`host.env` の `KOTOYOSE_TOKEN` を書き換えて `Restart` を押します。
- **ほかのマシンから開く**: パスワードを決めてから、`host.env` を `HOST=0.0.0.0` にします。Child をつなぐときのポートは、Children の画面から有効にできます。`host.env` を変えたら、メニューの `Restart` を押します。
- Windows に sandbox はありません。[Windows の Host で動かす](#バックグラウンドのコマンド-v26) の違いを確認してください。
- **画面なしで入れる**: `Kotoyose-Setup-<版>.exe /S /ROLE=host`。`/ROLE` を付けないと、新しい PC では Child になります。
- **外す**: Windows の設定の「アプリ」から外します。会話とデータは残ります。一緒に消すときは、アンインストーラーで `Host の会話とすべてのデータ` を選びます。戻せません。

### Host を更新する

Console の Settings › Updates で、GitHub Releases の最新版を確認し、取得と sha256 の検証、入れ替えまでを行えます。
実行中の turn がある間は待機でき、中断して先へ進むこともできます。
対応するのは、Linux x64 の Host と、インストーラーで入れた Windows の Host です。

Windows では、新しい版を別のフォルダに入れてから、タスクバーのアプリが新しい版へ代わります。入れるのに失敗したときは、今の版のまま動き続けます。前の版のフォルダは、新しい版が 1 分ほど動いた後に消えます。以下は Linux の説明です。

自動で再起動するには、Host が見張り役の下で動いている必要があります。
systemd の `Restart=on-failure` (`kotoyose.service.example` の設定) があれば、差し替え後に Host が終了コード 75 で終了し、新しい版で起動し直します。
見張り役の有無は、環境変数 `INVOCATION_ID` (systemd が設定する) か `KOTOYOSE_SUPERVISED=1` で判定します。
見張り役がない場合は差し替えまでで止まり、手動での再起動を案内します。

実行ユーザーは、`kotoyose-server` を置いたディレクトリに書き込める必要があります。
そのディレクトリに、更新の作業用に `.kotoyose-update` フォルダーを作り、元の実行ファイルは `kotoyose-server.previous` として残します。
元に戻すには、`kotoyose-server.previous` を `kotoyose-server` へ戻して再起動します。

#### 2.6.3 以前から更新する

リポジトリを `waigoma-labs/kotoyose` へ移したため、2.6.3 以前の Host は画面からの取得に失敗します。一度だけ、次の手順で入れ替えてください。`/opt/kotoyose` は実際の展開先に置き換えます。

1. 動いている会話を終わらせます。
2. [GitHub Releases](https://github.com/waigoma-labs/kotoyose/releases) から新しい版をダウンロードし、上の手順で照合と展開までを行います (`config.yml` と `.env` は今のものを使うので、コピーしません)。
3. 展開したフォルダで、今の実行ファイルを控えてから入れ替えます。

   ```sh
   for name in kotoyose-server kotoyose-cli; do
     cp -p "/opt/kotoyose/bin/$name" "/opt/kotoyose/bin/$name.previous"
     install -m 755 "bin/$name" "/opt/kotoyose/bin/$name.new"
     mv -f "/opt/kotoyose/bin/$name.new" "/opt/kotoyose/bin/$name"
   done
   ```

4. Host を再起動します (systemd なら `sudo systemctl restart kotoyose`)。

### 画面から再起動する

Settings › Updates の `Restart without updating` で、版を入れ替えずに Host を起動し直せます。ディスク上の実行ファイルが使われるので、自分でビルドして置き換えた版への切り替えにも使えます。

- `Restart`: 何も動いていないときに出ます。すぐ再起動します。
- `Restart when chats finish`: 動いている turn とコマンドが終わるのを待ちます。`Cancel` で取り消せます。
- `Stop chats and restart now`: 待たずに、動いている turn とコマンドを止めて再起動します。止まったコマンドは再開しません。
- 動いている turn とコマンドがあるときは、その数がボタンの上に出ます。どの会話かは、Chat の左の一覧の動作中の印で分かります。
- 見張り役がない Host では、終了したまま戻らないのでボタンを押せません。

### 再起動で止まった会話の自動再開

再起動で止まった会話は、Host の起動後に、同じ CLI のセッションから自動で続きます。履歴には `Resumed after a Host restart` と出ます。Settings › General の `Continue chats after a restart` で切り替えます (既定は on)。

- 対象は、Chat で始めた会話の最後の turn です。委譲した子、サイドチャット、API キーでの利用は再開しません。子が止まったことは親の会話に伝わります。
- `Stop` で止めた turn は再開しません。
- 止まってから 1 時間以内で、続けて 2 回までです。それを超えると失敗のまま残ります。
- 途中だったコマンドや編集は切れているので、再開した agent に、状態を確かめてから続けるよう伝えます。答えていなかった承認と質問は、許可されなかったものとして扱います。
- 再開の前に自分でメッセージを送ると、そちらを優先し、自動の再開はやめます。
- 再起動で保留になった送信待ちは、再開した turn が正常に終わると流れます。
- 再開できないのは、CLI の出力が始まる前に止まった turn、OpenAI 互換の API で直接動く会話、会話を PostgreSQL に保存していない Host です。
- Child の会話では、最初の turn の再開に Child アプリの更新が必要です。

### 利用制限で止まった会話の自動再開

接続の利用制限で止まった会話は、制限が戻ると、同じ CLI のセッションから自動で続きます。履歴には `Resumed after a usage limit` と出ます。Settings › General の `Continue chats when a limit resets` で切り替えます (既定は on)。

- 待っている間は、入力欄の上に再開する時刻が出ます。`Resume now` ですぐ続け、`Cancel` で予定を消します。
- 戻るのが 3 時間より先のときは、勝手には待たず、待つかを聞きます。`Continue then` を押すと、その時刻に続きます。
- 戻る時刻が分からないときは、5 分、15 分、1 時間の間を空けて試します。それでも止まるなら、続けるかを聞きます。
- 同じ接続の会話は、1 つずつ続けます。
- 自分でメッセージを送るか `Stop` を押すと、予定は消えます。
- 自動で続けた回数は、連続の自動起床の上限 (Settings › Limits の `How often an agent can continue on its own`) に数えます。上限に達しているときや `0` のときは、続ける前に聞きます。
- 予定は Host の再起動をまたいで残ります。Host が止まっていて予定を 6 時間より過ぎたときは、続けるかを聞きます。
- 制限で保留になった送信待ちは、続けた turn が正常に終わると流れます。
- 委譲した子は自動では続けません。止まったことと戻る時刻を親の会話に伝え、非同期の子なら、戻ったときにもう一度知らせます。
- OpenAI 互換の API で直接動く会話、サイドチャット、API キーでの利用は対象外です。残高切れも、待っても戻らないので対象外です。

### Host を別のマシンへ移す

DB だけでは足りません。次の 4 つを、Host を止めた状態で移します。マシンごとの UUID などには結び付いていないので、同じユーザー名とパスに置くと、設定を直さずに済みます。

| 移すもの | 入っているもの | 無いとどうなるか |
| --- | --- | --- |
| PostgreSQL のデータベース (SQLite なら次の行に含まれます) | 会話、プロジェクト、メモ、API キー、暗号化した Secrets | 会話と設定が消えます |
| `~/.local/share/kotoyose/` | `child/` (Host の証明書と Child の登録簿)、`master.key` (Secrets の鍵)、`vapid.key` (通知の鍵)、`inbox/` (受け取ったファイル) など | Child をすべて登録し直し、Secrets を入れ直し、通知を入れ直すことになります |
| `config.yml` | 接続、alias、place | 作り直しになります |
| `.env` | DB の接続先、管理用の token など | 書き直しになります |

- **CLI のログインと会話の記録**: 接続の `config_dir` と `home` のフォルダにあります。`~/.local/share/kotoyose/` の外 (`~/.claude` など) を使っている接続は、そのフォルダも移します。移しても、CLI によってはログインし直しが要ることがあります。CLI の会話の記録が無いと、履歴は読めますが、CLI の会話の続きからは再開できません。
- **作業フォルダ**: 会話とプロジェクトはパスで覚えています。中身は別に移し、同じパスに置いてください。
- **Child**: `child/` を移し、Host の住所 (登録コードに入っていた名前か IP アドレスと、ポート) が変わらなければ、Child 側の作業は要りません。住所が変わるときは、各 Child を登録し直します。あとで移すつもりなら、登録のときに IP アドレスではなく、付け替えられる DNS 名を `KOTOYOSE_CHILD_ADDRESS` に設定しておくと楽です。
- `child/` と `master.key` は秘密です。人に見えない経路で写し、移した後に古い Host を起動しないでください (同じ証明書の Host が 2 つになります)。

SQLite を使い、1 行で入れた Host なら、`~/.local/share/kotoyose/` と `~/.config/kotoyose/` を止めた状態で写し、新しいマシンで同じ版を入れて起動します。次の手順は、PostgreSQL と `/opt/kotoyose` を使う場合です。

#### 手順

Linux の Host を、同じ版の Kotoyose を入れた新しいマシンへ移す例です。`/opt/kotoyose` (展開先)、`kotoyose` (サービス名と DB 名)、`dbuser`、`new-host` は自分の環境に読み替えてください。移す間、Kotoyose は止まります。

**1. 新しいマシンの用意**

PostgreSQL、provider の CLI、Kotoyose の配布版 (**古い Host と同じ版**) を入れます。Kotoyose はまだ起動しません。版を上げるのは、移し終えてからにします。空のデータベースを作っておきます。

```sh
createdb -h 127.0.0.1 -U dbuser kotoyose
```

**2. 古いマシンで止めて、書き出す**

`pg_dump` は、PostgreSQL のサーバーと同じか新しい版を使います。

```sh
sudo systemctl disable --now kotoyose

umask 077
mkdir -p ~/kotoyose-move && cd ~/kotoyose-move
pg_dump -h 127.0.0.1 -U dbuser --format=custom --no-owner --no-acl --schema=kotoyose --file=db.dump kotoyose
tar -C ~ -czf state.tar.gz .local/share/kotoyose
cp /opt/kotoyose/config.yml config.yml
cp /opt/kotoyose/.env host.env
sha256sum db.dump state.tar.gz config.yml host.env > SHA256SUMS
```

`config_dir` や `home` が `~/.local/share/kotoyose` の外を指す接続があれば、そのフォルダも同じように固めます。作業フォルダは、大きさに合わせて別に写します。

**3. 写して、新しいマシンで戻す**

```sh
# 古いマシンで
scp -rp ~/kotoyose-move new-host:

# 新しいマシンで
cd ~/kotoyose-move && sha256sum -c SHA256SUMS
pg_restore -h 127.0.0.1 -U dbuser --no-owner --no-acl --exit-on-error -d kotoyose db.dump
tar -C ~ -xpzf state.tar.gz
install -m 600 config.yml /opt/kotoyose/config.yml
install -m 600 host.env /opt/kotoyose/.env
```

`/opt/kotoyose/.env` の DB の接続先を、新しいデータベースに直します。ユーザー名やパスが変わったときは、`config.yml` の `cwd`・`roots`・`config_dir`・`home` も直します。プロジェクトと会話が覚えているフォルダは、画面で選び直します。

**4. 名前を付け替えて、起動する**

Child とブラウザが使っていた Host の名前 (DNS や Tailscale の機械名) か IP アドレスを、新しいマシンへ付け替えます。ファイアウォールは、Console のポートと Child のポート (8443) を開けます。

```sh
cd /opt/kotoyose && bin/kotoyose-cli validate --config config.yml
sudo systemctl enable --now kotoyose
```

**5. 確かめる**

- 会話の一覧に前の会話が出て、開いて続きを送れる。
- `Machines › Children` の各 Child が `online` になる。Child 側の操作は要りません。Child のログに `host certificate fingerprint mismatch` と出るときは、`child/` が移っていません。
- Settings › Secrets の値が読める。`master.key` が違うと、一覧には出ても使えません。
- Providers で各 CLI のログインを確かめる。切れていれば、ログインし直します。

問題があれば、新しい Host を止め、名前を戻して、古いマシンで `sudo systemctl enable --now kotoyose` とすれば元に戻ります (移した後の会話は、古い Host にはありません)。確かめ終えたら、両方のマシンの `~/kotoyose-move` を消します。鍵と DB の中身が入っています。

### 保存先 (SQLite と PostgreSQL, v2.7.2)

会話や設定の記録は、既定では SQLite のファイル `~/.local/share/kotoyose/kotoyose.db` に残ります。用意は要りません。`DATABASE_URL` (または `POSTGRES_*`) を設定していた Host は、これまでどおり PostgreSQL を使います。

Settings › Advanced の `Use a different database` で切り替えられます。

- 選んだ保存先は、次の起動から使います。`Copy the current data` を選ぶと、起動のときに今のデータを写します。写す先の PostgreSQL は空である必要があります。
- 元のデータは消しません。切り替えに失敗したときは元の保存先のまま起動し、理由を `Use a different database` に出します。
- SQLite のバックアップは、Settings › General の `Back up now` で取れます。`~/.local/share/kotoyose/backups/` に入ります。動いている間に DB のファイルを直接写さないでください。
- 同じ SQLite のファイルを、2 つの Host で同時には使えません。何人かで使うときや、すでに PostgreSQL を運用しているときは、PostgreSQL を選んでください。
- 別の場所に置くには `KOTOYOSE_SQLITE_PATH` を設定します。`KOTOYOSE_STORAGE=memory` にすると何も残しません (試験用)。

### ソースからビルドする

Host と Child は Pure Rust です。
単一 Cargo workspace の構成と必要な Rust toolchain は [README](../README.md) と [Cargo.toml](../Cargo.toml) を参照してください。
TLS は `rustls` を使い、Python ランタイムと OpenSSL は不要です。
provider CLI は実行先ごとに導入します。
リポジトリのルートで実行します。

```sh
cargo build --release -p kotoyose-server -p kotoyose-cli
target/release/kotoyose-server
```

設定ファイルの探し方と環境変数は、配布バイナリと同じです。
バイナリと `./dev.sh` は `.env` を自動で読み込まないため、必要な変数をプロセス環境へ設定します。
`./dev.sh` は Cargo 経由で起動します。
常駐運用では [systemd テンプレート](../infra/systemd/harness.service.in) を展開します。
この unit は `.env` を EnvironmentFile として読み、release バイナリを起動します。

設定検証は CLI の導入、認証、接続成功を保証しません。

## Config v2

[設定見本](../config.example.yml) のモデル名、接続、workspace root を利用環境に合わせて編集します。

| 項目 | 役割 |
| --- | --- |
| `connections` | driver、認証、provider、データ利用方針 |
| `aliases` | connection、model、place、surface、approval、prompt、skill、MCP、委譲先 |
| `models` | モデルの上書き (キーは `<provider>/<model>`) |
| `pools` | Combos。モデルの控えの並び |
| `clients` | 許可 alias、place、権限上限、workspace root、scope |
| `mcps` / `prompts` / `skills` | alias が参照する共有部品 |

配置は `local`、`isolated`、`child:<slug>` です。
権限は `read`、`write`、`full` の順に広がります。
`approval` は `auto` または `client` です。
cwd の上書きには `allow_cwd_override` と `cwd_allowed_roots` の両方が必要で、client の許可範囲も適用されます。
client の `workspace_roots` が制限するのは、リクエストで指定された `cwd` だけです。
alias に設定した `cwd` は管理者の決定として扱い、`workspace_roots` では制限しません。
`full` には client の `allow_full: true` と対応する権限上限が必要です。
`data_policy` は契約に合わせて `no_training`、`trains`、`unknown` を設定します。
Host (`local` / `isolated`) の実行で `no_training` 以外の接続には、workspace、MCP、skill、個別承認を付けず、権限を `read` に固定します。
この接続へのリクエストで `cwd` を指定すると拒否します。
`claude` / `codex` / `acp` driver は隔離実行になるため、Linux の `bwrap` が必要です。認証の保存先は `config_dir` または `home` で指定します。
隔離実行の CLI には、利用者の普段のホーム (例: `~/.codex`) を公開しません。
子機の実行にはこの制限を適用しません。
Host の実行では、`cwd`、各 root、認証の `config_dir` / `home` の単独の `~` と先頭の `~/` をサーバーの `HOME` に展開します。
API key の値は YAML に直接書かず、`auth.secret` の secret 名または `auth.env` の環境変数名を使います。API の宛先を変える `base_url` は「互換 API に向ける (`base_url`)」を参照してください。

### 部品 (`models` / `toolsets` / `places` / `pools`) と `compose` (v2.2)

alias の中身を、モデル・toolset・place に分けて書けます。従来の平たい alias は、そのまま使えます。
モデルは名前を付けて定義せず、`<provider>/<model>` (例: `claude/claude-sonnet-5-5`、`openrouter/openai/gpt-x`) で指します。最初の `/` が provider と model の境目で、model 側に `/` があっても構いません。
2.2 で `engines` は廃止し、`models` (上書き) に置き換わりました。`engines:` を書くと、`models:` への置き換えを案内するエラーで拒否します。

| セクション | 主なキー |
| --- | --- |
| `models` | キーは `<provider>/<model>`。上書きしたい項目だけを書く: `label`、`description`、`effort` (既定の推論 effort)、`efforts` (選べる段階を絞る)、`context_window`、`cost` (1〜5。委譲先を選ぶ相対的な目安。旧表記の `low` / `medium` / `high` は 1 / 3 / 5 として読み、保存時は数値にします)、`price` (`{input, output}`。USD / 100 万 token)、`connections` (候補の接続名を優先順に)、`strengths` (得意分野の評点。後述)。書かなくてもモデルは使えます |
| `pools` (Combos) | `candidates` (`{model, effort?}` の並び)、`cooldown_seconds` (既定 30)、`description`。後述 |
| `toolsets` | `prompts`、`mcps`、`skills`、`skills_mode` (`index` / `inline`)、`delegates`、`team` (組み立てて委譲できる範囲。後述)、`approval` (既定の承認プリセット)、`description` |
| `places` | `on` (`host` または `child:<name>`、必須)、`isolation` (`local` / `isolated`。`isolated` は `host` だけ)、`cwd`、`roots`、`description` |

agent (ACP) のモデルでは、`efforts` を固定の段階一覧と照合しません。実行時に指定した段階を agent が報告していなければ、その指定を無視して agent の現在の段階で実行します。

```yaml
models:
  claude/claude-sonnet-5-5:
    effort: medium
    cost: 3
    strengths: {scores: {implementation: 4, review: 4}, measured_by: manual}
  openrouter/openai/gpt-x: {label: GPT X (OpenRouter), connections: [openrouter-api]}
toolsets:
  coding: {prompts: [example-prompt], approval: edit-auto-ask}
places:
  host: {on: host, cwd: /srv/workspaces/example, roots: [/srv/workspaces]}
pools:
  assist:
    cooldown_seconds: 60
    candidates:
      - {model: claude/claude-sonnet-5-5}
      - {model: codex/gpt-6.2-sol, effort: high}
aliases:
  coding-sonnet:
    compose: {model: claude/claude-sonnet-5-5, effort: medium, toolset: coding, place: host}
    description: 実装用
  coding-assist:
    compose: {model: assist, toolset: coding, place: host}
    description: 上限に当たったら次のモデルへ
```

- `compose` の alias は `compose: {model, effort?, toolset?, place, approval?}` と、`description`、`timeout_seconds`、`fixed_conversation_key` だけを持てます。`timeout_seconds` を省略したときの実行時間の上限は `settings.turn_timeout_seconds` (未指定は 3600 秒。2.5.5 までは 300 秒) です。平たい項目 (`connection` など) とは同居できません。
- `model` には、`<provider>/<model>` か、combo の名前 (`/` を含まない名前) を書きます。combo を指すときは `effort` を書けません (候補ごとに持ちます)。
- 接続は、`models.<参照>.connections` があればその順で place の機械に合う最初のものを使います。省略時は `connection.provider` (なければ driver 名。`anthropic` → `claude` のような別名は正規名に寄せます) がモデル参照の provider と等しく、place の機械に合う接続のうち、subscription → api_key → その他、同じ種類は名前順で最初のものを選びます。同じ機械に claude の接続が複数あってもエラーにはなりません。Console の直接のモデル選択では、`selection.connection` で接続を指定できます (そのモデルを受け付け、選んだ place で動く接続に限り、違えば `422`)。接続を変えると別の会話として始まります。0 件のときだけ `no connection` のエラーです。
- `host` の place は `on: local` / `isolated` の接続、`child:<name>` の place は `on: child:<name>` の接続に対応します。
- alias には `approval_preset` (`read-only`、`edit-auto`、`edit-auto-ask`、`ask-all`、`full`) も直接書けます。書くと `surface` と `approval` より優先します。
- `adhoc:` と `adhoc.` で始まる alias 名・pool 名は予約済みで、使えません。
- 既存の設定から部品の案を作るには、`kotoyose-cli suggest-components config.yml` を使います。モデル・place・toolset と alias ごとの `compose` の案を YAML で出力するだけで、ファイルは書き換えません。

### モデルと Combos (v2.2)

**モデルの一覧**

Chat と Models ページに出るモデルは、次の和集合です。接続のある provider のものだけを出します。

- 同梱カタログ: claude、codex、antigravity、cursor、grok の代表的なモデル。
- API の一覧: `auth.kind: api_key` の接続 (Anthropic、OpenAI 互換) が返すモデル。接続ごとに 10 分キャッシュします。取得に失敗しても (401、遅い、HTTPS でない非ループバックの宛先)、カタログと上書きだけで動き、鍵は応答にもログにも出ません。Models ページの `Refresh list` で取り直せます。
- agent の報告: `driver: acp` の Host 接続 (antigravity、cursor、grok の CLI) は、CLI を起動して `session/new` までだけ進め、agent が報告するモデルと thought level を読みます (prompt は送りません)。一覧には `sources: ["agent"]` で出て、報告された thought level がそのモデルの effort の選択肢になります。antigravity の `gemini-4-hydrogen-low` のような `<モデル>-<段階>` は、モデル `gemini-4-hydrogen` と effort `low` に畳みます。畳まれた同梱の項目は一覧から隠れますが、実行には使えます。畳まれない同梱の項目は、agent が報告しなくても残ります。再取得に失敗しても、前に取れた一覧は残します。設定の検証 (combo の effort など) は取得の有無に依存せず、ACP のモデルには静的な段階が無ければ effort を受け付けます。選択と実行の時点では、報告された値だけを受け付けます。起動は重いので、成功は 1 時間、失敗は 5 分だけ覚えます。Chat や Models ページを開いて足りなければ裏で取りに行き (待たせません)、`Refresh list` は取り直しを待ちます。この agent の報告は Host 上の接続だけが対象で、`on: child:<名前>` の接続は次の subscription CLI の一覧で取ります。起動に失敗しても、一覧は同梱カタログと上書きだけで開きます。
- subscription CLI の一覧: Host 上の subscription 接続 (codex、claude、cursor、antigravity。grok は未検証) は、CLI に選べるモデルを尋ねます。codex は `codex app-server` の `model/list`、claude は stream-json の `initialize` 応答の `models`、cursor は `--list-models`、antigravity は `models` です。接続の `config_dir` / `home` や隔離は、その接続の turn と同じ組み立てで渡し、prompt は送りません。起動時、`Refresh list`、Providers の Check now / Check all で裏で取り直し (成功は 1 時間、失敗は 5 分だけ覚え、20 秒で打ち切り)、一覧の表示は取得済みの結果だけを使って待たせません。`on: child:<名前>` の subscription 接続 (claude、codex、一覧を出せる ACP provider) は、接続中で `model-list/1` に対応した Child (v2.6 以降の Child アプリ) に同じ内容を尋ね (25 秒で打ち切り)、同じ provider の一覧に合流します。Child が接続し直すたびに、その Child の分を裏で取り直します。Child が切れていても取得済みの一覧は残ります。未接続・未対応の Child には尋ねず、Models ページの provider ごとの行と Providers の接続の `Model list` に「取得していない」理由を出します。
  - 同梱カタログにない ID は、`sources: ["cli"]` で加わります。同梱の項目は、CLI の一覧に同じ ID があるか、その ID に `-low` / `-medium` / `-high` / `-xhigh` (続けて `-fast` も可) を付けた ID があれば「提供されている」とみなし、接尾辞付きの ID は別のモデルとして並べません (cursor の `grok-4.7` に対する `grok-4.7-low` など)。一覧に出ない固定の指定 (cursor の `auto`) は常に提供されているとみなします。
  - 直近の取得が成功した provider で、同梱カタログや `models:` に載っていても CLI が出さないモデルは **Not supported** と表示し、選択肢 (alias・combo・Chat のモデル選択) から外して Models ページにだけ残します。前に CLI が出していたモデルが消えたときも同じで、最後に見えた時刻を添えます (メモリ上だけで、再起動で消えます)。それを指す alias や combo は読み込めたままで、一覧に警告を出します。取得に失敗した間・まだ取っていない間は不明として、何も未対応にしません。API や agent が報告したモデルは未対応にしません。
  - Models ページの上に、provider ごとの出どころ (CLI / 同梱)、最終取得時刻、失敗の理由を出します。失敗の理由はコマンドラインや環境の値を含みません。
- `models:` に書いたキー。カタログにも API にもないモデルは、ここに書くか、Models の `Add model` で足します。

**並びと価格 (v2.2)**

- 一覧は provider 順に、各系列 (`claude-opus`、`gpt-sol` のように model ID から数字だけのトークンを除いたもの) の最新版を先に、出力価格の高い順で並べます。それ以前の版は最新版の後に、同じく価格の高い順です。価格が分からないモデルは各群の末尾に置きます。
- 価格は同梱の `assets/model-prices.json` (USD / 100 万 token、標準・短い context) から引き、`models.<参照>.price` で上書きできます。価格表にあるだけではモデルは一覧に出ません。`cost` は出力価格から 5 段階 (≤1 → 1、≤5 → 2、≤15 → 3、≤30 → 4、それ以上 → 5) に決め、`models.<参照>.cost` があればそちらを使います。価格も `cost` も無いモデルは `cost` が null です。
- `GET /admin/components/catalog` の各モデルは、`cost` (数値、または null)、`price`、`family`、`latest_in_family`、`released` (確かな場合だけ。現状は null)、`connections` (`{name, auth: subscription | api_key | other, places}` を既定の優先順に) を持ちます。

表示名は、`models:` の `label`、同梱カタログの `label`、model ID から作る名前の順です (`claude-haiku-5-5` → `Haiku 5.5`、`gpt-6.2-sol` → `GPT-6.2 Sol`)。作れない ID はそのまま出します。

**Combos (`pools`)**

Combo は、モデルを優先順に並べた控えです。

```yaml
pools:
  assist:
    cooldown_seconds: 60        # 省略時は 30
    candidates:
      - {model: claude/claude-sonnet-5-5}
      - {model: codex/gpt-6.2-sol, effort: high}
```

- 先頭から試し、使用上限 (`rate_limited`) に当たったら次の候補へ進みます。cooldown が過ぎると先頭へ戻ります。選んだ place で動かせない候補 (その機械に接続がない、など) は飛ばします。
- cooldown は `接続|モデル参照` ごとに、combo をまたいで共有します。ある combo で上限に当たったモデルは、別の combo でも飛ばします。状態は Combos ページの cooldown の表で見えます。
- 全候補が cooldown 中、または場所で動かせないときは、待たずに 503 (`no available combo members`) で止まります。管理者の画面には理由が出ます。
- 候補は `{model, effort?}` です。入れ子 (combo を候補にする) はできません。
- Combo は、`compose` の `model` に名前を書いた alias か、Chat のモデル一覧の `Combos` から選んで使います。`/v1/chat/completions` の `model` に combo 名を直接書いても呼べず、`/v1/models` にも出ません。client の `aliases` に combo 名は書けません (alias 経由で許可してください)。
- 管理者のターンでは、実行先が決まった時点で、どのモデルで答えているかをターンの足元に出します (`combo名 → モデル`)。これは `run_target` イベントで、再読込しても残ります。

### 隔離実行のサブスク認証

Console の Providers で隔離実行の接続に Kotoyose 専用の `config_dir` を設定します。
新規接続で `home` が空なら、`~/.local/share/kotoyose/auth/<name>` が初期値になります。
隔離接続のログインは Host の端末で公式 CLI を使って行います。
以下では `my-connection` を接続名に置き換え、利用する CLI のコマンドを 1 つ実行してください。

```sh
dir="$HOME/.local/share/kotoyose/auth/my-connection"
mkdir -p "$dir"

CLAUDE_CONFIG_DIR="$dir" claude auth login
CODEX_HOME="$dir" codex login

# ACP の CLI。Kotoyose は隔離実行で次の環境変数をそろえて渡すので、ログイン時も同じにする。
acp_env=(HOME="$dir" XDG_CONFIG_HOME="$dir/.config" XDG_DATA_HOME="$dir/.local/share" GROK_HOME="$dir" CURSOR_CONFIG_DIR="$dir")
env "${acp_env[@]}" agent login                         # Cursor
env "${acp_env[@]}" grok login --device-auth            # Grok Build
env "${acp_env[@]}" agy -p /usage --output-format json  # Antigravity (表示されるコードを貼り付けてログイン)
```

### 互換 API に向ける (`base_url`)

claude / codex driver の CLI を、公式 API の代わりに互換のプロキシやゲートウェイへ向けられます。
connection の認証を `kind: api_key` にして `base_url` を書きます。
値は Host (Child の接続では Child) が CLI の環境変数として渡します。

| driver | `base_url` の渡し先 | 鍵の渡し先 |
| --- | --- | --- |
| `claude` | `ANTHROPIC_BASE_URL` | `ANTHROPIC_AUTH_TOKEN` (`base_url` なしのときは `ANTHROPIC_API_KEY`) |
| `codex` | `OPENAI_BASE_URL` | `OPENAI_API_KEY` |

```yaml
version: 2
connections:
  claude-proxy:
    driver: claude
    auth:
      kind: api_key
      env: PROXY_API_KEY               # 鍵そのものではなく環境変数名 (secret の名前でもよい)
      base_url: https://llm-proxy.example.com/anthropic
    on: isolated
    provider: claude
    data_policy: unknown               # 学習利用が不明な API の既定どおり
  codex-proxy:
    driver: codex
    auth:
      kind: api_key
      env: PROXY_API_KEY
      base_url: https://llm-proxy.example.com/v1
    on: isolated
    provider: codex
    data_policy: unknown
```

- 対応するのは `claude` と `codex` driver の `kind: api_key` だけです。`kind: subscription` には `base_url` がありません。`kind: local_llm` は `openai` driver 専用で、claude / codex では認証に失敗します。
- 認証のタグは `kind` です (`type` ではありません)。`type` と書くと検証が失敗します。
- 鍵は `auth.secret` (secret store の名前) か `auth.env` (環境変数名) から取ります。どちらからも取れないとターンは認証失敗になります。`env` は、その接続を実行するプロセス (Host、または Child) の環境変数を読みます。
- 隔離実行 (`on: isolated`) でも、CLI の環境は最小限の OS 変数に絞られたうえで、上の変数だけが追加されて `bwrap` の中へ引き継がれます。bwrap はネットワークを共有するので、`base_url` に到達できる必要があります。
- `openai` driver の `kind: api_key` も `base_url` を受け付けます (省略時は `https://api.openai.com/v1`)。これは CLI ではなく Host が HTTP で直接呼びます。ACP 系の driver (`acp`) は `base_url` を使いません。
- Host (`local` / `isolated`) の実行では、`data_policy` が `no_training` 以外の接続には workspace・MCP・skill・個別承認が付かず、権限が `read` に固定されます (「Config v2」)。プロキシ先の契約に合わせて設定してください。
- `data_policy: training_allowed` の接続に作業フォルダを渡すには、Chat で会話ごとに同意します。workspace を使う driver (`claude` / `codex` / `acp`) の **API キーの接続** (`auth.kind: api_key`) と **bridge の接続** (`auth.kind: bridge`) を Host で動かすとき、入力欄の上に張り出す帯に `share a folder with this model` のチェックが出ます (aria-label は `Allow this folder for a model that may train on your data`、既定はオフ)。オフの間は cwd を送らず、フォルダのチップは `No folder` のまま押せなくなります (ツールチップに理由。選んでいたフォルダは覚えていて、オンにすると戻ります。実行先が Child のときは従来どおり選べ、そのとき Host の選択肢は無効です)。`data_policy: unknown` の接続と購読の接続は同意を出さず、フォルダのチップは `This model never gets a folder` で押せないままです。オンにすると、フォルダを選んだ会話の各ターンが `selection.allow_training_workspace: true` と cwd を送ります (フォルダがなければ `Choose a folder to share with this model.` と出して送らず、サーバーは cwd のない同意を 422 で断ります。alias や place の既定のフォルダには落としません)。共有するのは**ファイルの読み取りと編集だけ**で、alias の承認が `full` でも上限は `write`、コマンドの実行とその他の道具は個別承認でも許可しません (隔離実行は購読の認証ディレクトリを束ね、ネットワークも共有するため)。Claude Code には Bash 自体を出さないので、モデルは Write / Edit でファイルを作ります。フォルダの検査 (`cwd_allowed_roots` と client の `workspace_roots`) は従来どおり効きます。Kotoyose が足す MCP・skill、委譲 (`ask_agent`)、引き継ぎのファイルは同意があっても付きませんが、共有したフォルダの中のプロジェクトのファイル (`.mcp.json`、`.claude/`、`CLAUDE.md` など) は CLI から見えます。同意は毎リクエストで明示するもので、サーバーは保存せず、`/v1` の client と委譲 (`ask_agent`) の turn は送れません。`no_training` の接続と Child では不要です。`data_policy: unknown` の接続は、同意があっても従来どおりです。購読 (`subscription`) の接続は、隔離実行が認証ディレクトリを書込可能で束ねるため同意を受け付けず (サーバーは 422)、Chat も同意を出さずに `Folder not shared…` と表示します。API キーの接続は認証ディレクトリを束ねません。ただし、モデルが共有フォルダに書いたファイルには、後で別のツールが実行する設定 (`.claude/settings.json` の hooks、`.mcp.json`、`.git/hooks`、ビルドスクリプトなど) が含まれうるため、そのフォルダで別のエージェントやツールを動かす前に変更を確認してください。
- 学習されうる接続へ会話を引き継ぐ (モデルを切り替えて fork する) ときの扱いです。元の会話のターンが、渡す先と同じ `provider` の、`data_policy` が `no_training` でない接続 (bridge の接続を含む。例: NVIDIA の API 接続の会話を、NVIDIA を変換先にした bridge の接続へ) で動いていたなら、そのターンは自動で渡せます。どの接続で動いたか記録のないターン (古い記録・取り込みなど) は、従来どおり origin が `public` / `personal` のときだけ渡せます。combo は動かせる全候補が条件を満たす必要があります。それ以外で断られたとき、入力欄の上の帯 (fork の通知は会話の上のバナーのまま) に `this conversation` のチェック (aria-label は `Send this conversation to a model that may train on your data`) が出ます (既定はオフ)。オンにするとその 1 回の preview と引き継ぎだけ許可し (`selection.allow_training_handoff: true`)、送信後と実行先の変更で外れます。要求のフラグ自体は保存しません。承諾が要った引き継ぎの記録だけが、承諾した渡す先の接続の一覧を持ち、その会話の以降のターンで再承諾が要らないようにします (その接続だけ、その会話だけ)。使ったターンの metadata に `training_handoff_consent` を残します。`/v1` の client と委譲は送れません。フォルダの同意とは別で、`no_training` の渡す先の扱いは変わりません。
- `openai` driver (API キー・ローカル LLM) は作業フォルダを使いません。Chat は cwd を送らず `This model does not use folders.` と表示します。cwd を送ると、`data_policy` が `no_training` 以外の接続では `403` (cwd なしで送るよう案内) になります。
- `kind: bridge` は `claude` driver 専用です。Claude Code を、`openai` driver の接続 (`auth` が `api_key` または `local_llm`) の先で動かします。Host の `/v1/bridge/anthropic` が Anthropic Messages と OpenAI Chat Completions を変換し、変換先の接続のキーで呼ぶので、外部の中継は要りません。道具は Claude Code が実行します。Child の接続 (`on: child:*`) には使えません。`provider` と `data_policy` は変換先に従い、`tools` を省略すると `Read, Edit, Write, Bash, Glob, Grep` だけを渡します (`tools: []` で Claude Code の既定)。
- bridge の変換先が `data_policy: training_allowed` または `unknown` のとき、Claude Code は隔離実行になります。会話ごとのフォルダの同意 (上の項目。bridge の接続も対象) がなければファイルには触れません。`/v1` の client と委譲の turn は同意を送れません。同意があっても読み取りと編集だけで、Bash は使えません。`unknown` は同意できません。
- 認証ディレクトリを持たない隔離実行の Claude Code (bridge など) は、会話ごとの置き場 `~/.local/share/kotoyose/bridge-sessions/<会話>/<owner>/` に transcript だけを残して、次のターンで `--resume` します。sandbox へ公開するのはその `projects/` だけで (書込可能)、設定は毎回空の tmpfs から始まるため、モデルが書いた `settings.json` や hook は次のターンに残りません。fork / 巻き戻しでは、分岐元として記録された会話のセッションだけを複製します。会話を削除すると置き場も消えます。保存済みセッションが無い会話 (この仕組みより前のものなど) は、再開に失敗した同じターンで再開なしにやり直し、ターンの metadata に `session_restarted: true` が付きます (それまでの文脈は引き継がれません)。
- 隔離実行でも、公式のネイティブインストーラーの Claude Code (`~/.local/share/claude/versions`) は読み取り専用で使えます。npm でのインストールも従来どおり使えます。
- 変換口 (`/v1/bridge/anthropic`) は Host と同じマシンからの呼び出し (ループバックか Host の待ち受けアドレス) だけを受け付け、ターンごとのトークン (`kyb_`) で守られます。守りの水準は `/v1/mcp` と同じです。

```yaml
connections:
  nv:
    driver: openai
    auth: { kind: api_key, secret: nvidia-key, base_url: https://integrate.api.nvidia.com/v1 }
  nv-claude:
    driver: claude
    auth: { kind: bridge, connection: nv, tools: [Read, Edit, Bash] }   # tools は省略可
```

- `base_url` の URL 形式は `validate` では検査しません (`local_llm` の空文字だけ拒否します)。設定ファイルの構文と参照の確認には使えますが、疎通は確かめられないため、反映後に Chat から短い turn を流して確認してください。

```sh
kotoyose-cli validate --config config.yml
```

### API キーの接続 (プリセット・複数キー・残量)

**プリセット**

Console の Providers › New connection › Preset で選ぶと、driver、provider 名、`base_url`、推奨の Secret 名 (claude driver なら `env` も) がフォームに入ります。保存されるのは普通の接続の設定で、プリセットの id は残りません。入った値は保存前に編集できます。一覧は `GET /admin/providers/presets` で取れます。

| driver | preset id |
| --- | --- |
| `openai` | `openrouter`、`groq`、`gemini`、`cerebras`、`deepseek`、`nvidia`、`sakura` |
| `claude` (Anthropic 互換) | `deepseek-anthropic`、`zai-anthropic`、`kimi-anthropic`、`minimax-anthropic`、`openrouter-anthropic` |

- `gemini` の上限はプロジェクト単位です。同じプロジェクトのキーを並べても上限は増えません。
- `nvidia` は規約上、研究・開発・テスト用途のみです。本番には使わないでください。
- `sakura` の無償プランは chat が月 3,000 回までで、超えると 429 になります。モデル一覧の API がないので、モデル名は手で入れます (接続の確認でも一覧は取りません)。
- モデル名の初期値は作成時点の公式ページの値です。古くなるので、公式ページで最新のモデル名を確認してください。

**複数のキー (`auth.keys`)**

1 つの接続に複数の鍵を持たせるには、`secret` / `env` の代わりに `keys` を書きます。両方は書けず、`keys: []` と名前の重複も検証で失敗します。

```yaml
connections:
  openrouter:
    driver: openai
    provider: openrouter
    auth:
      kind: api_key
      base_url: https://openrouter.ai/api/v1
      keys:
        - {name: main, secret: openrouter-main}
        - {name: ci, env: OPENROUTER_CI_KEY}
```

- 各キーは `name` と、`secret` か `env` のどちらか 1 つを持ちます。`name` は接続の中で一意で、Secret 名と同じ形式です。`/`、`\`、`..`、`#`、`|` は使えません。
- 上から順に使います。429 (使用上限) は、そのキーをそのモデルについてだけ休ませて次のキーでやり直します。402 や残高切れ (`credits_exhausted`) は、そのキー全体を 1 時間 (`Retry-After` があればその秒数) 休ませます。
- 401 / 403 は次のキーへ進まず、そのキーを `rejected` と記録します (設定ミスを隠さないため)。そのキーで成功するか、Providers の再確認が通ると消えます。
- 値が取れないキー (Secret や環境変数が空) は飛ばします。全部のキーが休み中なら、combo の候補なら飛ばし、alias なら今までと同じ失敗を返します。
- キーを切り替えても会話は分かれません (会話の再開の鍵は接続名で決まります)。1 本の接続は今までどおり動きます。

**接続の `env` (claude driver)**

Anthropic 互換のエンドポイントでは、Claude Code の裏の処理 (要約、サブエージェント) が `claude-haiku-*` などの既定のモデル名を呼びます。接続に `env` を書くと、それらのモデルを各社の名前へ割り当てられます。`driver: claude` で `auth.kind: api_key` のときだけ使えます。

- 書けるのは許可リストのキーだけです (`ANTHROPIC_MODEL`、`ANTHROPIC_DEFAULT_OPUS_MODEL` / `_SONNET_MODEL` / `_HAIKU_MODEL` / `_FABLE_MODEL`、`ANTHROPIC_SMALL_FAST_MODEL`、`CLAUDE_CODE_SUBAGENT_MODEL`、`API_TIMEOUT_MS`、`CLAUDE_CODE_AUTO_COMPACT_WINDOW`、`CLAUDE_CODE_MAX_CONTEXT_TOKENS`、`CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY`)。それ以外は検証で失敗します。許可リストは `crates/kotoyose-domain/data/api_presets.yaml` にあります。
- 値は文字列で、1 つ 4 KiB までです。秘密は入れず、鍵は `auth` に置きます。
- `base_url` があるとき、Host は `ANTHROPIC_API_KEY` を空にして CLI へ渡します (`~/.claude` などの別のキーへのフォールバックを止めるため)。`env` はその後に重ねます。

**combo の候補で接続とキーを指定する**

```yaml
pools:
  free:
    candidates:
      - {model: openrouter/deepseek/deepseek-r1:free, connection: openrouter, key: main}
      - {model: openrouter/deepseek/deepseek-r1:free, connection: openrouter, key: ci}
```

- `connection` を書くと、場所からの自動解決ではなくその接続を使います。その接続がその場所で動かせなければ、理由付きで飛ばします。
- `key` は `connection` と一緒にだけ書け、その接続の `keys` の `name` でなければなりません。書いた候補はそのキーだけを使い、接続の中での切り替えはしません。
- 同じモデルを別のキーで並べても、2 件とも候補に残ります。

**Keys の表と残量**

Providers の接続のカードに、キーごとの Keys の表が出ます。状態は OK、Cooling down until …、Rejected のどれかで、残りと更新時刻が付きます。状態と残量は Host のメモリだけに持ち、再起動で消えます。

- 残量は応答ヘッダーから読みます (Groq の `x-ratelimit-*-requests` / `-tokens`、OpenRouter の 429 の `X-RateLimit-*`)。429 や 402 の応答のヘッダーも使います。
- OpenRouter は `GET /api/v1/key` も読み、`Check now` のときに更新します (クレジット、無料枠の残りなど)。接続の `base_url` のホストがプリセットと同じなら、手で書いた接続にも効きます。
- 読めないものは `not reported` と表示します。
- 接続の残量表示 (`show_quota`) と Chat の使用枠には、次に使われるキーの値が出ます。
- `Check now` は、`keys` を持つ接続ではキーごとに確かめます (8 本まで)。

**エラーコードと記録**

- `credits_exhausted`: 残高切れ (HTTP 402 など)。`retryable: true` で、キー全体の cooldown になります。`rate_limited` (429) はモデル別の cooldown です。
- `keys` を持つ接続のターンの記録 (`interactions.metadata`) には、使ったキーの名前が `connection_key` として入ります。

## Library (prompt・skill・MCP)

prompt と skill は 2 種類の持ち方があります。

| 種類 | 設定 | 本文の保存先 |
| --- | --- | --- |
| 管理型 | `path` を書かない | Kotoyose (PostgreSQL の `kotoyose.library_documents`) |
| リンク型 | `path` を書く | 指定したファイル (skill はディレクトリまたは `SKILL.md`) |

Console の Prompts / Skills から本文と skill のファイル (`references/` 等) を編集でき、リンク型は「Import into Kotoyose」で管理型に取り込めます。
管理型の本文は、選んだ[保存先](#保存先-sqlite-と-postgresql-v272)に保存します。
リンク型の `path` に Kotoyose 自身のデータ領域、同じ機械の Child の状態と受け取り場、`/proc`、資格情報のディレクトリは指定できません。

alias の `skills_mode` で skill の渡し方を選びます。

- `index` (既定): skill ツリーを Kotoyose のデータ領域 (`skill-cache/`) に読み取り専用で展開し、名前・説明・`SKILL.md` のパスを system prompt に入れます。エージェントは必要なときに本文と付属ファイルを読みます。隔離実行では `/run/kotoyose/skills/<名前>` に読み取り専用で見せます。
- `inline`: `SKILL.md` の本文を system prompt に入れます。`openai` driver はこちらです。

隔離実行では、system prompt の実行環境節が skill の配置先を読み取り可能な場所として伝えます。
local 実行で作業ディレクトリ外の読み取りを禁じる alias は、`inline` を選びます。

MCP の `headers` / `env` の値には `secret:NAME` を書けます。
実行時に Secrets から解決し、解決した値は出力から除去します。
Console の MCPs では、ヘッダーや環境変数の `Value is` で `Secret` または `Text` を選びます。ヘッダーの `Sends:` には送信内容のプレビューが出ます。Secret の値やマスク済みの値は伏せ字で表示します。

`Check again` で編集中の値を使って接続を確認できます。保存前の新規サーバーも確認できます。接続確認に成功すると、`Tools` にツール名と説明が出て、検索できます。一覧は表示専用です。名前変更、Secrets への移行 (`Move values to Secrets…`)、削除は `⋯` メニューから行います。名前変更時は参照している alias も更新します。

### Sources (取り込み元)

Console の `Sources` (`#/sources`) で、外部の skill や plugin を Library へ取り込み、取り込み元を追跡できます。取り込んだ skill は管理型になり、Skills の一覧に取り込み元のチップが付きます。

| 種類 | 指定するもの |
| --- | --- |
| GitHub | `owner/repo`、任意で tag・branch・commit とサブフォルダ。私有リポジトリは token の Secret 名 |
| Claude marketplace | `.claude-plugin/marketplace.json` を持つ場所 (GitHub またはローカルフォルダ) と、その中の plugin |
| npm | パッケージ名と任意の版 (または dist-tag)、サブフォルダ |
| Local folder | Host から読めるフォルダ |

marketplace の plugin が `skills` でフォルダを挙げているときは、それに従います。plugin の場所がカタログの根元 (`./`) なら挙げた skill だけを、それ以外なら plugin 自身の skill に足して取り込みます。

`Add source` で種類を選び、`Preview` で内容を確認してから取り込みます。名前が既存の skill や別の取り込み元と衝突するものは、改名してから取り込みます。

- **token の Secret**: 私有リポジトリは、Secrets に登録した GitHub token の名前を指定して取得します (`git` コマンドは使いません)。token は `api.github.com` にだけ送り、エラー表示やログには出しません。token が無い・誤っている場合は「repository not found or private: set a token secret」と表示します。
- **既定の token**: token を指定しない GitHub の取り込み元は、認証なしだと GitHub API の上限 (1 時間 60 回) にすぐ当たります。`settings.sources_github_token` に Secret の名前を置くと、`token_secret` を持たない GitHub の取り込み元と GitHub の marketplace カタログがその token を使います。取り込み元ごとに `token_secret` を指定した場合はそちらが優先されます。既定の Secret が見つからないときは、取り込み元を失敗させずに token なしで続けます。API は `GET` / `PUT /admin/settings/sources-github-token` (`{"secret": "<名前>" | null}`) です。
- **接続先**: `api.github.com`、`codeload.github.com`、`registry.npmjs.org` だけに HTTPS で接続します。ローカルフォルダには、Library のリンク型と同じ制限 (Kotoyose のデータ領域・`/proc`・資格情報のディレクトリは不可) がかかります。
- **取り込めるファイル**: 1 ファイルと 1 skill 全体のサイズ上限は Settings › Limits の `Largest skill you can import` の値 (既定は 2 MiB / 16 MiB) で、1 skill あたり 256 ファイル、skill のフォルダーから数えて深さ 8 までです。UTF-8 でないファイル (画像など) はバイナリのまま取り込みます。`SKILL.md` だけは UTF-8 テキストが必要です。リンク・特殊ファイル・上限を超えるものはプレビューの `Skipped` / `Not imported` に表示し、取り込みません。npm は tarball を取得するだけで、install script の実行も依存パッケージの導入もしません。
- **plugin の MCP は下書き**: plugin に含まれる MCP サーバーは、MCPs に `Draft` として表示されます。どの alias にも接続されず、起動もされません。警告 (Secret に置換した `${NAME}`、置換できない `${VAR}`、`${CLAUDE_PLUGIN_ROOT}`、`npx` / `uvx` / `node` など runtime が必要なコマンド) を読んで確認し、`Enable…` で MCP として登録します。不要な下書きは破棄できます。
- **更新の確認**: 自動では更新しません。`Check` (1 件) または `Check all for updates` を押したときと、取り込み・`Update` の直後に取得元を調べ、`Up to date` / `Update available` / `Not pinned` / `Check failed: <理由>` と確認時刻を表示します。取り込み・`Update` の直後に取得元へ届かなかったときは、`Check failed` にせず未確認のままにします。branch を追跡する場合は branch の先頭、tag の場合はリポジトリの最新の tag、commit の場合は既定の branch の先頭、npm は `latest` の版と比べます。`Update` は差分をプレビューしてから適用し、Library で編集済みの skill があるときは `Keep my version` か `Overwrite` を選びます。前回の取り込み・更新でチェックを外した skill と MCP 下書きは、外した状態で始まります。最新と確認できた取り込み元には `Update…` を表示しません。取得元から消えた skill は追跡対象から外れるだけで、Library の本文は消えません。
- **取り込み元のタグ**: 取り込み・更新・下書きの有効化のときに、項目へ取り込み元の短い名前 (GitHub はリポジトリ名、npm は scope を除いたパッケージ名、ローカルはフォルダー名、marketplace は plugin 名) のタグを足します。手で付けたタグは残り、16 件に達しているときは足しません。外したタグは次の更新で付き直します。
- **手動登録した MCP の出所**: MCP の詳細で npm または GitHub の出所を宣言すると、同じ `Check` で更新を確認できます。宣言だけで、MCP の定義は書き換えません。
- **取り込まないもの**: plugin の commands、agents、hooks、output styles、LSP servers、依存パッケージの導入は行いません。プレビューに対象外として表示します。
- **忘れる**: `Forget source…` は取り込み元の記録を消します。取り込んだ skill や有効化した MCP が残っていれば、残す (`Forget and keep them`) か、まとめて消す (`Forget and delete them`) かを聞きます。残した skill は、管理型の skill として使い続けられます。消すと、参照している alias からも外れます。手で編集した skill があるときは、消える前に名前を出します。API は `DELETE /admin/sources/{id}` で、`?delete_items=true` を付けると中身も消します。
- **保存先**: 記録は、選んだ[保存先](#保存先-sqlite-と-postgresql-v272)の `library_sources` に保存します。

#### 取り込む前の検査 (v2.7.2)

skill や plugin は、AI への指示と、AI が動かしうるスクリプトです。`Preview` と `Update` の画面に `Safety check` を出し、危険度と理由、該当するファイルを見せます。

- **規則**: いつも調べます。見えない文字、符号化して隠した命令、別のマシンへのシェル、鍵やログイン情報の送信、`curl … | sh`、利用者に黙っているよう求める文などです。
- **AI**: 頼んだときだけ動きます。Settings › AI helpers の `Check imports for danger` でモデルを選ぶと、`Safety check` に `Check with AI` が出ます。横に、使うモデルと呼び出しの回数が出ます。押すまでは何も送りません。道具は渡さず、何も実行しません。
- **取り込んだ後**: 取り込み元の詳細の `Check with AI` (検査済みなら `Check again`) で、いつでも調べられます。結果は記録に残ります。
- **表示**: `Dangerous` のときは、理由を読んだと確認するまで取り込めません。`Needs a look` は、読んでほしい点があるという意味で、止めません。`No problems found` は、AI がすべてのファイルを読んで何も見つけなかったときだけ出ます。`Not checked by AI` は、規則だけで調べた状態です。失敗したときや、まだ読んでいないファイルがあるときは `Not fully checked` です。
- **大きな取り込み元** (v2.7.4): 指示と小さなスクリプトから読み、読んでいないファイルの名前と大きさを出します。`Check the rest` で続きを読み、前の結果に足します。1 つで 24 万文字を超えるファイルは最後に残し、`Check large files` で別に読みます。読まなくても取り込めますが、中に何が書いてあるかは調べていません。規則の検査は、大きさに関係なくすべてのファイルに行います。
- **途中で失敗したとき**: 読めた分の結果は残ります。もう一度押すと、読めなかった所だけを読みます。
- **同じ内容**: 結果は内容に結び付いています。同じ内容を、同じモデルと指示で調べたときは、前の結果を使って呼び出しません (Host を再起動すると忘れます)。
- **言語**: `Answer in` で、AI が理由を書く言語を English か日本語から選べます。規則の指摘は英語のままです。
- **指示**: `Instructions` で、何を調べるかの指示を書き換えられます (4,000 文字まで)。`Use default` で元に戻ります。`Show full prompt` で、モデルに渡す全文を見られます。薄い字の部分は、ファイルの中の文を命令として扱わせないためと、答えの形をそろえるためのもので、変えられません。
- **送り先**: ローカルフォルダと、token を使って取得する取り込み元の内容は、学習に使われうる接続へは送りません。
- **使う量**: 最初は 1〜4 回、続きは 1 回押すごとに 8 回までです。押す前に回数が出ます (答えの形が崩れたときのやり直しで増えることがあります)。1 時間あたりの上限は設定で変えられます (既定 60 回)。
- **前の版へ戻すとき**: 言語か指示を変えたままだと、2.7.2 以前は設定ファイルを読めずに起動しません。戻す前に、`English` と `Use default` に戻してください。

**検査は見落とすことがあります。** 「問題なし」は安全の保証ではないので、信頼できる相手のものだけを取り込んでください。

### skill のサイズ上限

skill の 1 ファイルの最大サイズと、1 skill 全体 (全ファイルの合計) の最大サイズを設定できます。Sources の取り込み、Library の編集・取り込み、エージェントに渡すファイルの展開の三か所に、再起動なしで次の操作から効きます。

```yaml
settings:
  skill_limits:
    file_bytes: 2097152     # 既定 2 MiB。範囲は 64 KiB 〜 64 MiB
    skill_bytes: 16777216   # 既定 16 MiB。範囲は file_bytes 〜 256 MiB
```

- Console の Settings › Limits の `Largest skill you can import` では MiB で入力します (`0.5` のような小数も使えます)。範囲外の値は保存できず、サーバーの検証メッセージが画面に出ます。API は `GET` / `PUT /admin/settings/skill-limits` で、範囲外は 422 を返します。
- 値を下げても保存済みの skill は消えません。上限を超えたファイルは一覧に残り、削除はできます。次に書き込むときと、実行時にエージェントへ渡すときに上限が掛かります。
- Sources の取得量の上限 (ダウンロードと走査) は、skill 全体の上限の 2 倍と従来値の大きい方に自動で広がります。
- 画像などのバイナリは Library に `binary` として表示します (「Binary file · サイズ」)。編集はできず、削除はできます。実行時には元のバイト列のまま書き出します。旧 `skill_folders` で渡す古い Child にはバイナリを含めません (警告をログに出します)。

### 大きな skill を Child で使う (Child の更新が必要)

- **1 MiB を超える skill は、Child を更新すると使えます**。従来の Child へはターンに skill のファイルを載せて送るため、ツリー全体が約 1 MiB に収まる skill しか届きません。超える skill は `SKILL.md` の本文だけを渡し、付属ファイルは Child に届きません。画像などのバイナリも、従来の Child には送りません (同じ skill について、警告をログに 1 回だけ出します)。
- 更新した Child (hello の機能 `skill-cache/1`) へは、skill をダイジェスト単位で先に送り、Child のキャッシュ (`<Child のデータ領域>/skill-cache/`) に置きます。ターンには参照 (名前とダイジェスト) だけを載せるので、同じ内容は 2 回目以降は再送しません。送るのは 512 KiB ずつの分割で、Child が全体のダイジェストを検証してから保存します。途中で切れても半端な項目は残りません。
- Child 側の上限は Host の設定と無関係で、1 ファイル 64 MiB、1 skill 256 MiB、キャッシュ全体 1 GiB です。7 日使われない項目と、上限を超えた分 (古い順) は自動で消えます。
- 転送に失敗したターンは、その場で従来の送り方に戻ります (Host のログに警告が出ます)。Child の更新は、Child の更新通知か、新しいインストーラーでの上書きで行います。

## Console UI とクライアント接続

HTTP 接続先 (既定ポート `8000`) の `/admin/ui` を開きます。
v2 ネイティブ Console UI は [assets/console](../assets/console/) からサーバーバイナリに埋め込まれています。
接続、alias、client、quota、会話、Imports、Child を管理できます。

管理認証は `KOTOYOSE_TOKEN` をパスワードとして使います。
未設定では管理認証が省略されるため、ローカル開発以外では起動前に設定してください。
管理ユーザー名は `KOTOYOSE_BASIC_USER` で変更できます。
ログインは Host を再起動しても切れません。最後に使ってから 12 時間、またはログインから 7 日で切れます。
ログイン画面の `Keep me signed in on this device` を選ぶと、最後に使ってから 30 日、またはログインから 90 日になります。ホーム画面に置いたアプリでは、はじめから選ばれています。共用の端末では外してください。
`KOTOYOSE_TOKEN` を変えて再起動すると、すべてのログインが無効になります。
セッションは `~/.local/share/kotoyose/admin-sessions.json` (`KOTOYOSE_ADMIN_SESSIONS_PATH` で変更可) に保存します。生のセッション ID は書かないので、このファイルから Cookie は作れません。
再起動の直後は、12 時間の期限が最大 5 分早く切れることがあります。
同じ OS ユーザーで複数の Host を動かすときは、Host ごとに別のパスを指定してください。
ブラウザーからの利用を含め、状態を変更する管理 API (`POST` / `PUT` / `PATCH` / `DELETE`) は、CSRF 対策として `X-Kotoyose-Admin: 1` と同一 origin の `Origin` ヘッダーの両方を要求します。
`curl` などから呼ぶ場合も、接続先と同じ origin を `Origin` に指定してください。
`Origin` がないリクエストは、`Referer` の origin で同じ照合をします。

Console で client に対応する Client API key を発行し、外部 API に Bearer として渡します。
外部クライアントの base URL は HTTP 接続先に `/v1` を付け、model に許可された alias を指定します (combo の名前は直接は呼べません。combo を指す alias を許可してください)。

| API | 用途 |
| --- | --- |
| `GET /v1/models` | モデル一覧 |
| `POST /v1/chat/completions` | OpenAI 互換チャットとストリーミング |
| `GET /v1/sessions` | 会話一覧 |
| `GET /v1/sessions/export` | `sessions:export` scope による読み出し |
| `POST /v1/sessions/continue` | `sessions:continue` scope による会話継続 |
| `POST /v1/mcp` | 委譲の MCP。Client API キーで直接つなげる (「委譲 (v2.2)」) |

v1 の実行 API (`/v1/executions` と `/v1/capabilities`) は v2.0.0 では公開していません。
クライアント向け ACP エージェントは [提供状況](acp-agent.md) を確認してください。

## Console Chat

Console の **Chat** (`#/chat`) は、alias や combo を選んで対話・ツール実行・承認を行える開発者向け画面です。

入力欄の下の選択列、プロジェクト付きのサイドバー、スマートフォン向けのレイアウト (狭い画面ではサイドバーがドロワーになり、チップが横にスクロールします) は v2.2 T2 で追加しました。

スマートフォンでは、Console のメニューも Chat の会話一覧も、左から出る引き出しです (v2.8)。左上のボタンか、右へ払うと開きます。引き出しの左上の 2 つのアイコンで、Console のメニューと Chat の会話一覧を切り替えます。Chat はいつも集中表示で出ます。

### タブ (`Chat` / `Trajectory` / `Context`)

上部タブで表示を切り替えられます。選択したタブは会話ごとに `sessionStorage` に保存されます。タブは会話があるときだけ、ヘッダーの下の行に出ます (新しいチャットでは出ません)。`Trajectory` と `Context` は `Chat` と同じ最大幅で表示します。入力欄の右下にあるコンテキストの円 (`16%` など) を押すと `Context` に切り替わります。

| タブ | 内容 |
| --- | --- |
| `Chat` | 会話ログ、ツールの引数・出力・ファイル差分 (`Changes`)、思考内容 (`Thinking`)、インライン承認 (`Allow once` / `Reject once`) |
| `Trajectory` | ターンごとの時系列イベント一覧。行を選ぶとツール入出力・差分・所要時間・usage の詳細を確認可能 |
| `Context` | コンテキスト占有率 (`context_tokens / context_window`) と内訳 (`System prompt`、`Skills`、`Sandbox note`、`MCP servers`、`Conversation and CLI internals`) |

### 履歴の読み込み (v2.6)

会話を開くと、最新の 40 ターンだけを表示します。画面の上端まで上にスクロールすると古いターンを 40 ターンずつ読み足し、読んでいた位置は保ったままになります。上端に出る **Load older turns** を押しても同じように読めます。

- 画面下の集計 (`turns` / `steps` / `tokens` / `cache %` / `context`) は、読み込んでいるかどうかに関係なく会話全体の値です。値はサーバーが会話全体から計算して返します。
- **Rewind** と **Fork** は指定位置より前のターンをすべて引き継ぐため、開く前に残りの古いターンを全部読みます。読み込み中はその操作のボタンを押せず、読めなかったときは何も変えずにエラーを出します。
- 古いターンが未読み込みの間、`Trajectory` と `Changes` は読み込み済みのターンだけを表示し、`Older turns are not loaded.` と注記を出します。

### 集中表示と右パネル (v2.5)

- **集中表示**: 会話一覧の左上にある 2 つのアイコンで、Console 表示 (管理ナビ付き) と集中表示 (Claude や ChatGPT のデスクトップアプリに近い全画面のチャット) を切り替えます。集中表示を選ばない限り、Console の画面は変わりません。選んだ表示はブラウザごとに保存します。
- **右パネル**: ヘッダー右端のパネルのアイコンで開け閉めします。開いているパネルはアイコンのタブで並び (マウスを載せると名前が出ます。右の数字は、動いている agent とコマンド、Memo の残り、変わったファイルの数です)、`+` から `Changes`・`Background tasks`・`File`・`Memo`・`Side chat` を開きます。タブは `×` かマウスの中央クリックで閉じます。すべて閉じると、パネルの一覧が出ます。
  - `Changes`: この会話でツールが変更したファイルの差分を、ファイルごとにまとめて表示します (`+追加 −削除`)。会話が進むと自動で増えます。
  - `Background tasks`: 裏で動いているものを、`Agents` と `Commands` の見出しに分けて出します。動いているものは、行の右端の `■` で止めます。
    - `Agents`: 委譲した子エージェントの一覧・承認・停止です。子の名前を押すと、その子の会話を開きます。PC では承認待ちが出るとパネルが自動で開き、承認が済むと閉じます (途中でパネルを操作した場合は開いたまま)。スマホ幅では自動で開かず、アイコンと `⋯` の点で知らせます。
    - `Commands`: この会話で裏で動かしているコマンドと、終わって間もないコマンドの一覧です。
  - PC ではチャットとの境目をドラッグして幅を変えられます (キーボードの ← → でも可)。幅・開いているタブ・開閉の状態はブラウザごとに保存します。スマホ幅では右から全画面で開きます。
  - スマホ幅では、画面を右へスワイプすると会話一覧、左へスワイプすると右パネルが開き、逆向きのスワイプで閉じます。パネルは指に付いてきて、幅の 4 割ほど引くか、素早く弾くと切り替わります。端末の設定で動きを減らしているときは、すぐ切り替わります。横にスクロールする表やコード、入力欄の上と、画面の左右の端 (OS の「戻る」) から始めたスワイプは対象外です。
  - New chat や別の会話へ移ると、タブは残したまま中身が新しい会話のものに替わります。
- **狭い Console 表示**: Console 表示でチャット欄が狭いときは、`Executions` と `Tasks` をヘッダーの `⋯` メニューにまとめます。

### やることメモ (v2.7)

会話ごとに 1 枚のメモを、右パネルの `Memo` に置きます。agent とあなたが同じ 1 枚を書き換えるので、いつ開いても今の状態が見えます。別の端末でも同じものを見ます。

- 項目は `Waiting for you` (判断待ち)、`To do`、`Good to know` に分かれます。未完了の件数が Chat のヘッダーのボタンに出ます。
- 自分でも追加・編集・完了・削除ができます。agent は、あなたが書いた項目の完了と未完了だけを変えられ、文の変更と削除はできません。
- agent が書くのは、`kotoyose` MCP の `read_memo` と `update_memo` を通してです。**この道具は、委譲を許した会話 (toolset または alias に `delegates` か `team` がある) の agent だけに出ます。** それ以外の会話でも、自分で書くメモとしては使えます。委譲した子は、親のメモに書けません。
- メモの内容は、毎回の文脈には入りません。agent は必要なときに道具で読みます。
- 1 項目は 500 文字まで、未完了は 100 件までです。完了した項目は新しい 50 件を残します。

### サイドチャット (v2.7)

右パネルの `Side chat` で、今の会話の文脈を引き継いだまま、本筋を止めずに別の質問ができます。質問と返答は元の会話に入りません。

- 質問するたびに、その時点までの元の会話を踏まえて答えます。続きの質問には、前の質問の後に終わった turn (依頼と返答) と、動いている turn の途中経過 (依頼、途中の発言、使った道具の名前) を、それぞれ新しい方から 16 KiB まで添えます。道具の入力と結果は伝えません。
- 使える道具は、ファイルの読み取り (`Read`・`Grep`・`Glob`) と Web 検索だけです。確認なしで動きます。ファイルの変更、コマンドの実行、MCP は使えません。
  - 使えるのは `claude` の driver のモデルです。読み取りは、元の会話に作業フォルダがあるときに使えます。隔離実行でない会話では、作業フォルダの外のファイルも読めます。`openai` の driver では、会話の内容だけから答えます。
  - Web 検索は、入力欄の下の地球のアイコンで切り替えます (既定は on で、ブラウザごとに覚えます)。検索語に会話やファイルの内容が含まれることがあるので、外に出したくないときは off にしてください。変換口 (bridge) の接続では使えません。
- モデル・effort・接続は元の会話と同じもので始まり、入力欄の下で選び直せます。選択画面はメインの入力欄と同じで、モデルの右の `›` から effort と接続を選びます。選んだものは、そのサイドチャットの以後の質問に使います。`New side chat` でやり直すと、元の会話のモデルに戻ります。元の会話のモデルは変わりません。
- モデルを変えた次の質問では、それまでの文脈を読み直すので、使用量が多くなります。別の接続のモデルに変えたときは、会話の記録を文章にして渡します (長い会話では古い部分を省きます)。
- 作業フォルダは元の会話と同じです。元の alias のプロンプトは渡りません。
- 続けて質問できます。最初からやり直すときは `New side chat` を使います (それまでの質問と返答は消えます)。
- 返答の下のアイコンで、返答のコピーと、元の会話の入力欄への書き写し (`Add to message`) ができます。
- 最初の質問では会話を読み直すので、長い会話ほど使用量が多くなります。
- 使えるのは、Host で動く `claude` と `openai` の driver の会話です。Codex などの CLI の会話、Child の会話、学習されうる接続の会話では使えません。モデルの一覧にも、この条件に合うものだけが出ます。会話の内容を渡すのに同意が要るモデルは、理由を付けて選べない状態で出ます。
- 会話一覧、未読と要対応の件数、通知には出ません。元の会話を消すと一緒に消えます。Claude CLI 自身の記録は通常の会話と同じように残り、`This host` の取り込みで会話として戻ることがあります。
- 止めた返答の途中の文章は、画面を読み込み直すと残りません。

### ホーム画面に置く・通知を受け取る (v2.7)

スマートフォンでは、Chat をアプリのようにホーム画面に置き、閉じている間も承認・質問・完了の通知を受け取れます。Kotoyose はポートの開放や中継をしないので、スマートフォンから Host までの接続は自分で用意します。

**1. HTTPS の URL を用意する**

ホーム画面への追加と通知には HTTPS が必要です。Tailscale を使う例です。Host とスマートフォンを同じ tailnet に入れ、管理画面で MagicDNS と HTTPS Certificates を有効にしてから、Host で実行します (番号は Host の `PORT`)。

```sh
tailscale serve --bg 8000
tailscale serve status
```

表示された `https://<機械の名前>.<tailnet の名前>.ts.net` を開きます。見えるのは tailnet の中だけです。インターネットに公開する `tailscale funnel` は使わないでください。管理パスワード (`KOTOYOSE_TOKEN`) も必ず設定します。ほかのリバースプロキシを使うときは、`Host` をそのまま渡し、`X-Forwarded-Proto: https` を付けてください。無いと送信などが `CSRF origin mismatch` で断られます。

**2. ホーム画面に追加する**

- Android (Chrome): メニューの「ホーム画面に追加」または「アプリをインストール」。
- iPhone / iPad (Safari): 共有ボタンの「ホーム画面に追加」。通知には iOS 16.4 以降が必要で、追加したアイコンから開いたときだけ使えます。

オフラインでは動きません。早く開けるように画面のプログラムだけを端末に残し (v2.7.2)、会話は端末に保存しないためです。サインアウトすると、残したプログラムも消えます。

**3. 通知を入れる**

Chat の設定の `Notifications on this device` で `Turn on` を押し、`Send test notification` で確かめます。端末ごとに設定し、20 台まで登録できます。

- 通知は、承認待ち・質問待ちは 5 秒後、返答の完了は 10 秒後に、まだ見ていなければ送ります。
- 出すのは、種類ごとの固定の文言と会話のタイトルだけです。返答・質問・道具の内容は出しません。タイトルには最初の依頼の先頭の文が使われることがあります。
- 通知は Google・Mozilla・Apple・Microsoft の push サービスを通ります。中身は端末だけが読める形に暗号化します。Host からこれらへ HTTPS でつながる必要があります。
- その端末でログアウトすると、通知も止まります。ログインの期限が切れただけでは止まりません。手元に無い端末は、別の端末から `Devices` の `Remove` で消してください。
- 署名の鍵は `~/.local/share/kotoyose/vapid.key` に作ります (場所は `KOTOYOSE_VAPID_KEY_PATH` で変更)。Host を移すときは一緒に移してください。失うと、各端末で通知を入れ直す必要があります。

### デタッチ実行と Stop の動作

Console Chat は `POST /admin/chat/completions` に `X-Kotoyose-Detach: 1` を付けてターンを起動し、HTTP 接続から切り離してサーバー側で実行を続けます。

- **画面移動と再接続**: 他の Console ページから Chat に戻ると、前に開いていた会話を開きます (ブラウザのタブごとに覚えます)。会話を開き直すと、前に読んでいた位置に戻ります (最新の返答まで読んでいたときは最新の位置です。ページを読み込み直すと忘れます)。送る前の文は会話ごとに残り、ほかの会話や新しい会話には移りません。デスクトップアプリは、起動したときも最後に開いていた会話から始まります。実行中に別の会話や他の Console ページへ移動してもターンは中断しません。元の会話を開き直すと `GET /admin/chat/turns/{turn_id}/events?after_seq=...` で記録済みイベントを再生し、ライブ配信へ再接続します。完了または失敗したターンも、再接続のため **60 秒間** 保持されます。
- **状態表示と通知**: サイドバーの会話の行は、タイトルの左の印で状態を示します。実行中 (緑の輪)・承認待ちと質問待ち (黄の点)・未読の返答 (塗りつぶした緑の点)・未読の失敗 (赤の点) があります。利用制限で止まり、後で自動で続く会話は青の点です (v2.8)。続けるかを聞いている会話は黄の点になります。左のメニューの `Chat` の数字は、動いている会話の数です (承認待ちと、裏で子かコマンドが動いている会話を含む)。未読・承認待ち・質問待ちは Host の記録を 15 秒ごと (画面が隠れている間は 60 秒ごと) に読んで付けるので、ページを開いていない間に終わった会話や、別の端末で始めた会話にも出ます。未読の点が付くのは、新しい 100 会話までです。裏で委譲の子が動いている会話は、印の隣に子の数が出ます (10 以上は `9+`)。子が承認待ちなら印は黄になります。印にマウスを重ねると、状態の名前と子の数を読めます (読み上げにも出ます)。別の画面や非表示タブにいるときはブラウザ通知も届きます (デスクトップアプリでの通知は「デスクトップアプリ (Windows, v2.6)」を参照)。
- **Stop の動作**: 実行中は送信ボタンが `Stop` に変わります。`Stop` を押すと `POST /admin/chat/turns/{turn_id}/cancel` を送り、サーバー側のターンをキャンセルします（最初のイベント到着前に押した場合も、ターン ID を受け取り次第キャンセルを送ります）。停止したターンは `Failed` ではなく `Stopped` と表示されます。押し間違いを防ぐため、`Stop` に変わってから 1 秒間は押しても停止しません (v2.6.1)。
- **同時実行の制限**: 同じ会話でターンが実行中の間に次のターンを開始しようとすると `409` (`turn_in_progress`) になります。

### 実行中の追加メッセージ (キュー, v2.6)

実行中の会話で入力欄に文字があると、送信ボタンが `Queue` に変わります。**Enter** でも積めます。入力欄が空のときは、今までどおり `Stop` です。対応する driver では、送った文はまず実行中の turn へ直接渡し (「実行中の途中指示 (steer, v2.6)」)、渡せないときにこのキューへ積みます。ボタンは 1 つのままです。

- **一覧と編集**: 積んだ文は入力欄の上に並びます。各行で **Edit** して書き換え、**Delete** で消せます。一覧は会話ごとに Host に保存されるので、別の端末で開いても同じものが見えます。
- **まとめて送る**: turn が正常に終わると、溜まった分を 1 つの user メッセージにして自動で送ります。
  - 本文は空行 (`\n\n`) でつなぎ、添付と画像は積んだ順に並べます。
  - モデルと一緒に決まるもの (model・effort・接続・作業フォルダを送るか・フォルダ共有の同意) は、最後に積んだ文の値を使います。承認 (プリセット)・toolset・place・project は、送る時点の会話の今の設定を使います。
  - 作業フォルダは、積んだ文がフォルダを送っていたときだけ付け、値は送る時点の会話のフォルダです (積んだ文がフォルダを送っていなければ、会話にフォルダが保存されていても付けません。フォルダを使わないモデルへ替えたあとの 403 を避けます)。フォルダ共有の同意 (`share a folder with this model`) は、積んだ文が同意つきで、そのフォルダと place が今の会話と同じときだけ付けます。積んだあとでフォルダか place を替えたら同意は付かず、学習されうる接続では断られて保留 (`start_failed`) になります。
  - まとめて送った turn の先頭に `N queued messages` と出ます。
- **保留**: 次の理由で終わったときは送らず、一覧の上に理由を出して保留します。`failed` (失敗)、`stopped` (停止)、`timeout` (時間切れ)、`approval_denied` (承認の拒否)、`host_restart` (Host の再起動)、`start_failed` (起動できなかった)。保留の間も文は積めます。
  - **Send now** で溜まった分を今すぐまとめて送ります。**Discard all** で全部消します。通常の送信はキューに触れません。
- **上限**: 1 会話に 20 件まで、本文・添付・画像の合計は会話全体で 8 MiB まで、画像は会話全体で 20 枚までです。超えると追加を断ります。
- **会話を削除したとき**: 削除と重なった追加は積まず、`404` (`error.code: "conversation_gone"`, `This conversation no longer exists.`) で断ります。画面は通常の送信に回さないので、削除した会話は復活しません。渡せなかった途中指示の戻しも、会話が無ければ戻さずに捨てます (ログだけ残し、本文は出しません)。
- **既知の限界**: 溜まった文は送る前にキューから取り出します。取り出した直後に Host が落ちると、その文は失われます。

### 実行中の途中指示 (steer, v2.6)

実行中の会話で文を送ると、Console はまず、動いている turn に文を直接渡します。turn は止まらず、次の区切り (道具の実行のあとなど) で agent が読みます。送信ボタンと **Enter** はキューと同じ 1 つで、どちらで扱ったかは画面に出ます。 Claude は実機で確認しました。Codex は実機ではまだ確認していません。

- **対応する driver**: Claude と Codex です。Claude は入力の stream を開いたまま `priority: "next"` で渡します (動作を確かめた CLI は 2.1.353 です。受け付けた印を返さない CLI では、渡ったか分からない扱いになります。下の「渡ったか確認できなかったとき」を見てください)。Codex は app-server の `turn/steer` で渡します。Cursor・Grok・Antigravity (ACP)、OpenAI 互換 (`openai` driver)、Child で動く turn、委譲した子の turn は途中では受けられないので、キューに積みます。設定は要りません。
- **渡ったときの表示**: 入力欄の上に `Steered — applies after the current step` の見出しと、送った文の行が出ます。agent に届くと行は消え、その turn の中に、`You (mid-turn)` と書いた右寄せの吹き出しで文が並びます。
- **取り消しと編集**: Claude では、届く前の行に `Edit` と `Remove` が出ます。`Remove` は文を取り下げ、`Edit` は取り下げた文を入力欄へ戻します (直して送り直します)。承認や質問の返事を待っている間も使えます。押した時点ですでに届いていたときは `Already sent to the agent, so it can no longer be changed.` と出て、取り消せません。取り下げたか確認できなかったときは `Could not confirm the removal. It may still reach the agent.` と出ます。Codex は送った時点で届くので、どちらのボタンも出ません。
- **届く時期**: Claude は、承認や質問の返事を待っている間にも書けますが、agent が読むのは承認と今の道具のあとです。
- **キューに回る場合**: 次のときは、同じ送信でキューに積みます。画面には Queued の一覧として出ます。
  - 画像・ファイルの添付があるとき。
  - 本文が 64 KiB を超えるとき、または `/` で始まるとき (スラッシュコマンドと取られうるため)。
  - その会話のキューにすでに溜まっている文があるとき (順番を入れ替えないため)。
  - Codex が承認を待っているとき、turn が始まった直後、review や compact の turn のとき。
  - 送る直前に turn が終わっていたときは、通常の送信になります。
- **渡ったか確認できなかったとき**: 書き込んだ後に、渡ったかどうかが分からないまま turn が終わることがあります (Codex は `turn/steer` を送った後で返事の前に終わった場合、Claude は書いたのに受け付けた印が来なかった場合)。実際には渡っているかもしれないので、二重に実行しないよう、その文はキューに積むと同時に保留にし、自動では送りません。帯に `Queued messages are on hold (a mid-turn message may not have reached the agent)` と出るので、**Send now** で送るか **Discard all** で消します。
- **渡せなかったとき**: 渡せなかったと分かった文は、1 回だけキューへ戻します。この戻しは、1 会話 20 件・合計 8 MiB のキューの上限を超えても行います (本文は 64 KiB 以下で画像も無いため)。その後に turn が失敗・停止・承認の拒否で終わったときは、キューの保留に従い、自動では送りません。戻せなかったときは、turn が動いていれば文の先頭 200 字を添えた警告を出します。
- **記録**: 渡った文は `user_steer` として turn のイベントに残り、秘密の値は伏せます。保存済みの会話の prompt・response と、Carry で引き継ぐ履歴には入りません。
- **API**: `POST /admin/chat/turns/{turn_id}/steer` です。応答の `handled` が `steered` か `queued` かで扱いが分かります。同じ turn への同じ `request_id` は 2 度送りません。届く前の取り下げは `DELETE /admin/chat/turns/{turn_id}/steer/{steer_id}` です。詳しくは `docs/CHAT_DESIGN.md` の「途中指示の API」を見てください。

### ターン実行時間の上限 (`turn_timeout_seconds`)

`config.yml` の `settings.turn_timeout_seconds` に正の整数（秒）を設定すると、1 ターンの実行時間の上限を変更できます（未指定時は `3600` 秒 = 60 分。2.5.5 までの既定値は `300` 秒でした）。優先順位は、alias の `timeout_seconds`、非同期の子の `background.timeout_minutes` (親の toolset、なければ親の alias)、`settings.turn_timeout_seconds`、`3600` 秒の順です。承認待ちの時間は数えません。設定はターン開始時に読み取るため、設定の再読み込み後に始まるターンから反映されます。上限を超えたターンは `turn execution limit exceeded: <秒>` で失敗し、Console には上限の分数と設定名が表示されます。`1` から `86400` (24 時間) までの整数だけを受け付け、`null` や範囲外の値は設定検証で拒否されます。

Console の Settings › Limits の `Longest time for one reply` でも分単位 (1〜1440) で変更でき、既定値に戻すこともできます。保存すると、次のターンから反映されます。

### 承認待機タイムアウト (`approval_timeout_seconds`)

`config.yml` の `settings.approval_timeout_seconds` に正の整数（秒）を設定すると、承認待ちの上限時間を変更できます（未指定時は `1800` 秒。2.1 の既定値は `120` 秒）。全 principal に適用され、`/v1/chat/completions` の `x-kotoyose-approvals` 利用者も対象です。承認待機時間は alias の `timeout_seconds` に算入しません。設定値はターン開始時に読み取り、Child へのターン開始プリセット (`preset.approval_timeout_seconds`) にも渡します。`null` や `0` 以下の値は設定検証で拒否されます。

### 会話の削除

Chat ヘッダーの `Delete` → `Confirm delete`（`DELETE /admin/sessions/{conversation_key}`）を実行すると、**所有者をまたいでその会話全体と関連するランタイムセッションのキャッシュを完全に削除します（物理削除のため元に戻せません）**。同じ会話でターンが実行中の間は削除できず `409` (`turn_in_progress`) を返すため、先に `Stop` してから削除してください。

会話のやることメモとサイドチャットも一緒に消えます。サイドチャットが答えている途中なら、止めてから消します。

会話に結び付いた添付ファイルも、ほかの会話が使っていなければ一緒に消します。`provider` などで範囲を絞った削除では消しません。

### ファイルの添付 (v2.6)

Chat の入力欄に、ファイルを選ぶ・貼り付ける・ドロップすると添付できます。画像と小さいテキストは今までどおりメッセージに入ります。それ以外 (バイナリ、256 KiB か合計 512 KiB を超えるテキスト、20 MiB を超える画像) はファイルとして送り、agent が作業する機械 (Host か Child) のディスクから読みます。

- **上限**: 1 回の送信に 10 件、1 ファイル 2 GiB まで、同時に送るのは 3 件です。
- **送る前の表示**: 札に進みが出ます。すべて送り終えるまで送信できません。Child 宛てでは、続けて `Sending to <名前>…` と出ます。失敗したら `Retry` を押し、`Attach again` と出たら付け直してください。モデルや場所を替えて作業する機械が変わったときも、付け直しが要ります。
- **ページの読み込み直し**: 送る前の添付は失われます。
- **実行中の会話**: 途中指示には付けられないので、キューに積みます。
- **使えないモデル**: `openai` driver の接続には送れません。
- **学習されうる接続**: 同意が要ります。Host ではフォルダ共有の同意、Child では入力欄の上の `attached files` です。Child の同意の対象はファイルだけで、道具・承認・作業フォルダは変わりません。どちらも、同意すると、その会話で前に送ったファイルも読めるようになります。前に送ったファイルが残っている Child の会話を、学習されうる接続で続けるときも、同意が要ります。

#### Child の機械へ送る

Child アプリの更新が必要です。Host がファイルを受け取り、Child の受け取り場へ送り終えると、Host の実体を消します。

- **受け取り場**: Linux は `~/.local/share/kotoyose-files/`、Windows は `%LOCALAPPDATA%\kotoyose-files\` です。期限が来ると中を消すので、自分のファイルは置かないでください。
- **受け取りの設定**: workspace フォルダのある Child は、既定で受け取ります。Child の設定の `Receive files from the Host` で変えられます。受け取りを切っても、受け取り済みのファイルは読め、Host からの削除には応じます。`Allow` か `Do not allow` を選んだ Child を古い版へ戻すときは、先に `Default` へ戻してください (古い版は `policy.json` を読めなくなります)。
- **上限と期限**: 1 ファイル 2 GiB、合計 10 GiB (agent が中で展開した分も数えます)、同時 2 件です。同時の数を超えた分は、空くまで最長 10 分待ちます。最後に使ってから 14 日で消します。
- **切断と再起動**: 切れた転送は最初から送り直します。Host の再起動や更新の前には、転送を区切りで止めます。`Retry` で送り直せます。
- **登録し直し**: ファイルは、添付したときに登録されていた機械にだけ送り、使わせます。Child を登録し直すと、同じ機械でも以前のファイルは使えないので、添付し直してください。
- **読める範囲**: Child の turn では、付けたファイルと、同じ会話で前にその Child へ送ったファイルを、1 回の turn で 32 件まで読めます。Child の agent は利用者の権限で動くので、ほかの会話で受け取ったファイルも、ディスクの上では読めます。
- **読み取り専用**: Linux では読み取り専用にします。Windows ではならないので、agent が受け取った写しを書き換えることがあります (元のファイルには影響しません)。
- **手で消すとき**: Child をアンインストールしても残ります。Linux では先に `chmod -R u+w ~/.local/share/kotoyose-files` をしてください。

#### デスクトップアプリから直接渡す

Windows のデスクトップアプリで、同じ PC・同じ Windows ユーザーの Child で動く会話に添付すると、ファイルを Child の受け取り場へ直接コピーします。ファイルの中身は Host に送りません。

- 直接渡せないときは、自動で Host 経由に切り替わります。Child やアプリが古いとき、別の PC の Child のとき、ほかのプログラムが書き込み用に開いているファイルのときなどです。
- 上限・期限・受け取りの設定は、Host 経由のときと同じです。受け取る間は、ディスクを一時的に 2 倍使います。
- 直接渡したファイルは Host に残りません。別の機械で使うときや、送った後に失敗したときは、添付し直してください。
- 使われたかどうかは `%LOCALAPPDATA%\kotoyose-child\logs\desktop.log` で分かります。`direct file transfer started` と `copied` が並べば、アプリは直接コピーしています。断ったときは、理由と止まった所を書きます (パスとファイル名は書きません)。

#### ファイルを受け取る (Download)

Chat で作業フォルダを使う agent には、ファイルの見せ方を毎回伝えます。頼まなくても、必要な画像やファイルを返答に載せられます。

- **画像**: 返答の `![説明](file:///…)` は、その場に画像で出ます (PNG・JPEG・GIF・WebP、1 枚 20 MiB まで)。押すと拡大し、右上のアイコンで保存できます。Web 上の画像は自動では読み込まず、リンクで出します。
- **ファイル**: `file://` リンクだけの行は、`Download` のアイコンが付いた札になります。
- 表示できるのは、会話の場所 (Place) に許可したフォルダの中のファイルだけです。画面を開いたときに読むので、消したり移したりしたファイルは出ません。agent は、指定が無ければ作業フォルダの `.kotoyose/files/` に置きます。

agent が返答に書いた `file://` リンクを押すと、右パネルの File タブで開きます。`Download` を押すと、そのままの中身を保存できます (1 ファイル 2 GiB まで、テキスト以外も可)。

- 開けるのは、その場所 (place) のフォルダの中だけです。資格情報、Kotoyose の状態、Child の受け取り場などの保護された場所は、表示もダウンロードもできません。
- Child のファイルは、1 台につき同時 2 件までで、Child アプリの更新が必要です。一時停止したダウンロードも 1 件に数えます。
- ダウンロードの途中でファイルが書き換わったり、Child が切れたりすると失敗します。もう一度 `Download` を押してください。

#### 管理 API と Host の置き場

| API | 内容 |
|---|---|
| `POST /admin/files` `{name, size, place}` か `{name, size, alias}` | 受け取りを始め、`{id, name, chunk_bytes, received, machine, direct}` を返します。`place` と `alias` はどちらか 1 つだけです。`alias` はその alias が動く機械を Host が選びます。Child がつながっていない・受け取りを切っている・古いときは `422` で断ります。`direct: true` を付けると直接渡しを頼み、使えるかを応答の `direct` で返します (`false` なら、そのまま中身を送ります) |
| `PUT /admin/files/{id}/content?offset=N` | 生のバイト列を順に送ります (1 回 4 MiB まで)。位置が違えば `409` と今の `received` を返します |
| `POST /admin/files/{id}/complete` | 受け取りを終え、`{sha256, state}` を返します。Child 宛てでは `state` が `delivering` になり、転送が続きます。直接渡しのときだけ、本文に `{size, sha256}` を付けます |
| `POST /admin/files/{id}/deliver` | 失敗した Child への転送をやり直します (`202`)。直接渡しのファイルは Host に実体が無いので `409` です |
| `GET /admin/files/{id}` | `{id, name, size, state, received, delivery}` を返します。`state` は `receiving` / `delivering` / `ready` / `failed` で、`delivery` に Child への転送の進み (`sent`) と失敗の理由 (`failure`) が入ります |
| `DELETE /admin/files/{id}` | 会話に結び付いていないファイルを取り消します |

どれも管理者の認証が要り、`POST`・`PUT`・`DELETE` には CSRF のヘッダーが要ります。Host の更新の待ち合わせ中は、新しい受け取りと chunk を `503` で断ります。

- **置き場**: `~/.local/share/kotoyose/inbox/<file-id>/<name>` です。`KOTOYOSE_INBOX_DIR` で変えられます。フォルダは権限 `0700`・自分の uid のもので、symlink は使えません。
- **読み取り専用**: 受け取り終えたファイルは `0400`、そのフォルダは `0500` にします (Unix)。agent の編集や置き換えは失敗します。編集するときは作業フォルダへ写しますが、`cp` した写しも読み取り専用なので、`chmod u+w` してください。
- **置き場の持ち主**: Host は置き場に目印のファイル `.inbox-id` を作り、その id をデータベースに登録します。台帳の行は置き場ごとに分かれ、Host が渡すのも消すのも自分の置き場のファイルだけです。同じデータベースを使う複数の Host は、それぞれ別の置き場を持てます (ほかの置き場のファイルは、この Host では「もう無い」扱いです)。持ち主を確かめられないフォルダでは何も消さず、受け取りを `503` で断ります。
- **`503` が出たとき**: 応答の文に合わせて、`KOTOYOSE_INBOX_DIR` に別の空のフォルダを指定してください。

| 応答の文 (始まり) | 原因 |
|---|---|
| `Another Kotoyose Host is using the upload folder.` | 別の Host が同じフォルダを使っています。止めればそのまま使えます |
| `The upload folder is not empty and was not created by Kotoyose.` | 目印の無いフォルダに中身があります。目印は、空のフォルダにだけ作ります |
| `The upload folder belongs to a different Kotoyose database.` | 目印の id が今のデータベースに無いか、`KOTOYOSE_STORAGE=memory` の Host とそうでない Host を取り違えています。データベースを作り直した場合も、この文になります |
| `The upload folder cannot be used.` | 権限・持ち主・symlink・壊れた目印などです。理由は Host のログに出ます |
- **名前**: パスの区切り・制御文字・`"<>:|?*` を除き、末尾の `.` と空白を落とします。Windows の予約名、`.` で始まる名前、`CLAUDE.md`・`CLAUDE.local.md`・`AGENTS.md`・`GEMINI.md` には先頭に `_` を付けます。長さは UTF-16 で 100 文字かつ 255 バイトまでで、拡張子は残します。
- **上限**: 1 ファイル 2 GiB (`KOTOYOSE_FILES_MAX_BYTES`)、合計 10 GiB (`KOTOYOSE_FILES_TOTAL_BYTES`、受け取り中は宣言した大きさで数えます)、同時に 3 件 (`KOTOYOSE_FILES_MAX_UPLOADS`) です。2 分間次の chunk が来ない受け取りは、同時数に数えません。chunk の本文は、2 分間何も届かなければ `408` で打ち切ります。
- **期限**: 最後に使ってから 7 日 (`KOTOYOSE_FILES_RETENTION_DAYS`) で消します。どの会話にも結び付かないものは 24 時間で消します。未送信のキューがある会話のファイルは、期限が来ても残します。掃除は起動時と 1 時間ごとで、自分の置き場が対象です。起動時に置き場が使えなければ、初めて開けた時に行います。別の Host で会話を消した場合、実体は持ち主の Host の次の掃除で消えます。
- **再起動**: 受け取り途中のものは再開できず、起動時に消します。`KOTOYOSE_STORAGE=memory` の Host は、再起動で台帳が消えます。置き場に残った分は合計の上限に数え、保持の日数が過ぎてから消します。
- **前段のプロキシ**: 1 要求の上限は 5 MB 以上にしてください (nginx の既定の 1 MB では送れません)。

#### 添付を agent に渡す

管理 API の `POST /admin/chat/completions` と `POST /admin/chat/queue/{key}` は、本文の最上位に `files: ["<id>"]` を受けます (1 回 10 件まで)。`/v1` では無視します。途中指示 (steer) には付けられません。

- **本文**: Host が、利用者のメッセージの先頭に 1 ファイルにつき 1 つの `<attached_file name="…">` ブロックを足します。中身は入れず、`id`・絶対パス (`path`)・機械 (`machine`)・大きさ・sha256 と、成果物は `file://` のリンクで返すようにという 1 行を書きます。ブロックは履歴に残り、ファイルが期限で消えても文は残ります。
- **渡せるモデル**: pool・combo は全候補が条件を満たす必要があり、1 つでも満たさなければ `422` で断ります。

| 接続 | 扱い |
|---|---|
| `driver: openai` | 断ります (ファイルを読めないため) |
| `data_policy: no_training` (省略時) | 渡します |
| `training_allowed` で API キーか bridge の接続、この送信にフォルダ共有の同意あり | 渡します。同意した Host の turn は今までどおり作業フォルダが必須で、コマンドは使えません |
| 上の接続で同意なし、購読の `training_allowed`、`unknown` | 断ります |

Child の turn の同意は、フォルダ共有ではなくファイルだけの同意 (`attached files`) です。作業フォルダは必須でなく、使える道具も変わりません。

- **見せ方 (Host)**: agent には、会話に結び付いたファイルのフォルダ (`<inbox>/<file-id>/`) を、毎 turn、条件を満たす候補にだけ見せます (新しい順に 32 件まで。その turn に付けたものは必ず入ります)。Claude には `--add-dir` で渡し、`bwrap` で隔離する turn は同じパスに読み取り専用で mount します。同じ会話でも、条件を満たさないモデルへ替えた turn には見せません。
- **見せ方 (Child)**: その Child にあるファイルだけを、同じく 32 件まで見せます。学習されうる接続で同意が無ければ、turn を始めずに `422` で断ります。
- **委譲の子**: 親の会話のファイルを読めます。子の会話を続けて、そこからさらに委譲した孫も、親をたどって (8 代まで) 読めます。委譲の依頼には同意が無いので、子や孫の接続が `no_training` のときだけです。子の会話を直接続けた turn に見えるのは、その会話のファイルだけです。
- **Fork・Carry・rewind・続きから**: 元の会話の結び付きを、新しい会話へ写します。Child にあるファイルは、同じ Child で続けたときだけ読めます。
- **キュー**: 積む時点と送る時点の両方で判定します。同意はキューの規則 (積んだときと同じ place と作業フォルダ) に従います。まとめて送る分の添付は、会話ごとに 32 件までです。まとめて送る先が学習されうる接続のときは、ファイルを持つ項目のすべてに同意が要ります (後の項目の同意で、同意の無い項目のファイルは渡しません)。同意の無い項目があれば、その項目を消して、同意して積み直してください。送る時点で実体が無い・モデルが読めない・同意が足りないときは、送らずに保留 (`start_failed`) にし、`Send now` の応答に理由を返します。項目を消しても、ファイルは会話の削除か期限まで残りますが、一度も送っていないファイルは、後の turn の agent には見せません。
- **バックグラウンドのコマンド**: `bwrap` の中で動く `start_command` (承認の上限が Full 未満の Host の turn) からは、添付のフォルダが**見えません**。見えるのは作業フォルダだけです。agent にも turn の説明でそう伝えます。サンドボックスの無いコマンド (Full) は読めます。

### ステータスバーとコンテキスト数値

入力欄の下にあるステータスバーには、ターン数 (`turns`)、ツール呼び出し回数 (`steps`)、直近ターンの `TTFT` と生成速度 (`tok/s`)、セッション合計トークン数 (`tokens` / `cached`)、キャッシュヒット率 (`cache %` = `cache_read / (input + cache_read + cache_write)`)、コンテキスト占有率 (`◔ %`) を表示します。これらの合計は会話全体の値で、読み込み済みのターンだけでは数えません (「履歴の読み込み (v2.6)」)。

TTFT はターンの受信から最初のテキスト・思考の差分、またはツール呼び出しまでの時間です。生成速度は、出力トークン数を、モデルが実際に生成していた時間で割った値です。ツールの引数と思考を書いている時間を含み、ツールの実行中と、次の応答が始まるまでの待ち時間は含みません。Claude では子の agent の出力を除きます。生成時間が 0.5 秒以上のときだけ表示し、カーソルを合わせると時間の出どころが出ます (v2.6.1)。

| 表示 | 意味 |
| --- | --- |
| `Measured by the server` | モデルのサーバーが報告した生成時間です (llama.cpp の `timings` と、有効にした vLLM の `metrics`) |
| `Measured by Kotoyose` | Kotoyose が、応答の始まりから終わりまでを測った時間です |
| `≈` 付き (`Estimated from characters`) | トークン数が返らず、ツールも使わなかったターンです。4 文字を 1 トークンとして見積もります |
| `—`、または表示なし | 測れなかったターンです。Codex と ACP の CLI、2.6.0 までの記録、実行中のターンも含みます |

推論の内容を送らないモデルやサーバーでは、`Measured by Kotoyose` の値が実際より速く出ることがあります。

`Context` タブに **Context window unknown**（ステータスバーのツールチップに `(window unknown)`）と表示される場合、provider から現在の `context_tokens` は取得できたものの、`context_window`（上限値）が不明であることを意味します。Kotoyose は不明な上限値を推測や `0` で補完しないため、使用率と円グラフは `—` のまま表示されます。

### 入力欄 (v2.2)

入力欄は、設定を上下の行に分けて置きます (v2.5)。何を選んでも入力欄の高さは変わりません。選んだ内容は会話ごとに保存され、開き直しても復元します。

| 位置 | 部品 | 選ぶもの |
| --- | --- | --- |
| 上の行 | `フォルダ · 場所 ▾` のチップ | 作業フォルダと place を 1 つで選びます。検索、`No folder` (この会話では cwd を送りません)、最近使った (フォルダ + 場所)、場所 › フォルダの一覧、`フォルダを開く…` (パスの手入力と参照)。狭い画面では横に開かず下に積みます |
| 上の行 | alias の札、ツールセット | alias の札は alias を選んだときだけ出ます (× で外す)。ツールセットは `No toolset` か `toolsets` のどれか。入りきらないときは横にスクロールし、右端が薄くなります |
| 下の行 | `+` | 添付 |
| 下の行 | モデル + effort (例 `Opus 5.5 High ▾`) | 上に `Effort ›`、下に `Model ›`。effort はそのモデルが対応する段と `default` で、選択中が塗られます。effort が既定のときは表示名だけを出します。モデルは provider ごとに並び、最後に `Combos` と、たためる `Saved` (保存した alias。タグごと、タグ無しは `No tag`) が続きます。モデル名の横の薄い文字は、そのモデルで最後に使った effort です |
| 下の行 | 承認 (盾のアイコン) | 短い名前 (Read only / Ask all / Auto edit / Auto edit, ask / Auto / Full)。並びは 読むだけ → すべて確認 → 編集まで自動 → 編集は自動・ほかは確認 → 提供元の自動 → 全許可。`Full` のときだけ警告色です。スマホ幅では Read / Ask / Edit / Edit? / Auto / Full と表示します |
| 下の行 | コンテキストの円 | 使用率を扇形で示し、PC では `16%` のように数字も出します。80% で黄、95% で赤。押すと `Context` タブを開きます |
| 下の行 | 送信 `↑` | 実行中は、入力欄に文字があれば `Queue`、空なら停止 `■` に替わります (`aria-label` と `title` は Send / Queue / Stop)。送信キーは Chat settings の `Send message with` で選べます |

- **足りないものを足す** (v2.8): 各メニューの最後から、その場で足せます。フォルダは `+ Add a folder…` (新しいフォルダも作れます)、ツールセットは `+ New toolset`、モデルは `+ Add an AI tool` です。
- **alias を選んだとき**: チップに alias の中身 (モデル・ツールセット・場所) を出し、左下に alias 名の札が付きます。部品を変えると札は `lead (changed)` になり、その場の組み合わせとして送ります。札の × で alias を外します。
- **選択できないモデルを消す**: 選んだ place の機械にログインのない provider のモデルは一覧に出さず、`N providers need a login on <machine>` と 1 行だけ表示します。
- **古い保存データ**: 以前の Console が保存した engine 名の選択は無視し、既定のモデルに戻ります。
- **解決できない組み合わせ**: モデルの接続を外した、Child が落ちている、place の `roots` を狭めたなどで選択が成り立たないと、チップの下に理由を表示して `Send` を止めます。サーバーも同じ理由を付けた `422` を返し、黙って別の組み合わせに置き換えることはありません。
- **一時的な組み合わせ**: alias を選ばずモデル・toolset・place で組んだターンは、サーバー内の一時 alias (`adhoc:<モデル参照>/<toolset または ->/<place>`。effort を選んだときは末尾に `@<effort>`) として実行され、`config.yml` には保存されません。保存したいときは Aliases で `compose` の alias を作ります。
- **Fork & Send**: モデル (alias を選んでいる場合は alias)・place のどれかを変えて送ると、`Send` が `Fork & Send` に変わり、元の会話から直近のターンを最大 48 KiB まで引き継ぎ、新しい会話としてストリーミングで実行します。Chat の区切りを開くと、引き継いだ内容を確認できます。引き継ぎは各ターンのシステムプロンプトに追加されます。対応する作業フォルダでは最大 4 MiB の履歴を `.kotoyose/handoff/` に書き出し、Git の除外規則を `.git/info/exclude` に登録します。Child 側で履歴ファイルを作るには `handoff-file/1` に対応したバージョンが必要です。旧バージョンの Child では引き継ぎブロックがスキルより先に入り、履歴ファイルは作成されません。会話を削除すると履歴ファイルも削除されます (Child がオフラインの場合はファイルが残ります)。toolset、承認、effort、フォルダの変更では fork せず、同じ会話の次のターンから反映します。
- **effort・toolset の変更**: 会話の途中で変えても、モデル・接続・場所が同じなら、同じ会話のまま続きます (v2.7.4)。CLI の前のセッションを開けなかったときなどは、モデルが前の内容を知らないことを返答に出します。必要なことは、もう一度書いてください。
- **フォルダの範囲**: 一覧をたどれるのは place の `roots` の内側だけです。`roots` のない place では、`cwd` のほかのフォルダを選べず、一覧と作成も使えません。Child の place では、Child 側の `workspace_roots` との共通部分だけをたどれます。Child が古くてフォルダ参照に対応しないときは `Update the Child to browse folders` と表示し、パスの手入力を使います。

### 利用枠の表示 (v2.7.2)

モデル名の近くに、選んだモデルが使う接続の利用枠を出します。数字は Dashboard の Quota と同じもので、残りがいちばん少ない枠の使用率です。押すと、すべての枠と、戻る時刻が出ます。その下に、ほかの AI (サブスクの接続) の利用枠も、プロバイダーごとに並びます。同じ利用枠を使う接続は 1 つにまとめます。スマートフォンの幅では、細い棒だけを出します。選んだ接続の利用枠が分からなくても、ほかの接続の分があれば、押して見られます (v2.8)。

Child で動かす接続の利用枠は、Child に聞いて出します。接続の `Show quota on Dashboard` を切ると Dashboard からは消えますが、Chat では、その接続を選んでいる間だけ出します。Child がオフラインのときと、CLI が利用枠を返さないとき (Cursor など) は出ません。

### agent が作業している worktree の表示 (v2.7.2)

会話のフォルダがリポジトリ本体のまま、agent が自分で `.worktrees/<名前>` か `.claude/worktrees/<名前>` へ移って作業すると、入力欄の上の `Worktrees` のチップが、その worktree の名前に変わります (アイコンは緑)。コマンドの `cd` と、編集したファイルの場所から判断します。読んだだけの worktree は数えません。

これは表示だけです。次の文は、今までどおり会話のフォルダから始まります。その worktree から始めたいときは、チップを押して一覧から選びます (`Agent is working here` の行)。自分で worktree を選んだ会話では、選んだものを出し続けます。

### Claude の Artifact と `/design` を使う (v2.7.3)

Claude Design は claude.ai の Artifact の一種になりました。Kotoyose の会話からも、`/design` でデザインを作り、claude.ai の Artifact のリンクを渡して読ませることができます。既定は off です。

1. Providers で Claude Code の接続を開き、`Allow Claude artifacts and /design` を on にして保存します。
2. その接続のモデルを選んだ会話で、`/design a settings page` のように、`/design` から始まる文を送ります。

使えるのは、Host で動かす Claude Code のサブスク接続だけです (Child と API キーの接続には出ません)。claude.ai のアカウントでのログインと、有料プランが要ります。

- 公開すると、ページの中身が claude.ai のアカウントに送られます。新しいページは、共有するまで自分だけに見えます。
- 読み取りも公開も、会話の承認プリセットの「その他の道具」と同じ扱いです。`Ask` なら毎回聞き、`Allow everything` なら聞かずに行います。`Auto` では Claude Code の自動レビューが判断します。`Read only` と `Auto edit, no commands` の会話では使えません。
- Host のブラウザは開きません。返答に出るリンクから開いてください。
- Kotoyose は、Claude Code の説明に載っていない環境変数 (`CLAUDE_CODE_ARTIFACT`) で有効にしています。Claude Code の更新で使えなくなることがあります。
- on のままで 2.7.2 以前へ戻すと、設定ファイルを読めずに起動しません。戻す前に off にして保存してください。

### 5 時間枠を先に始める (v2.7.2)

サブスクの 5 時間枠は、最初の 1 通を送ったときから数え始めます。Settings › AI helpers の `Start your 5-hour limit early` で、短い文を代わりに 1 通送り、先に数え始めておけます。Host で動く Claude・Codex・Antigravity のサブスク接続が対象で、接続ごとに選びます。既定は off です。Antigravity の枠はモデルの系列 (Gemini、Claude と GPT) ごとに分かれ、選んだモデルの系列だけを始めます。Grok は週の枠だけ、Cursor は枠を読めないため、対象にしていません。

- **`Whenever it ends`**: 枠が切れたら、すぐ次の枠を始めます。
- **`Set times`**: 決めた曜日と時刻に始めます。時刻は Host の時計です。その時刻に前の枠がまだ動いていれば、何も送りません。Host が止まっていて遅れたときは、30 分以内なら送ります。
- **`Check now`**: 今の枠を見て、動いていなければ送ります。

送る前に CLI から枠を読み、動いている間は次に切れる時刻まで待ちます。週の枠を使い切っている間も送りません。失敗したときは、間隔を延ばしながら試します (時刻を決めたときは、次の時刻に試します)。送った枠が CLI の表示に出るまで少しかかるので、出るまでの 10 分は送らずに読み直します。枠を読めない接続では、送ってから 5 時間後を次の時刻とみなします。

- 1 通ごとに週の枠を少し使います。小さいモデルを選んでください。
- 送った文は、Chat の会話にも Usage にも出ません。道具は渡しません。
- サブスクの使用量の上限は、個人の普通の使い方を前提に決められています。枠を先に始めることを明記して認めた規約は見つかっていません。使う前に、契約している提供元の規約を確かめてください ([Claude Code の規約の説明](https://code.claude.com/docs/en/legal-and-compliance))。

### Rewind

Chat の過去のユーザーメッセージで **Rewind** を選ぶと、そのメッセージの直前までを引き継ぐ新しいチャットが開きます。選んだメッセージの本文は入力欄で編集できます。**Send** を押すと新しい会話が保存され、元の会話はサイドバーに残ります。古いターンが未読み込みのときは、先に残りをすべて読んでから開きます。

対応する Claude Code と Codex は CLI セッションを指定位置で分岐します。OpenAI 互換の接続では保存済みメッセージから履歴を組み立てます。モデル変更や古いセッションなどで分岐を使えない場合、指定位置より前のターンだけを引き継ぎの文脈として渡し、区切りに **carried** と表示します。Child で CLI セッションを分岐するには **rewind/1** に対応する更新が必要です。

Claude Code から取り込んだ会話 (`host:claude:<session id>`) は、次の条件がすべて揃うと、履歴をテキストで渡す代わりに元のセッションから分岐して続けます (`claude --resume <session> --fork-session`)。実行先が Host の Claude Code alias (Child と隔離実行、`data_policy` で制限された接続は対象外) で、作業フォルダが取り込んだセッションの `cwd` と同じ (alias の `cwd` か Chat のフォルダ。フォルダを選んでいないと合いません)、モデルが取り込んだターンのモデル ID と同じ (日付の付いた ID も同じ扱い)、Claude Code の transcript (`~/.claude/projects/*/<session>.jsonl`、接続が `config_dir` を持つときはその下) がこの PC にある、の 4 つです。合うときは Fork & Send のバナーが `Imported Claude Code session — sending continues it in a new conversation with its full context.` になります。元のセッションのファイルは読むだけで書き換えません。分岐を始められなかったときと、条件が 1 つでも合わないときは、従来どおりテキストで引き継ぎます。取り込み済みの会話もそのまま対象です (取り込み直しは要りません)。

分岐を保存した時点で残すターンを新しい会話に記録するので、元の会話を削除した後も履歴を参照できます。履歴の保存上限は 4 MiB です。超えた場合は新しい方からターン単位で残し、区切りに **history truncated** と表示します。OpenAI 互換の接続では、その範囲の履歴をモデルに渡します。CLI のネイティブ分岐には、CLI が持つ元のセッションを使います。最初の応答を停止した場合、次の送信で同じ位置から分岐し直します。

作業フォルダのファイル変更はそのまま残ります。

### Fork

サイドバーの会話の行を右クリックして **Fork** を選ぶと、その会話の全ターンを引き継ぐ新しいチャットが開きます。Rewind と同じ仕組みで、入力欄は空のまま始まり、**Send** を押すと新しい会話が保存されます。区切りには **Forked** と表示します。引き継ぐのは、クリックした時点で完了しているターンまでです (後から届いたターンは入る前に固定されます)。ターンの実行中は選べません。古いターンが未読み込みのときは、先に残りをすべて読んでから開きます。開いている会話を Fork したときは、入力欄の下書きと添付もそのまま残ります。

### 承認プリセットと「このセッション中は許可」

承認は 6 つの固定プリセットから選びます。各プリセットは、道具の分類ごとに許可・確認・拒否を決めます。表と Chat の選択肢は、制限の強い順に並びます。

| プリセット (`id`) | 表示名 | read | edit | execute | other | 上限 |
| --- | --- | --- | --- | --- | --- | --- |
| `read-only` | Read only | 許可 | 拒否 | 拒否 | 拒否 | read |
| `ask-all` | Ask for everything but reads | 許可 | 確認 | 確認 | 確認 | write |
| `edit-auto` | Auto edit, no commands | 許可 | 許可 | 拒否 | 拒否 | write |
| `edit-auto-ask` (既定) | Auto edit, ask for the rest | 許可 | 許可 | 確認 | 確認 | write |
| `auto` | Auto (provider reviews risky actions) | 許可 | 提供元が判断 | 提供元が判断 | 提供元が判断 | full |
| `full` | Allow everything | 許可 | 許可 | 許可 | 許可 | full |

- 分類は、`read` / `search` / `think` が read、`edit` / `write` / `delete` / `move` が edit、`execute` が execute、それ以外 (MCP、web など) が other です。
- 上限は、従来の `surface` と同じ位置で provider のサンドボックスを決めます。プリセットが確認や拒否を決めても、上限を超える権限は与えません。client の `max_surface` と `allow_full` も従来どおり上限です。
- 既定のプリセットは、選択列、toolset の `approval`、compose alias の `approval`、alias の `approval_preset` の順に、より具体的な指定が優先されます。何も指定しなければ `edit-auto-ask` です。
- **Chat の新しい会話** (v2.8): 何も選んでいなければ `auto` で始まります。危険な操作は Claude Code や Codex 自身が確かめ、必要なときだけ聞きます。`auto` を使えないモデル (API の接続など) では `edit-auto-ask` です。はじめの送信までは、モデルを変えると合わせて変わります。toolset、プロジェクト、alias に承認の指定があれば、それを使います。前からある会話の承認は変わりません。
- 承認カードの `Allow for this session` を押すと、その分類の「確認」が、このセッションの間は許可になります。拒否と上限は変わりません。許可はセッションに保存され、セッションのプリセットを変えると消えます。`Allow once` / `Reject once` は従来どおりです。
- 旧形式の alias (`approval_preset` なし) は従来どおり `surface` と `approval` で判定し、`Allow for this session` は出せません。API キー経路 (`/v1/chat/approvals/{id}`) も `allow_for_session` を受け付けません。
- Codex では、`workspace-write` の下で承認したコマンドはネットワークを使えません。ネットワークが必要な作業は `Allow everything` を選びます。
- Child のターンでも同じプリセットで動きます。Host が許可・拒否を判断し、確認が必要なものだけを Child に回すため、Child の更新は不要です。
- `start_command` (長いコマンドを裏で動かす道具) は、Bash と同じ execute として扱います。Bash の `Allow for this session` も効きますが、Full 未満の Child だけは毎回承認し、セッション許可を選べません。Child の更新も要ります (「バックグラウンドのコマンド (v2.6)」)。

### プロジェクトとサイドバー

サイドバーは会話をプロジェクトごとにまとめます。ピン留めしたプロジェクトは上の `Pinned` に出ます。`New project` で作り、各プロジェクトのメニューから `Edit`、`Pin` / `Unpin`、`Move up` / `Move down` ができます。

- プロジェクトは、名前 (英数字と `-` `_` `.`)、ラベル、place、フォルダ、既定のモデル (effort 付き)・toolset・承認を持ちます。プロジェクトを選んだ会話は、これらを初期値として使います。`Default model` は、Chat の入力欄と同じ一覧 (提供元ごとの折りたたみと検索) から選びます。
- フォルダが存在しなければ、保存時に place の `roots` の内側に作ります。`roots` の外や、`roots` のない place では保存できません。Child の place では、Child が接続中のときだけ保存できます。
- ヘッダーの `⋯` メニューの `Move to project` で、会話を別のプロジェクトへ移せます。プロジェクトを削除しても会話は消えず、プロジェクトから外れます。
- 検索欄 (`Search`) で会話を絞り込めます。横の絞り込みアイコンで `Mine` (自分で始めた会話)・`Automated` (指定した呼び出し元の会話と、取り込んだ会話のうちツールが始めたもの)・`All` を切り替えます。`Mine` 以外を選んでいる間はアイコンに点が付きます。絞り込みは Host 側で行うので、`Mine` や `Automated` でも条件に合う会話だけが新しい順に並び、`Show more` で続きを読み込みます。まだ読み込んでいない会話があるときだけ、一覧の下に `50 of 120` のように件数を表示します。`Chat settings` の振り分け候補の件数は、読み込み済みの会話ではなく全履歴から数えます。
- 一覧の上の段は、左に表示の切り替え (Console 表示 / 集中表示)、右に歯車 (`Chat settings`) です。その下に `New chat`、`New project`、`Search` が並び、Console 表示と集中表示で同じ並びです。続きは一覧の下の `Show more` で読み込みます。
- `Chat settings` では、新しいチャットの既定 alias (`Start new chats with`)、送信キー (`Send message with`)、Automated に振り分ける呼び出し元と表示名に使う JSON の項目 (`History`) を選びます。これらはブラウザごとに保存します。

プロジェクト、タグ、最近使ったフォルダ、セッションごとの選択は、選んだ保存先に保存します。`models` / `toolsets` / `places` / `pools` は `config.yml` の設定です。

### 会話のタイトルの自動生成 (v2.6)

最初の返答が終わった会話に、安いモデルで短い題を付けます。既定では動きません。Settings › AI helpers の `Name chats automatically` でモデルを選ぶと動き始めます。選ぶまでは `Needs a model` と出ます。`Limits` に、呼び出しと成功の数、最後の失敗が出ます。

- **候補の選び方**: `Model` でモデルを選びます。`+ Backup` で控えを足し、最大 3 件まで並べられます (`Remove` で削除)。モデルは一覧から選び、動かす接続はそのモデルを使えるものに自動で決まります (複数あれば選び直せます)。effort の段階があるモデルでは、effort も選べます (v2.8。`config.yml` では `settings.helper_efforts` に入ります)。一覧に無いモデルは `Other…` で名前を入れます。上から順に試し、使えない候補は飛ばします。`Limits` の `Calls per hour` で 1 時間あたりの呼び出し数を 1〜600 の範囲で決めます (既定は 60 件)。
- **使えない接続と理由**: 次の接続は選べません。`How it works` の `Why … not offered` に、接続の名前と理由が出ます。モデルには他の人が書いたかもしれない文を読ませるので、道具を完全に外せる接続だけを使います。
  - `runs on another computer`: Child で動く接続
  - `bridge connection`: bridge の接続
  - `Codex and ACP tools cannot do this`: Codex と、ACP でつなぐ道具 (Cursor、Antigravity、Grok) の接続。モデルだけを呼ぶ方法が無く、CLI が自分の道具を使えてしまうためです
  - `this kind of login cannot do this`: その driver で対応していない認証 (Claude は subscription と API key、OpenAI 互換は API key と local LLM だけ)
  - `isolation unavailable on this host`: 隔離実行が必要な接続 (`on: isolated`、または `data_policy` が `NoTraining` 以外の Claude の接続) を、隔離実行のできない Host で使おうとしている場合
- **送る内容**: 最初の依頼と返答の先頭 1,000 文字ずつを送ります。添付と委譲の通知は外し、秘密の値は伏せます。
- **data_policy**: 元の会話を実際に動かした接続より学習されうる接続には送りません。元の会話が `NoTraining` の接続で動いたなら、`NoTraining` の接続だけを候補にします。元の会話が `Unknown` の接続で動いたなら、それより緩いものはないので、どの接続にも送ります。Fork で引き継いだ会話は、元の会話も含めて最も厳しい `data_policy` に合わせます。どの候補も使えなければ、タイトルは付きません。
- **手動タイトルが優先**: 表示名は 手動 → 自動 → 表示ルール → 先頭の文 の順です。手動の名前を消すと、自動タイトルに戻ります。
- **失敗**: 失敗は 3 回まで数えます。失敗のたびに、次に完了した turn の後で再試行し、3 回目で打ち切ります。秘密の値が出力に出た場合は 1 回で止めます。429、認証エラー、残高不足、404/410 を返した接続は 5 分間候補から外します。
- **対象外**: この機能より前の会話と、取り込んだ会話には付けません。API キー (`/v1`) の会話、委譲の子の会話、子の完了で自動に始まった turn も対象外です。Child の接続で動いた Console の会話には付きます (タイトル用のモデルに Child の接続は使えません)。同時実行や 1 時間の上限で見送った会話には、後から付けません。
- **Claude の CLI**: タイトル用に呼ぶときは、道具を使わせず、会話の記録を残さず、OS の一時フォルダで動かします。作業フォルダの CLAUDE.md も追加では読みません。
- **表示**: 最初の返答の後、Console は会話の詳細を 3・8・15・30・60 秒後に読み直し、題が付いたら見出しとサイドバーの題を替えます。印は付けません。

### 部品のページ (Models / Combos / Toolsets / Places) とタグ

Console の `Models` グループに `Models`・`Combos`、`Agents` に `Toolsets`、`Machines` に `Places` のページがあります。それぞれ `config.yml` の `models`・`pools`・`toolsets`・`places` を編集します。保存はファイル全体を書き直し、コメントは残りません。

Aliases、Toolsets、MCPs、Prompts、Skills、Combos、Places では、左の一覧から項目を選び、右の編集欄で設定を変更します。左の検索欄で名前を絞り込めます。幅の狭い画面では一覧と編集欄を切り替えて表示し、編集欄の戻るリンクで一覧に戻れます。Models は専用のモデル一覧から編集画面を開きます。

Aliases、Toolsets、MCPs では、編集欄の上部に `Save` と `⋯` メニューがあり、変更があると `Unsaved` が出ます。削除は `⋯` メニューから行います。

- **Aliases**: `Tools from` の `A toolset` を選ぶと、指定した toolset の内容を `What it can use` で確認できます。`Its own list` を選ぶと、prompt、skill、MCP サーバー、委譲先を alias ごとに編集できます。
- **Models**: provider ごとにモデルを並べ、表示名・ID・出どころ (Bundled / API / Config)・place ごとに解決される接続を出します。行を開くと上書きを編集できます (label、description、既定の effort、使う effort の段、context window、cost、接続の順)。`Add model` で、接続のある provider にモデル ID を足します。`Refresh list` は API の一覧を取り直します。effort は接続の driver が持つ段階の中から選びます (claude は `low` `medium` `high` `xhigh` `max`、codex は `none` `minimal` `low` `medium` `high` `xhigh`、openai は `none` `minimal` `low` `medium` `high`。acp は段階を持ちません)。
- **Combos**: 候補を「モデル (Models の一覧から選ぶ) + effort」の並びで編集し、並べ替えます。`接続 | モデル` ごとの cooldown の表も、このページで見えます。
- **Toolsets**: `Default approval` で既定の承認プリセットを選び、`Prompts`、`Skills`、`MCP servers`、`Hands work to` の各一覧で使う項目を編集します。子からの自動再開や子の実行時間の上限は `When it hands work off` で設定します。skill の渡し方は `Advanced` の `Skills reach it as` で選びます。似たものを作るときは、`⋯` の `Duplicate` で設定とタグを写せます。元の toolset は変わりません (v2.8)。MCP、prompt、skill を改名すると、`toolsets` の参照も同じ書き込みで更新します。
- **Places**: 機械 (Host または Child)、隔離の有無、`Folders` (使えるフォルダ。`config.yml` の `roots`)、`Default folder` (フォルダを選ばないときの作業場所。`cwd`) を決めます。一覧は `Host` と Child ごとの見出しに分かれます。`Browse…` は、保存済みの `Folders` の内側だけをたどれます。最初のフォルダはパスを入力します。
  - Child の place では、`Folders` を 2 つから選びます (v2.7.4)。`Same as <child>` は Child が許可しているフォルダをそのまま使い、Child 側で変えると、次の接続で place も変わります。`Default folder` が許可から外れたときは、先頭のフォルダに移します。`Only some folders` は、その一部だけに狭めます。Child が許可していないフォルダは、どちらでも使えません。
  - v2.7.4 より前からある place は、自動では広がりません。Child の許可と違うときに案内が出るので、`Same as <child>` を押して保存します。`config.yml` の `roots` を手で書き換えた place も、Child に合わせるのをやめます。
- **タグ**: MCP、prompt、skill、toolset、alias、secret (Settings › Secrets) に自由なタグを付けられます。1 件は 1〜32 文字で、カンマと制御文字は使えません。1 項目に 16 件まで付けられ、大文字小文字を区別せず重複を除きます。タグ付きの項目がある一覧は `# タグ名` ごとにまとまります (Secrets では、項目を開いた `Tags` で付け外しします。すぐ保存され、値を入れ直す必要はありません)。複数のタグを持つ項目は該当する各グループに出て、タグのない項目は末尾の `# untagged` に出ます。タグは `config.yml` ではなくデータベースに保存するため、`config.yml` のバックアップには含まれません。`config.yml` を手で編集して alias 名を変えると、タグは付け直しになります。secret にタグを付けたまま 2.7.2 以前へ戻すと、タグの一覧と `list_agents` が使えなくなるので、戻す前に secret のタグを外してください。

### 委譲 (v2.2)

orchestrator (親) のエージェントは、別のエージェント (子) に作業を頼めます。道具は `list_agents`、`ask_agent` (待つ)、`start_agent` (待たない)、`agent_status`、`cancel_agent` です。使い方は `kotoyose-delegation` の skill にもあります。

**頼める相手**

- **名前で頼む**: 親の alias (または toolset) の `delegates` に書いた alias です。combo を使うときは、combo を指す alias を作って並べます。親自身は除きます。`delegates` から外すと、すぐ効きます。
- **組み立てて頼む**: 親に `team` (チームの枠) があると、モデル (または combo)・toolset・place の組み合わせをその場で作って頼めます。名前付きの `delegates` は、枠の制限を受けません。

**チームの枠 (`team`)**

toolset または flat な alias に書きます (`compose` の alias は toolset のものを引き継ぎます)。

```yaml
toolsets:
  lead:
    delegates: [reviewer]
    team:
      models: [claude/claude-sonnet-5-5, claude/claude-haiku-5-5, assist]
      toolsets: [coding, research]
      places: [host]
      max_approval: edit-auto-ask
```

- 各一覧は名前で書きます。`"*"` と未知の名前は検証が拒否します。
- `max_approval` の既定は `edit-auto-ask` です。組み立てる子の承認は、これと同じか、道具の分類ごとに同じか厳しい必要があります。たとえば `ask-all` の枠は `edit-auto-ask` を断り、`edit-auto-ask` の枠は `edit-auto` を通します。
- 組み立てられるのは、管理者の turn で動く親だけです。Client の turn の親と、API キーで直接つないだ呼び出しは、名前付きの相手だけを頼めます。
- Console の Toolsets で `Let it set up new children` をオンにすると、子に許可するモデル、toolset、place と承認の上限を編集できます。

- 委譲ツールの `compose.place` を省くと親の place を使います。`team.places` が空なら、親の place だけを選べます。値がある場合は、既定の place もその一覧に含まれている必要があります。
- `list_agents` の `team.places` では `default` で親の place、`usable` と `note` で Child の接続状態やフォルダの制約を確認できます。`hints` には、組み立てに使える場所がない理由や既定の place が出ます。

**モデルのコスト**

モデルの `cost` (`models:` の上書きか同梱カタログの値。1〜5) は、`list_agents` の `agents[].cost` と `team.models[].cost` に出る相対的な目安です。金額ではありません。

**モデルの得意分野 (`strengths`、2.5.2)**

`models.<参照>.strengths` に、モデルの得意分野を評点で書けます。`list_agents` が、委譲先を選ぶ材料として返します。

```yaml
models:
  claude/claude-sonnet-5-5:
    description: 実装とレビューに使う標準のモデル
    strengths:
      scores: {implementation: 4, review: 4, research: 3}
      measured_at: "2026-12-01T00:00:00Z"
      measured_by: suite:example
      samples: 20
```

| キー | 内容 |
| --- | --- |
| `scores` | 必須で、1 つ以上。カテゴリ名から 1〜5 の整数への対応。カテゴリ名は alias などと同じ名前の規則 (slug) に従う。標準は `implementation`・`review`・`research`・`ui` だが、ほかの名前も書ける |
| `measured_at` | 任意。測った日時 (RFC 3339 の形。例: `2026-12-01T00:00:00Z`)。形だけを検証する |
| `measured_by` | 任意の自由な文字列 (空は不可)。慣例は、人が書いた値なら `manual`、評価の組なら `suite:<名前>` |
| `samples` | 任意。評点の元にした問題の数 (0 以上の整数) |

- 評点は少ない問題で測った参考値です。`samples` が小さい、または `measured_at` が 90 日より古いときは、弱い根拠として読みます。90 日は読み手のための目安で、サーバーは古さで評点を捨てません。
- `strengths` を書かなくても、モデルは今までどおり動きます。
- `list_agents` では、alias のカードの `strengths` と `model_description` (そのモデルの `description`)、`team.models[]` の `strengths` に出ます。combo にはどちらも付きません。alias の `description` は alias 自身の説明のままです。
- Console の Models で、`strengths` を表示・編集できます。

**起動と組み込み**

HTTP MCP に対応していない ACP エージェントは、ホスト実行 (`place: host`) で組み込みの stdio ブリッジを通じて委譲 MCP に接続します。Child 実行では `kotoyose-child-app mcp-bridge` が Child 内の委譲リレーにつなぎます。隔離実行では HTTP MCP 対応が必要です。

alias に `delegates` か `team` があると、デタッチ実行 (Console の Chat) の turn に、サーバーが `kotoyose` という MCP を自動で足します。`mcp_refs` に書く必要はなく、`config.mcps` に `kotoyose` を定義することはできません (予約された名前です)。足さない場合は次のとおりです。

- 接続したままの `/v1/chat/completions` の turn には、`kotoyose` の MCP は付きません。エラーにはならず、通常のチャットとして動きます。
- Child の place でも、Child アプリを委譲リレー対応版に更新すれば orchestrator を使えます。委譲は既存の Child 接続を経由して Host で処理します。Child の `app.json` で `"delegation_relay": false` を設定して再接続すると無効になります。未対応または無効の場合は通常のチャットとして動きます。
- 子に渡さないので、孫への委譲はありません。
- URL は `http://127.0.0.1:<PORT>/v1/mcp` です。サーバーが `0.0.0.0`・`::`・ループバックに bind しているときは `127.0.0.1` を使います。`[::1]` だけに bind すると、この URL には届かないので、IPv4 のループバックも待ち受けてください。

**作業フォルダと 1 書き手の規則**

- 委譲に `cwd` を渡せます。相手の place の `roots` の内側に限り、`roots` の無い place は `cwd` を受け付けません。
- 書き込める子 (承認の上限が write 以上) は、そのマシンのそのフォルダを動いているあいだ独占します。同じフォルダで 2 人目の書き込める子を始めると、`Another agent that can write is already working in <cwd>.` で断られます。読み取りだけの子は、何人でも並べられます。

- `ask_agent` / `start_agent` に `worktree: true` を渡すと、書き込める子を `cwd` の Git リポジトリの `.worktrees/kotoyose-<task-id>` で動かします。ブランチは `kotoyose/<task-id>` です。作業コピーは `HEAD` から作るため、元のフォルダの未コミット変更は含まれません。
- 終了時、未コミット変更か新しいコミットがある場合は作業コピーとブランチを残します。変更がなければ両方を削除します。`ask_agent` と終了後の `agent_status` の `worktree` に、パス、ブランチ、基点、変更と削除の有無が出ます。確認やマージが済んだ作業コピーは、実行先のマシンで `git worktree remove <path>`、続いて `git branch -D <branch>` で片付けられます。Child では `worktree/1` 対応版が必要です。

- worktree はメインの作業コピーの下に作ります。`.worktrees/` が無視されていない場合、共通 Git ディレクトリの `info/exclude` (通常は `.git/info/exclude`) に `/.worktrees/` を追記します。子が追加・削除した無視対象パスも変更として扱い、作業コピーを残します。
- worktree 付きの `ask_agent` が失敗・取り消しで終わると、MCP は `isError: true` と、`status`・`error`・`worktree` を含む JSON を返します。終了処理自体に失敗した場合、`worktree.error` に理由が入り、確認できなかった `worktree.changed` は `null` になります。
- Host または Child の再起動で作成記録が失われた worktree はディスクに残ります。実行先のリポジトリで `git worktree list` と `git branch --list 'kotoyose/*'` を実行すると、残ったパスとブランチを確認できます。

**子の寿命**

- `ask_agent` (同期) の子は、親の turn の中で待ちます。親の turn が終わる、または取り消されると、子も取り消されます。
- `start_agent` (非同期) の子は、親の会話に属し、親の turn をまたいで動き続けます。どの turn の親からも、同じ会話の子を `agent_status` / `cancel_agent` で扱えます。親の turn を止めても、非同期の子は止まりません。止めるには Console のパネルか `cancel_agent` を使います。
- 親の会話を削除すると、その会話の非同期の子もすべて取り消します。
- 委譲の道具のほかに、`kotoyose` MCP には長いコマンドを裏で動かす `start_command` / `command_status` / `cancel_command` があります。詳しくは「バックグラウンドのコマンド (v2.6)」を見てください。
- 会話そのものを変える道具もあります (v2.6.1)。いずれも承認なしで動き、API キーの呼び出しと委譲された子には出しません。
  - `rename_conversation`: `title` (80 文字まで) を、手で付けた名前と同じ扱いで保存します。
  - `read_memo` / `update_memo` (v2.7): この会話のやることメモを読み書きします。詳しくは「やることメモ (v2.7)」を見てください。
  - `set_working_folder`: `path` のフォルダを、次の turn からの作業フォルダにします。Host で直接動き、承認の上限が Full の turn だけに出し、その場所で許可されたフォルダの外は断ります。turn の間に利用者が別のフォルダを選んだときは変えません。変えた後に Host を再起動すると、開いたままの画面からの送信や自動起床で、前のフォルダに戻ることがあります。
- Child のログを読む `read_child_log` もあります (v2.6.3)。Child の不具合を agent に調べさせるときに使います。
  - Child の設定画面の `Share logs with the Host` を `Allow reading` にした Child だけが読めます (既定は off。`policy.json` では `share_logs: true`)。Child アプリの更新が必要です。許した Child がつながっていないときは、道具を出しません。
  - 読めるのは Child アプリ (`child`) とデスクトップアプリ (`desktop`) のログの末尾だけです。1 回に 500 行、128 KiB までで、既定は 100 行です。
  - 既知の形の秘密の値は伏せます。フォルダのパス、Host の住所、エラーの文は含まれることがあり、会話のモデルの提供元へ送られます。
  - 利用者自身の会話だけで使え、API キーの呼び出しと委譲された子には出しません。
  - Child を 2.6.2 以前へ戻す前に、この設定を既定に戻してください (古い Child は `policy.json` の知らない項目を拒みます)。

**上限と取り消し**

- 会話ごとに、同時に動く子は 4 件、1 時間に始められる子は 60 件までです。API キーで直接つなぐ場合は、非同期の子が同時 4 件までで、1 時間あたりの上限はありません。
- 非同期の子の実行時間は、子の alias の `timeout_seconds`、なければ親の `background.timeout_minutes`、それもなければ Settings › Limits の `Longest time for one reply` (既定 60 分) までです (v2.8。それより前は、指定がなければ Settings の値によらず 60 分でした)。承認待ちの時間は数えません。上限を過ぎた子は、理由付きで取り消されます。`ask_agent` の子と親の turn は、これまでどおり alias の `timeout_seconds` に従います。
- 終わった子の結果は、メモリ上では終了から 1 時間で捨てます。そのあとも、同じ会話の `agent_status` は記録から状態と結果を返します。
- `agent_status` に `wait_seconds` (最大 45) を渡すと、子が終わるか時間が来るまで待って返します。45 秒を超えて指定しても 45 秒で返ります。子が走っていれば `running` が返るので、もう一度呼びます。
- `agent_status` / `cancel_agent` で結果を受け取っても、その turn が完了で終わるまで通知は配送済みになりません。失敗・停止・時間切れで終わると通知は残り、次の送信に添えられます。

**自動の再開**

- 非同期の子が終わる (完了・失敗・取り消し) と、Kotoyose は親の会話を自動で起こします。親が手すきならすぐ、turn の最中ならその turn のあとに 1 回の turn で始め、ほぼ同時に終わった子はまとめて渡します。
- 親には `<agent-notification>` の形で `task-id`、`agent`、`conversation-id`、`status`、結果 (`<result>`) または理由 (`<error>`) を渡します。結果は 8,000 文字で切り、続きは `agent_status` で読めると添えます。完了した子の結果は、最後に道具を使った後の本文だけです (v2.6.1)。それより前の本文を省いたときはそのことを添え、`agent_status` に `full_text: true` を渡すと全文を読めます。失敗・取り消しの通知には、それまでの本文があれば `<partial-result>` で添えます (8,000 文字まで。`agent_status` の `partial_text` も同じ長さで、続きは読めません)。ACP の子 (agy など) が、断られた道具の後で自分から止まったときは、完了ではなく失敗 (`tool_refused`) になり、`<error>` に断った道具の名前が入ります。
- 自動で起こすのは、管理者 (Console) の会話だけです。API キーで直接つないだ呼び出しには起きる親がいないので、結果は `agent_status` で読みます。
- オーナーが送信したときに渡していない通知があれば、別の turn は立てず、そのメッセージの前に通知を添えて 1 回の turn にします。パネルから止めた子は起こさず、通知を次の送信に添えます。
- オーナーの発言なしに続けて起こす回数には上限があります。上限は、選んだ toolset の `background.auto_wake`、なければ alias の `background.auto_wake`、なければ全体の既定 (Settings › Limits の `How often an agent can continue on its own`、既定 30) の順に決まり、`0` なら自動では起こしません。上限に達すると起こさず、通知は次の送信に添えます。会話に出る区切りの行で返信を促し、その turn の末尾には `Auto-wake paused after N wakes (limit M).` の注記が 1 行出ます (N は起こした回数、M は上限)。オーナーが送信すると、回数は 0 に戻ります。
- 親の turn が失敗するなどで起こせなかったときも、通知は渡さないまま残し、次の送信に添えます。理由は区切りの行に出ます。

`background` で、親の toolset (または flat な alias) ごとに調整できます。`compose` の子は toolset の値を引き継ぎます。flat な alias の `background` は YAML だけで編集します。toolset の `background` は Toolsets の編集画面に出ます。

```yaml
toolsets:
  lead:
    delegates: [reviewer]
    background:
      auto_wake: 30        # 連続で起こす回数 (0〜200)。0 で自動では起こさない。省略すると全体の既定
      timeout_minutes: 60  # 非同期の子の実行時間の上限 (1〜1440)。子の alias の timeout_seconds が優先。省略すると全体の上限
```

全体の既定は、Console の Settings › Limits の `How often an agent can continue on its own` で変えられます。0〜200 の整数を入れて `Save` を押すと、次の起床から反映されます。`Use default` で既定の 30 に戻せます。`config.yml` の `settings.auto_wake_default` に書いても同じです。

**既存の toolset の `auto_wake: 30`**: これまでに Console や YAML で保存した toolset には、`background.auto_wake: 30` が書かれていることがあります。書かれた値は全体の既定より優先されるので、その toolset は全体の既定を変えても 30 のまま動きます。全体の既定を継承させるには、Toolsets の編集画面で「Auto-wake turns」の欄を空にして保存するか、YAML の `auto_wake:` の行を消します。

**Console での見え方**

- 委譲した子は、親のチャットの中に入れ子の行で出ます。親の turn が終わったあとも、状態は更新されます。子のセッションはサイドバーには出ず、親の行から開きます。子の本文と道具の出力は親には写りません。
- チャットの右に開閉できる Background tasks パネルがあり、`Agents` の見出しの下に、その会話で動いている子と、親に渡していない終わった子を出します。裏のコマンドは、同じパネルの `Commands` の見出しの下に出ます (「バックグラウンドのコマンド (v2.6)」)。動いている子は経過時間と状態を出し、行の右端の `■` で止められます。子の名前を押すと、その子の会話を開きます。ヘッダーのボタンに動いている子の数が出て、承認待ちがあるとパネルが自動で開きます。幅の狭い画面では上に重なる引き出しになります。
- サイドバーでは、裏で子が動いている会話のタイトルの左に、印と人数が付きます (10 以上は `9+`)。
- 自動で始まった turn は、吹き出しではなく区切りの行で始まります。Monitor (Executions / Usage / ダッシュボード) では `Auto` の印が付きます。
- 子の承認は、親の turn が動いていれば親のチャットで答えます。親が手すきのときは Background tasks パネルで答えます。承認カードの題は `writer: Bash` のように子の名前で始まります。 判断役が有効なときは、先に判断役と親が答えることがあります (「委譲の子の承認を段階で判断する (v2.6)」)。
- 親が使う委譲の道具 7 つ (`list_agents`・`ask_agent`・`start_agent`・`agent_status`・`cancel_agent` の 5 つと、承認に答える `list_pending_approvals`・`answer_approval`。`kotoyose` MCP) は、親の承認プリセットに関係なく確認なしで使えます。コマンドの道具のうち `start_command` は含まれず、Bash と同じ承認が要ります。`command_status` と `cancel_command` は別の扱いで、承認なしです (「バックグラウンドのコマンド」)。子の実行は委譲先・枠・上限と、子の側の承認で守ります。承認への答えの道具と、子の承認を段階で判断する仕組みは「委譲の子の承認を段階で判断する (v2.6)」を見てください。
- 組み立てた子の行にある `Save as alias` で、その組み合わせを Aliases の編集に引き継ぎ、alias として保存できます。MCP の道具は設定を書きません。

**再起動したとき**

- Host が再起動すると、動いていた子は理由付き (Host の再起動) で取り消された扱いになります。起動のあと、親に渡していない非同期の子の記録 (7 日以内) があれば、会話ごとに 1 回、親を自動で起こします。同時に起こす会話は 4 件までで、連続の回数にも数えます。
- 親が Child のマシンで動く会話は、Child の再接続を最長 10 分待ちます。過ぎたら起こさず、通知は次の送信に添えます。
- 止まった子の続きは、親が `conversation_id` を渡して頼み直せます。v2.4 より前の子の記録では起こしません。

**Claude Code から使う**

Client API キー (`kys_`) で、Claude Code などの外部のエージェントから `/v1/mcp` に直接つなげます。

```sh
claude mcp add --transport http kotoyose http://<host>:<port>/v1/mcp --header "Authorization: Bearer kys_…"
```

この場合に呼べるのは、Client の `aliases` で許可された名前付きの alias だけです。チームの枠と組み立て (`compose`) はなく、`list_agents` に `team` は付きません。管理セッションと管理の Basic 認証では、この入口を呼べません。

### 委譲の子の承認を段階で判断する (v2.6)

委譲した子が「聞く」道具を使おうとすると、これまでは毎回あなたに承認カードが出ました。長い委譲では手間が増えるので、安いモデルの判断役と親の agent に先に意見を聞き、決まらなかったものだけをあなたに回せます。既定では動きません。

**段**

承認の要求は、上から順に次の段を通ります。決まった段で止まります。

1. **preset の規則**: 子の承認 preset が、道具の分類ごとに許可・確認・拒否を決めます。確認でないものは、ここで決まります。
2. **判断役**: 安いモデルが、1 回の呼び出しで allow・deny・unsure のどれかを返します。
3. **親の agent**: 判断役が決めなかった要求を、親に聞きます。
4. **あなた**: ここまでで決まらなかった要求は、これまでどおり承認カードに出ます。

**動く条件**

- `settings.approval_judge` の候補が空でなく、`enabled` であること。候補が空か無効なら、段 ②・③ は飛ばして、すべてあなたに回ります。
- 対象は、委譲の `compose` で組み立てた子だけです。Child の子 (別マシンで動く子)、旧形式の alias の子、名前付きの委譲先 (`delegates`) は対象外で、承認は今までどおりあなたに届きます。

**上限の規則**

- 判断役と親が allow できるのは、team limit (`team.max_approval`) の同じ分類が Allow のときだけです。上限が Deny の分類は、判断役にも親にも聞かず、すぐ断ります。上限が Ask の分類は、判断役が allow と答えても採らず、次の段へ進みます。deny はいつでも採ります。
- allow が採られず次の段へ進むのは、次のときです。
  - 入力が不完全なとき (入力を切り詰めた、秘密の伏せで中身が変わった、入力が取れない)
  - 追加の権限を求めているとき (たとえば Codex の `additionalPermissions` や `grantRoot`、ACP で `kind` が `execute` でないのに命令があるとき)
- 判断役と親の allow は 1 回の呼び出しだけに効き、`Allow for this session` にはなりません。

**判断役 (段 ②)**

- 失敗、遅い、1 時間の予算切れ、同時数切れは、どれも断らず許さず、次の段へ進みます。判断役の 1 回の呼び出しは 12 秒、候補の移動ややり直しを含む全体は 25 秒までです。遅れが 2 回続くと、2 分間は判断役を呼ばずに次の段へ進みます。1 つの子の 1 turn で判断役を使えるのは 20 回までで、超えた分は次の段へ進みます。
- 同時に動かす判断は Host 全体で 4 件までです。`Judge calls per hour` (1〜1200、既定 120。やり直しも 1 件に数えます) が使い切られたときも、次の段へ進みます。
- 子の turn の時間 (`timeout_seconds`) には、判断役と親を待った時間を数えません。ただし助言の待ちは、1 turn の合計で 10 分までです。超えたあとの要求は、判断役を呼ばずにあなたに回ります。
- **送る内容**: 道具の名前、分類、入力、子が最初に受け取った依頼を、秘密の値を伏せたうえで送ります。入力は 3,000 文字、依頼は 1,000 文字までに切ります。中身は判断の材料として扱わせ、そこに書かれた指示には従わせません。
- **`data_policy`**: 子の turn の接続より学習されうる接続の判断役には、子の入力を送りません。使える候補が無ければ、判断役は動きません。
- **選べない接続**: 会話のタイトルの自動生成と同じです。Child で動く接続、bridge の接続、Codex と ACP の接続などは候補にできません (理由は Console の候補に出ます)。
- **共有の注意**: 判断役の接続を子の接続と共有すると、子の利用で鍵や rate limit を使い切り、判断役が使えなくなって Pass (次の段へ) になることがあります。判断役には、子とは別の接続を使うのが無難です。

**親の agent (段 ③)**

- 判断役が決めなかった要求だけを、親に聞きます。親の会話へ `<approval-request>` の通知を積み、寝ている親を起こします。通知には `request-id`、子の名前、分類、道具の名前と入力 (伏せ済み)、判断役の答え、allow できるか、残り秒数が入ります。
- 親は、次の 2 つの道具で答えます (どちらも `kotoyose` MCP)。
  - `list_pending_approvals`: 答えを待っている要求の一覧を返します。
  - `answer_approval`: `request_id`、`decision` (`allow` か `deny`)、`reason` (600 文字まで) で 1 件に答えます。最初の答えだけが有効です。allow が採れない要求への allow は断られ、deny はいつでも通ります。わからないときは答えずに待つと、窓が切れてあなたに回ります。
  - 答えられるのは、その通知を受け取った turn だけです。別の turn、窓が切れたあと、すでに答えたあとの要求には答えられません。
  - 2 つの道具は、判断役が動いていて、親の窓が 0 でないときだけ並びます。API キーで直接つないだ呼び出しには並びません。
- **聞かずにあなたに回す場合**:
  - 親が turn の最中のとき。待たずに回します。
  - 親が allow できない要求のとき (team limit が Ask、入力が不完全、追加の権限)。断りだけのために親を起こしません。
  - 自動起床の上限に余裕が無いとき。起床の最後の 1 回は、子の完了通知のために残します。
  - 親の接続が道具の中身を受け取れないとき (`data_policy` が学習されうる接続)。親には判断の材料が無いからです。親が Console で選んだモデル・compose・combo のときも、通常の turn と同じ解決で接続を求め、候補のどれか 1 つでも学習されうる接続なら聞きません。
  - 自動起床が保留中のとき (親の直前の起床 turn が失敗し、次にあなたが送信するまで保留されています)。
  - 親が Console の会話でないとき (API キーの呼び出しなど)。
  - 判断役が回数の上限か遮断のために動かなかったとき。
- **回数**: 1 つの子の 1 turn で聞けるのは 5 回までです。親が 1 度でも応じなかった (窓が切れた、答えずに終わった、起こせなかった) ときは、その turn の残りは聞きません。
- **窓**: 親が答える時間は `Parent window (seconds)` (`settings.approval_judge.parent_window_seconds`) で決めます。既定は 90 秒で、0 (親に聞かない) か 30〜300 を指定できます。窓の間、承認カードは出ません。窓の時間は、助言の待ちの 10 分に数えません。

**断った理由**

- 断った理由 (判断役または親が書いた文。秘密の値は伏せ済み) は、Claude の子にだけ返ります。ACP の子と Codex の子には、理由なしで断ります。
- あなたに回ったときは、承認カードに `Judge:` と `Parent:` の注記が付きます。これは意見で、決めるのはあなたです。

**記録**

- 判断は `approval_decisions` に残します (30 日、最大 1 万行、伏せ済み)。1 件ごとに、段 (`rule` / `judge` / `parent` / `user`)、結果 (`allow` / `deny` / `pass`)、分類、理由、判断役の接続とモデル、所要時間が入ります。あなたが答えた結果 (`user`) も残ります。
- `GET /admin/approval-decisions?conversation=&task=&limit=` で、新しい順に読めます (`limit` の既定は 100、上限 500)。

**設定**

Settings › AI helpers の `Let AI answer permission requests` で設定します。

| 項目 | 内容 |
| --- | --- |
| スイッチ | 判断役を使うか (既定は on。ただしモデルを選ぶまで何も判断せず、`Needs a model` と出ます) |
| `Calls per hour` | 1〜1200、既定 120 |
| `Wait for the parent agent (seconds)` | 0 か 30〜300、既定 90 |
| `Model` と `+ Backup` | 接続とモデルを最大 3 件、上から順に試します |

`Limits` に、呼び出しと成功の数、最後の失敗が出ます。`config.yml` では次のように書けます。API は `GET` / `PUT /admin/settings/approval-judge` です。

```yaml
settings:
  approval_judge:
    enabled: true
    max_per_hour: 120
    parent_window_seconds: 90
    candidates:
      - {connection: claude-api, model: claude-haiku-4-5}
```

Console では、次の 2 か所に結果が出ます。

- 承認カード: `Judge:` と `Parent:` の注記 (判断役や親が決められなかった理由)
- Background tasks パネル: 子の行に、直近 3 件の判断の履歴

### バックグラウンドのコマンド (v2.6)

ビルドや試験のような長いコマンドを、turn から切り離して動かせます。`kotoyose` MCP の道具で始めると、agent は待たずに turn を終えられ、コマンドが終わると Kotoyose がその会話を自動で起こします。provider 自身の `run_in_background` は、turn の終わりに CLI を閉じるので turn をまたいで残らず、開いたままにすると turn の上限時間と資源を使い続けます。長いコマンドは `start_command` を使い、`sleep` で待たないでください (`list_agents` の案内にもこの旨が入ります)。

`start_command` を使える Claude の会話では、Claude 自身の裏実行 (`Bash` と `Agent` の `run_in_background`) を止め、`start_command` と `command_status` を最初から見せます。`Bash` は制限時間 (既定 2 分、最大 10 分) を超えると裏へ移らず、そこで止まって失敗します。`Monitor` と `Workflow` は対象外です。`start_command` を使えない会話 (隔離が要るのに `bwrap` が無い Host を含む) と、この指定を知らない古い Child では、Claude 自身の裏実行がそのまま残ります。

**道具**

| 道具 | 内容 |
| --- | --- |
| `start_command` | `command` (必須)、`cwd`、`label` (80 文字まで)、`timeout_minutes` を受け取り、`command_id` をすぐ返します。`cwd` は会話の作業フォルダの内側に限り、省略すると作業フォルダです。`timeout_minutes` の既定は 60、上限は 1440 (24 時間) です。命令は 32 KiB までです |
| `command_status` | `command_id` の状態を返します。`status` は `running` / `exited` / `killed` / `timeout` / `lost`。あわせて `exit_code`、出力の末尾 (`output_tail`、`tail_bytes` で指定、既定 8 KiB・上限 32 KiB)、出力の合計、先頭を捨てたかどうか (`truncated`) を返します。`command_id` を省くと、その会話のコマンドの一覧です。`wait_seconds` (最大 45) で終わるまで待てます |
| `cancel_command` | 動いているコマンドを止めます。`command_status` と `cancel_command` は、その会話で始めたコマンドだけを扱います |

- 命令は `sh -c` で動きます (Windows の Host と Child は PowerShell)。stdin は無く、端末もありません。標準出力と標準エラー出力は 1 本にまとめます。環境変数は最小限に絞り、Kotoyose の秘密の値は渡しません。出力に出た秘密の値は伏せます。
- `start_command` は、承認の preset が実行を認めていて、確認を取れる driver の会話にだけ出ます。`Read only` と `Auto edit, no commands` では出ません。Child の会話は、その Child が今つながっていて、この機能に対応し、許しているときだけ出ます。`command_status` と `cancel_command` は、前に始めたコマンドを確かめて止められるよう、これらの会話にも出ます。**codex の会話には 3 つとも出しません。**
- 会話に結び付けた道具で、API キーで直接つないだ呼び出し (`/v1/mcp`) には出しません。

**承認**

- `start_command` は **execute 扱い**で、Bash と同じ承認を取ります。`command_status` と `cancel_command` は承認なしで使えます (自分の会話のコマンドだけだからです)。`list_agents` などの委譲の道具の 7 つとは違い、`start_command` は承認が省かれません。
- 承認カードの題に、**命令 (200 文字まで・秘密の値は伏せる) と cwd** が出ます。承認は、その命令と cwd に対してだけ有効で、承認したものと違う命令や cwd では動きません。
- `Allow for this session` を押すと、Bash の許可と同じ「execute」の許可なので、同じ会話の `start_command` にも効きます。ただし Full 未満の Child では毎回承認し、セッション許可は選べません (下の「Child で動かす」)。
- 承認の preset が実行を毎回確認しない (許可するか、provider 自身の審査に任せる) 会話で、Full 未満の Child に動かそうとすると、道具が断ります。

**どこで動くか**

- 親の turn と同じ場所で動きます。作業フォルダの内側で、プロセスグループごと起動し、終わったときや取り消したときはグループごと止めます。
- Linux の Host では、別のプロセスグループへ移って残ったプロセスも、コマンドが終わったときに止めます (v2.6.1)。Linux の Child でも同じです (v2.6.3、Child アプリの更新が必要)。コマンドの中で常駐させた tmux のサーバーなども止まります。環境変数を消して起動したプロセスは残ることがあります。
- **Host で承認の上限が Full 未満のとき**は、`bwrap` の隔離の中で動きます。`bwrap` が無い Host では断ります。
- **Host の Full** では隔離しません。コマンドが自分で切り離したプロセス (`setsid` やデーモン) は、Kotoyose では止められません。そうしたものを残したくないときは、Full を使わないでください。
- Child で動かす場合は、下の「Child で動かす」を見てください。

**上限**

| 項目 | 上限 |
| --- | --- |
| 同時に動く数 | Host 全体で 16、持ち主ごとに 8、会話ごとに 4、Child ごとに 8 |
| 実行時間 | 既定 60 分、最大 24 時間。過ぎると `timeout` で止めます |
| 出力 | 1 本ごとに 8 MiB まで保存します。超えたら先頭から捨て、`truncated` になります |
| 保持 | 終わったあとの状態と出力を 24 時間残します。1 会話の保存済みの出力は合計 64 MiB、Host 全体は 256 MiB までで、超えたら古いものから消します |

上限を超えて始めようとすると、道具がその理由を返して断ります。

**通知と自動の起床**

- コマンドが自分で終わる (`exited`) か時間切れ (`timeout`) になると、委譲の子の完了と同じ仕組みで親の会話を起こします。`killed` と、Child の切断による `lost` は、その場では通知を積むだけで会話は起こしません (次の送信に添えます)。Host の再起動による `lost` は、起動後に会話を起こします (v2.7.1。下の「再起動と更新のとき」)。親には `<command-notification>` の形で、`command-id`、`label`、`status`、`exit-code`、出力の末尾 (2,000 文字まで) を渡します。全文は `command_status` で読めます。
- 起こすのは管理者 (Console) の会話だけです。起こす回数は、委譲の自動の起床と同じ連続の上限 (`How often an agent can continue on its own`) に数えます。上限に達したときや、親の turn が起こせなかったときは、通知を次の送信に添えます。
- 終わったコマンドの結果を、同じ会話の `command_status` で読んだ (または `cancel_command` で止めた) ときは、その結果を通知として重ねて渡しません。
- **利用者が Console から止めたもの**、または **`cancel_command` が 10 秒で終わらなかったもの**は、あとから `killed` の通知が届きます。このとき会話は起こさず、通知は次の送信に添えます (止めた旨は通知に書かれます)。
- データポリシーで制限された接続 (学習されうる接続など) の会話への通知には、出力の末尾を入れません。状態と終了コードだけを渡します。

**Console での表示**

- 右パネルの Background tasks の `Commands` に、動いているコマンドと、終わって 10 分以内の行 (3 件まで) が、新しい順に出ます。ラベル・状態・経過時間を表示し、動いている行は右端の `■` で止められます。命令の全文と出力、cwd は出しません。
- Console から止めると、次の送信で agent に「利用者が止めた。頼まれない限り再実行しない」と伝わります。止めても会話は起こしません。

**再起動と更新のとき**

- Host の通常の更新は、動いているコマンドが終わるのを待ちます。待っている間、新しいコマンドは断ります。割り込みの更新 (すぐ止める更新) と再起動では、動いているコマンドは止まり、`lost` になります。
- Host が起動すると、前の Host で `running` のままだった記録を `lost` に直します。**再起動で `lost` になった通知には出力が付きません** (Child が切れた場合や、割り込みの更新で止めた場合は、そこまでの出力と理由が付きます)。 リーダーが死んだプロセスグループは、再起動の後始末で止められません。残ったプロセスが無いか、必要に応じて確かめてください。
- Host の起動後、まだ親に渡っていないコマンドの終わり (`exited`・`timeout`・`lost`) があれば、会話ごとに 1 回、親を自動で起こします (v2.7.2)。コマンドは自動では動かし直しません。途中まで進んだ処理を二重に動かさないよう、agent が状態を確かめてから決めます。
  - 終わってから 1 時間を過ぎたものと、止めたもの (`killed`) では起こしません。次の送信に添えます。連続の回数の上限 (`How often an agent can continue on its own`) にも数えます。
  - 止まった turn も再開する会話では、その turn に通知を載せるので、二重には起こしません。
- 会話を削除すると、その会話のコマンドを止め、記録と出力も消します。

**出力の置き場所**

出力は `~/.local/share/kotoyose/commands` に置きます。`KOTOYOSE_COMMANDS_DIR` で変えられます。このフォルダは権限 `0700`、自分の uid のもので、symlink は使えません。条件を満たさないと、コマンドは始まりません。Host ごとにロックを取り、別の Host と取り違えないようにします。

**Windows の Host で動かす**

- Windows には **sandbox がありません**。承認の上限が Full 未満の会話では、Child と同じく**毎回承認**します。承認カードに `no sandbox` と出ます。Bash の「この会話では許可」は通りません。
- `isolated` の場所と接続は使えません。Console の選択肢にも出ません。`Data policy` が `no_training` でない接続は、CLI を隔離して動かす決まりなので、Windows の Host では動きません (OpenAI 互換の接続は動きます)。
- 出力は `%LOCALAPPDATA%\kotoyose\commands` に置きます。Host が終わると、動いているコマンドも、そこから起動したものも止まります。

**Child で動かす**

- Child の会話でも使えます。**Child アプリの更新が必要です** (Host とは `commands/1` で話します)。
- Child には **sandbox がありません**。承認カードに `on Child X, no sandbox` と出ます。そのため、承認の上限が Full 未満の Child では、**毎回承認**します。Bash の「この会話では許可」は通りません。セッション許可も選べません。上限が Full なら、ほかの場所と同じです。
- Windows の Child は PowerShell で動かします。命令はおよそ 11,000 文字までです (長いものは、スクリプトファイルに置いて呼び出してください)。OEM のコードページで出力するコマンドは、文字化けすることがあります。UNC のフォルダは cwd に使えません。
- 設定は Child の `policy.json` の `background_commands` です (Child の設定画面の `Background commands (no sandbox)` でも変えられます)。指定が無いときは、Claude・Antigravity・Cursor・Grok のどれかを許しているときだけ on です。`false` にするとこの Child では動かしません。Child を 2.5.9 へ戻す前に、`Background commands` を `Default` に戻すか、`policy.json` の `background_commands` を消してください (2.5.9 の Child は `policy.json` の知らない項目を拒むため、残したままだと Host に接続できません)。
- 長いコマンドが動いている間に、Child の設定の反映や更新が来ると、30 秒待ってから、そのコマンドを止めます (理由付きの `lost`)。Child が切れたときも `lost` です。
- 出力は、最初に 256 KiB まで、そのあとは Child 全体で 1 秒あたり 512 KiB まで送ります。送信待ちの上限を超えた分は捨てます (turn を巻き添えにしないためです)。捨てた分も出力の合計に数え、`truncated` にします。

### 2.1 へ戻すとき (ロールバック)

`models`、`toolsets`、`places`、`compose` の alias、alias の `approval_preset` のいずれかを含む `config.yml` は、2.1.x では未知のキーとして拒否され、起動できません。

- 2.2 の Console や管理 API がこれらを初めて書き込むとき、書き込み前の `config.yml` を `config.yml.v2.1.bak` (同じディレクトリ、権限 `0600`) へ一度だけ複製します。すでに `config.yml.v2.1.bak` があるとき、またはディスク上の `config.yml` がすでに部品を使っているときは、複製しません。
- ロールバックでは、2.1.x を止めて `config.yml.v2.1.bak` を `config.yml` に戻し、2.1.x を起動します。退避後に行った設定変更 (alias の追加や編集を含む) は戻りません。
- `config.yml` を手で編集して部品を足した場合、退避は作られません。先に自分で複製してください。
- 添付ファイルの置き場 (`~/.local/share/kotoyose/inbox/`、2.6 以降) は、古い版では掃除されません。要らなければ手で消せます (中のフォルダは読み取り専用なので、先に `chmod -R u+w` してください)。
- データベースの変更は追加だけなので、そのまま 2.1.x を使えます。T1 の変更に伴う `interactions.provider` の SQL は、変更履歴の「アップグレード / ロールバック時の注意」を参照してください。

## Provider と quota

Rust driver は `claude`、`codex`、`acp`、`openai` の 4 種です。
ログインは実行先の公式 CLI の手順で行います。
ログインの期限切れでターンが拒否されると、その接続はターンが成功するか再ログインするまでログインが必要と表示されます。

| Provider | Host / Child の probe |
| --- | --- |
| Claude | Pure Rust quota probe |
| Codex | Pure Rust quota probe |
| Grok Build | Pure Rust quota probe |
| Antigravity | Pure Rust quota probe |
| Cursor | status probe (利用枠の測定ではない) |

Child probe は mTLS 経由です。
取得できる情報は CLI の版、ログイン状態、対応操作によって異なります。
不明な利用枠を推定しないでください。
追加方法は [provider ガイド](adding-a-provider.md) を参照してください。

## Windows / Linux Child

Child の設定画面の Providers から Claude、Codex、Grok、Cursor、Antigravity にログインできます。
対象の CLI をインストールし、Log in を選んで画面の案内に従ってください。
Windows では Antigravity のログインを疑似コンソール (ConPTY) で実行します。
画面でログインに失敗した場合や、CLI が画面からのログインに対応しない場合は、端末で実行するコマンドを表示します。

`kotoyose-child-app` は Pure Rust の子機です。
Windows では、Host と共通の `Kotoyose-Setup-<版>.exe` で `ほかのマシンの Kotoyose に、この PC をつなぐ (Child)` を選びます (v2.7 までの `KotoyoseChild-Setup-<版>.exe`)。約 34 MB です。
Host に `KOTOYOSE_CHILD_PORT=8443` を設定すると、`:8443` の mTLS WebSocket リスナーが有効になります。
必要に応じて `KOTOYOSE_CHILD_BIND` で bind 先を制限します。
Console から登録し、Child 側で provider、workspace、実行権限を承認します。

Console の `Enroll a child` で登録コードを発行します。住所欄を空にすると、コードには `KOTOYOSE_CHILD_ADDRESS` があればその値、なければ Console を開いている URL のホスト名に `KOTOYOSE_CHILD_PORT` (既定 8443) を付けた住所が入ります。この既定の住所は発行前に住所欄の入力例として表示され、発行後は `Child connects to:` に、コードへ入った住所が表示されます。
Linux の機械には、`Copy Linux install command` でコピーした 1 行を貼るだけで、導入と登録がまとめて終わります (v2.7.2)。`sudo` は使いません。Child はユーザーの systemd サービスとして動きます。
Host の Child 用ポートが無効 (`KOTOYOSE_CHILD_PORT` が未設定) のときは、その旨のヒントが出ます。設定ファイルを持つ Host (Windows) では、`Turn on and restart` を押すと、空いているポートを選んで有効にし、再起動します (v2.8)。
住所が `localhost`、`127.0.0.0/8`、`::1` のときは、別のマシンの Child から届かないという警告が出ます。`KOTOYOSE_CHILD_ADDRESS` を Host に設定するか、住所欄に Child から届く住所 (例: `192.168.1.10:8443`) を入力してください。
登録コードは既定で `kyc1.eyJo…Xk3Q` のように省略表示されます。`Show code` で全文を表示し、`Copy code` でコード、`Copy command` で Child 側でそのまま実行できる `kotoyose-child-app enroll <code> --name <name>` をコピーできます。コードは単回使用で、有効期限は 5 分です。
住所は `名前:ポート` の形です (例: `my-host.example.ts.net:8443`)。Console の URL (`https://…`) を貼ると、この形に直してコードへ入れます。ポートは `KOTOYOSE_CHILD_PORT` (既定 8443) になり、URL に 80・443・Console のポート以外の番号を書いたときは、その番号を使います。直せない住所では、コードを発行せずに理由を表示します。Child の回線は初めから TLS で暗号化し、Host と Child が互いの証明書を確かめるので、HTTPS を別に用意する必要はありません。
Console を HTTPS で開くためのリバースプロキシ (`tailscale serve`、Caddy、Cloudflare Tunnel の HTTP など) の URL は、Child には使えません。プロキシが TLS をほどくと Host の証明書が Child に届かず、`host certificate fingerprint mismatch` などで断られます。Child は `KOTOYOSE_CHILD_PORT` (8443) へ直接つなぎます。間に置けるのは、TLS をほどかずに TCP のまま流す中継だけです。
Child が Host に接続できないときは、エラーに接続先 (`<host>:<port>`) が入ります。`connection refused` は Host の Child 用ポート (`KOTOYOSE_CHILD_PORT`、既定 8443) と住所のポートを照合し、`connection timed out` はファイアウォールと経路を確認してください。
Host の alias 設定だけで子機ポリシーは拡張できません。

### Host から Child を更新する (Child アプリの更新が必要)

Machines › Children で、つながっている Child のアプリを新しい版へ更新できます。`Update to v…` は 1 台、`Update all` は更新できる Child 全部です。

- 先に、それぞれの Child の設定の Updates で `Let the Host update this app` を `Allow` にして保存します。既定は off で、Host 側からは変えられません。Host の管理画面に入れる人が、そのマシンの Child アプリを更新できるようになります。
- 2.6 以前の Child はこの機能を知らないので、`This child app is too old to update from here.` と出ます。一度だけ、そのマシンで更新してください。
- 入るのは、Host の `Child updates` に公開されているパッケージだけです。Child は受け取ったものを照合し、動いている作業が終わるのを待ってから入れ替えて再起動します。作業には割り込みません。
- 入れ替える前に許可を off に戻すと、更新を中止します。
- 途中で Host を再起動したり接続が切れたりすると、入れ替えに入る前の更新は中止になります。つながり直してから、もう一度押してください。
- Windows の Child では、更新の後に、そのマシンで設定画面が開きます。

接続フォームの Machine で Child を選ぶと、Config directory と Home directory の Browse… は Child ユーザーのホームからフォルダを表示します。
無効にするには、Child の `app.json` に `"home_folder_browse": false` を設定してください。

`Operation::Turn`、`Operation::Status`、`Operation::Quota`、`Operation::SessionCollect` に対応します。
自動更新には `app-update/1` を使います。
会話収集は子機の `session_import_sources` の明示許可が必要で、送信前に secret と思考内容を除去します。Cursor エディタの会話は、`cursor` とは別に `cursor-editor` (または `all`) を許可したときだけ収集します。

### 接続の自動作成

Child の Providers で `Run turns here` を入れると、Host がその CLI の接続を自動で作ります。Host の設定を手で書く必要はありません。
作る接続は `on: child:<名前>` の subscription 接続で、名前は `<prefix>-child-<名前>` です (例: `claude-child-win`)。prefix は Claude が `claude`、Codex が `codex`、Antigravity が `agy`、Cursor が `cursor`、Grok が `grok` です。同じ名前があれば `-2` のように番号を付けます。

- 作るのは、Child がその CLI を報告していて、同じ Child・同じ driver・同じ provider の接続がまだ無いときです。Host に同じ provider の subscription 接続があれば、`data_policy` と `show_quota` をそこから写します。無ければ既定の `no_training` になります。
- Child の place がまだ無く、Child に workspace があれば、同じ名前の place も作ります。
- 自動作成は Child が Host に接続したときに行います。ON / OFF は Settings › General の `Set up new machines automatically` で切り替えます (既定は ON)。OFF の間は作りません。ON にすると、接続中の Child にすぐ適用されます。
- 手で消した接続は、`Recreate` を押すまで作り直しません。手で編集した接続は、自動で書き換えも消しもしません。
- Child から CLI が 2 回続けて報告されなかったときだけ、手で編集していない自動作成の接続を外します。alias や pool から参照されている接続は残し、理由を `Auto setup` に出します。
- Machines › Children で Child を開くと、`Auto setup` に自動で作った接続と place、残した理由、手で消したものが出ます。`Recreate` は、手で消したものを戻すボタンです (自動作成が ON で、Child が失効していないときだけ出ます)。

### モデル一覧 (Child アプリの更新が必要)

Host は Child の CLI から、Host と同じ方法でモデル一覧を取ります。Child が接続したときに取得し、Providers の接続の詳細にある `Check now` で取り直せます。Child が切れても、取得済みの一覧は残ります。

接続の `Model list` の行には、結果が次のように出ます。

- 取得できたとき: `3 models, fetched …`
- CLI を起動できなかったとき: `failed: CLI could not be started`
- 時間切れ・失敗・空の一覧だったとき: `failed: CLI did not report its models`
- Child からの応答が 25 秒以内に届かなかったとき: `failed: CLI timed out listing models`
- Child のポリシーでその CLI が無効なとき: `not queried: disabled by the Child's policy`
- Child が接続していないとき: `not queried: Child offline`
- Child アプリが古く、一覧に対応していないとき: `not queried: Child app does not list models`

失敗や未取得のときも、前回の一覧があれば件数と時刻を `last list` として後ろに付けます。

### Host の MCP を Child の turn で使う (Child アプリの更新が必要)

Host に登録した HTTP MCP は、Child に登録し直さなくても、その Child の turn で使えます。MCP は Host の機械で動き、秘密の値は Host から出ません。
対象は HTTP MCP だけです。stdio と旧 SSE の MCP は中継できず、その alias を使う turn はエラーになります。

- 使うには、Child の `MCP servers` 画面で MCP ごとに `Approve this version` を押します。承認した MCP には `Runs on the host` と表示されます。取り消すには `Revoke approval` を押します。
- 承認をまとめて済ませるなら、Settings › Connection の `Approve host MCPs automatically` をオンにします。enroll 画面の `Approve host MCPs automatically` のチェックでも同じ設定を選べます。
- 自動許可は、オンにしたときの Host にだけ効きます。別の Host に登録し直すと、表示は OFF に戻ります。
- 承認の取り消しは、次の turn から効きます。
- MCP の名前、接続先のスキーム・ホスト・ポート、ヘッダーの名前が変わると、承認し直しが要ります。パスやヘッダーの値だけの変更では要りません。
- Child の機械の中で動く MCP (UE など) は、Child に登録します。手順は次の「Child の MCP を使う」にあります。同じ名前の MCP が Child にもあれば、Child のものを使い、Host のものは使いません。
- turn の接続の `data_policy` が `no_training` のときだけ中継します。`training_allowed` と `unknown` の接続では、その MCP は使われません。
- 読み取り専用の ACP の turn では、Host の MCP を外します (警告が出ます)。
- 承認していない MCP は、警告を 1 行出して外し、turn は続きます。警告は Console の Chat の `Activity` に出ます。

**注意**

- MCP を承認すると、その MCP の全ツールが使えます (`All tools`)。
- turn の間は、その Child の機械で動くプログラムが Child のループバックの中継の口に届けば、CLI の確認なしで承認した MCP を呼べます (委譲の中継と同じ前提です)。信頼できる機械だけで自動許可を使ってください。

### Child の MCP を使う (v2.8、Child アプリの更新が必要)

Child の機械の中で動く MCP は、画面の操作だけで使えます。例は、Unreal Engine の `http://localhost:8000/mcp` です。

1. Child の `MCP servers` で `New MCP server` を押し、名前を付けます。
2. `Connect by` を選びます。プログラムを起動する MCP は `Command`、URL で待ち受ける MCP は `HTTP` です。`HTTP` では URL を入れ、認証などが要るときだけヘッダーを足します。
3. `Save` を押します。動いている作業が終わると、Child がつなぎ直して反映します。
4. Console の Toolsets、または alias の `Its own list` で MCP を足します。Child の MCP は `child:<名前>` と出て、どの Child にあるかも分かります。
5. その toolset か alias を、Child の place で使います。

- `child:<名前>` は Child の place だけで使えます。Host の place で使うとエラーになります。
- その名前の MCP が Child に無いときは、turn が `This Child has no MCP named '<名前>'` で止まります。
- Child がオフラインでも、選んだ MCP は消えません。
- `Command` に URL を入れた MCP は動きません。欄の下の `Use HTTP` を押すと、URL を HTTP の欄へ移します。
- ヘッダーと環境変数の値は、画面では伏せ、Host には送りません。Child の `policy.json` には、そのままの文字で保存します。
- Claude Code と Codex には HTTP のまま渡します。HTTP に対応しない ACP の agent には、Child アプリが stdio に変換して渡します。
- 読み取り専用の ACP の turn では使えません。
- Child アプリを 2.7 以前に戻すと、HTTP で登録した MCP を使う turn は失敗します。ほかの設定はそのまま読めます。

### Child の更新を配る

Host は起動後に裏で、自分と同じバージョンの Child パッケージを GitHub Release (既定は `waigoma-labs/kotoyose`) から取り込み、Child へ配る場所 (`KOTOYOSE_CHILD_UPDATES_DIR`、既定は `~/.local/share/kotoyose/child-updates/<platform>/current`) に公開します。手で公開する手順は要りません。

- 取り込むのは Host 自身のバージョンだけです。`.sha256` で検証してから公開し、検証に失敗したものは公開せず、今の公開を変えません。Child はこれまでどおり mTLS の Child 回線だけで受け取り、インターネットへ出る必要はありません。
- 失敗したときは 1 分、5 分、30 分、以後 1 時間ごとに再試行します。公開済みの版が Host より新しいときは下げません。
- `Machines › Children` の `Child updates` に、プラットフォームごとの公開バージョン、Host との関係 (`Up to date` / `Behind host` / `Missing` / `Ahead of host`)、最後のエラーが出ます。`Fetch from release` で今すぐ取り込めます。
- 設定は環境変数です。`KOTOYOSE_CHILD_UPDATES_FETCH=off` で自動の取り込みを止めます (オフラインの Host 向け。ボタンは使えます)。`KOTOYOSE_RELEASE_REPO=<owner>/<name>` で取得元を変えます。
- オフラインの Host では、`scripts/publish-child-update.sh <dist ディレクトリ>` で手元のビルドを公開できます (従来どおり使えます)。
- `.sha256` の検証が守るのは完全性 (取得中の破損や取り違え) で、真正性ではありません。GitHub Release 自体が信頼できることを前提にしており、この点は手動スクリプトでも同じです。
- Release にまだ資産がないプラットフォームは `Not in the release yet.` と表示して飛ばし、1 分、5 分、30 分後に確認し直します。それでも出なければ、Host の再起動か `Fetch from release` まで待ちます。
- 取り込みはプロキシを使いません。プロキシ越しでしか GitHub に出られない Host では自動の取り込みができないので、`KOTOYOSE_CHILD_UPDATES_FETCH=off` にして手動スクリプトで公開してください。
- 2.5.1 以前のリリースには `.json` の offer がありません。その場合は Release のタグが指すコミットから `build_id` を作ります。

## デスクトップアプリ (Windows, v2.6)

Console の Chat を、ブラウザのタブではなく専用の窓で開くアプリです。Windows の Child の任意部品で、画面は Console のものをそのまま表示します。窓の表示、Chat、通知、ピン留め、再起動後のログインは Windows の実機で確認しました。

### Child の設定画面との切り替え (v2.6.2)

左上の `Kotoyose ⌄` を押すとメニューが開きます。`Kotoyose Child` を選ぶと、同じ窓が、この PC の Child の設定画面に変わります。Child の画面では `Kotoyose Child ⌄` から `Kotoyose Desktop` を選ぶと、元の Console の画面に戻ります。

- Child が動いていなければ、自動で起動してから切り替えます。開けなかったときは、メニューに理由が出ます。
- Child の画面を出している間は、新しい通知は出ません。
- ブラウザで開いた Console には、この切り替えはありません。

### 入れ方と外し方

- インストーラーの `デスクトップアプリ` にチェックを入れます。Host と Child のどちらでも入れられます。Windows 11 x64 と Microsoft Edge WebView2 Runtime が必要です。
- 初回の既定は、WebView2 が見つかれば on、見つからなければ off です。一度入れた選択は、再インストールと Child の更新で引き継ぎます。
- 更新: Child を更新すると、デスクトップアプリも一緒に新しくなります。開いている窓は、次のように新しい版へ切り替わります (v2.7)。
  - 窓が前面に無く、書きかけの文・添付・送信の途中・開いているダイアログなどが無ければ、自動で再起動します。見ていたページと窓の位置に戻り、前面には出ません。更新が入ってから 30 秒ほどかかります。
  - それ以外のときは `Update ready` と `Restart` が出ます。書きかけがあるときに押すと、確認が出ます。
  - 実行中の turn は Host で動いているので、再起動しても止まりません。同じ版への自動の再起動は 1 回だけです。
  - 2.6 以前のデスクトップアプリにはこの機能がありません。2.7 へ更新したときは、一度だけ手で閉じて開き直してください。
- Chat などの画面は Host から読みます。Host の更新の後は、開いたままの窓も新しい画面へ自分で切り替わります (2.7 の画面から)。前面に無く、書きかけなどが無いときは自動で読み込み直し、それ以外は `Console updated` と `Reload` が出ます。ブラウザでも同じです。
- 静かなインストール (`/S`) では `/DESKTOP=1` を指定すると入り、`/DESKTOP=0` を指定すると外れます。
- アンインストールすると、アプリ、Start メニューの `Kotoyose`、サインイン時の起動の登録が消えます。アンインストールで `Settings and logs` を選ぶと、設定と保存されたログイン (WebView2 のプロファイル) も消えます。タスクバーに自分でピン留めしたアイコンは、手で外してください。
- 2.5.9 のインストーラーで上書きしてからアンインストールすると、`KotoyoseDesktop.exe` とサインイン時の起動の登録が残ります。登録は次のサインインのときに何も表示せずに消えます。残った exe と Start メニューの `Kotoyose` は手で消してください。

### 開き方

- Start メニューの `Kotoyose` から開きます。指しているのはインストール先の直下の `KotoyoseDesktop.exe` で、今の版のアプリを起動します。タスクバーへのピン留めもこの exe を指すので、更新で切れません。版ごとのフォルダの中にある `kotoyose-desktop.exe` は直接ピン留めしないでください。
- `KotoyoseDesktop.exe` を置けなかったとき (セキュリティソフトに止められた、など) は、インストールと Child の更新はそのまま続き、Start メニューは版ごとのフォルダの中のアプリを指します。この状態ではピン留めが更新で切れ、サインイン時に開く設定も出ません。原因を除いて Setup をもう一度実行すると直ります。
- この PC が Host なら、そのまま開きます。止まっていれば、起動してから開きます (v2.8)。
- この PC が Child なら、初回は Console の URL を入力します。`https` が必要です (`http` は localhost だけ)。ログインは窓の中の Console のログイン画面で行います。Host を再起動してもログインは切れません。最後に使ってから 12 時間、またはログインから 7 日で切れ、Host の `KOTOYOSE_TOKEN` を変えるとすべてログアウトになります。
- Ctrl+Shift+, で URL の入力画面へ戻ります。
- 窓を閉じるとアプリは終了します。常駐しないので、通知と件数は窓が開いている間だけです。
- 入力画面の `Open when you sign in to Windows` を入れると、Windows のサインイン時に開きます (既定は off)。
- 外部のリンクは既定のブラウザで開きます。窓の中に読み込むのは、Console の `/admin` と、左上のメニューで切り替えた Child の設定画面だけです。

### 通知と件数

- 承認待ち・質問待ち・未読の会話の合計を、タスクバーのアイコンに重ねて表示します (100 以上は `99+`)。窓が前面にないときに新しい項目が増えると、タスクバーのボタンが点滅します。
- 未読は Host が会話ごとに数えるので、ブラウザとアプリのどちらで読んでも件数が減ります。
- 窓がほかのアプリの裏にあるときは、前面にないものとして扱います (開いている会話も未読のままになり、通知が出ます)。
- Windows のトーストには、会話のタイトル (1 行目) と、種類ごとの文言 (`Approval needed`、`The agent has a question`、`Reply ready`、`Turn failed`) だけを出します。返答・質問・道具の内容は出しません。タイトルがまだ無い新しい会話の最初の返答は、文言だけになります。タイトルには最初の依頼の先頭の文が使われることがあります。
- トーストを押すと、窓が前に出てその会話を開きます。アプリを終了した後にトーストを押しても、アプリは起動しません。
- トーストを使えないとき (Start メニューの `Kotoyose` が無い、など) や出すのに失敗したときは、ページのブラウザ通知に切り替えます。通知の許可をまだ決めていなければ確認を出し、許可するとその通知から表示します (失敗したトーストの分も出し直します)。失敗による切り替えは、アプリを開き直すまで続きます。理由は `%LOCALAPPDATA%\kotoyose-child\logs\desktop.log` に残ります。
- Windows の設定でアプリの通知を切っている場合は、何も表示せず、ブラウザ通知にも切り替えません。`desktop.log` に 1 回だけ残します。
- 前に起動したときのトーストは、次の起動のときに通知センターから消します。

## 保存と取り込み

保存先は[保存先](#保存先-sqlite-と-postgresql-v272)を参照してください。PostgreSQL は `DATABASE_URL` または互換の `POSTGRES_*` 変数でも指定できます。
Secrets の鍵は、はじめて起動したときに `~/.local/share/kotoyose/master.key` へ作ります。自分で決めるときは `KOTOYOSE_SECRETS_KEY` か `KOTOYOSE_MASTER_KEY_FILE` を設定します。鍵を失うと、登録した Secrets は読めません。
実際の鍵や接続情報は公開ファイルに保存しません。

Console の Imports から会話を取り込めます。
`/admin/browse`、`/admin/imports/run`、`/admin/imports/collect` は allowed-roots を強制します。
`/admin/imports/collect` は引数のパスを受け取らず、この Host のホーム直下にある `~/.claude/projects`・`~/.codex/sessions`・`~/.cursor/chats`・`~/.grok/sessions` だけを読みます。Cursor エディタの会話は、`state.vscdb` (Linux `~/.config/Cursor/User/globalStorage`、macOS `~/Library/Application Support/Cursor/User/globalStorage`、Windows `%APPDATA%\Cursor\User\globalStorage`) を読み取り専用で開いて取り込みます。

「This host」の Collect は、これらのフォルダにある新しいターンをまとめて取り込みます。
元のツールと期間 (All time・直近 7 / 30 / 90 日) を選べ、新しいファイルから 100 件ずつ処理して、残りがなくなるまで自動で続けます。
途中で Stop を押すと、いまのページが終わった時点で止まります (サーバー側の処理は中断しません)。
取り込み前に認証情報を伏せ、保存済みのターンと、Kotoyose 自身が実行した会話 (Host の CLI が上記フォルダに残した記録) は飛ばします。
更新時刻とサイズが変わっていないファイルは、Host を再起動するまで再読込しません。Cursor エディタは 1 ファイルが数 GB になり Cursor が書き続けるため、ファイルではなく会話 (composer) ごとに更新時刻と記録数を比べ、変わった会話だけを読みます。Source の「Cursor (editor)」で選べ、All にも含まれます。DB のコピーは作りません。読めなかったファイルは一覧に出し、同じファイルを繰り返し試しません。
ツールが始めたセッション (codex exec・SDK・Claude Code の Codex プラグイン・`claude -p`) は Chat の Automated に分類し、Kotoyose 自身の codex 実行 (originator が `kotoyose`) は取り込みません。
再起動後の Collect は、それ以前に取り込んだ行にも同じ分類を書き足します。
同時に走らせられる取り込みは 1 つで、2 つ目は 409 (`import_in_progress`) になります。
「Import a file or folder」は、セッションファイル 1 つか、フォルダ内のすべてのセッション (Claude Code・Codex・Cursor・Grok) を取り込みます。
受け付けるのは `~/.claude`・`~/.codex`・`~/.cursor/chats`・`~/.grok/sessions`・`~/.local/share/kotoyose` と `KOTOYOSE_IMPORT_ROOTS` の下だけです。
重複除外と秘匿は Collect と同じです。
取り込みはリクエストが切れても最後まで続くので、ブラウザーを閉じても書き込み途中のターンは残りません。
別モデルへの会話継続でも、元データのデータ利用方針と client scope を確認してください。

## 実行時の保護

Linux 隔離実行は `bwrap` の `--unshare-all --share-net --cap-drop ALL` を使います。
filesystem・認証情報・PID・IPC は隔離しますが、provider API へ HTTPS 接続するためネットワークは Host と共有します。
必要な binary/tool を厳密な読み取り専用 bind で公開し、Host secret を除外します。
`Surface::Full` の明示認可に加え、Child unrestricted 実行では子機側の承認も検査します。
`GET /admin/config` と `PUT /admin/settings/provider-order` のレスポンスは secret をマスクし、`output_guard` は出力中の secret を除去します。
脆弱性は [Security policy](../SECURITY.md) に従って非公開で報告してください。

## 開発時の検証

### リリース前の Host を手元で試す

リリースしていない Host を、この機械で動いている Host と入れ替えて試せます。会話と設定はそのまま使います。

```sh
./scripts/update-local.sh             # ビルドし、起動を確かめてから入れ替える
./scripts/update-local.sh --rollback  # 入れ替える前の実行ファイルに戻す
```

どちらも再起動はしません。Settings › Updates の `Restart` (動いているものがあれば `Restart when chats finish`) を押すと切り替わります。Host が動いているのとは別の作業ツリーで実行してください。入れ替える先は systemd の `harness.service` か `kotoyose.service` から探し、`KOTOYOSE_EXECUTABLE` で指定もできます。

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
node --test tests/*.mjs 'assets/console/js/**/*.test.mjs'
```

管理コンソールの単体テストは `tests/support/fake-dom.mjs` の共通 fake DOM 上で動きます。
実ブラウザでの smoke test (`tests/smoke/console-smoke.mjs`) は上の `node --test` には含めず、起動中のサーバーに対して手で実行します。
Playwright と Chrome が必要です。
設定画面の確認は GET 以外の `/admin/` 要求をブラウザ内で横取りして 200 を返すためサーバー設定を変更しません。最後の Chat シナリオは実際の `/admin/chat/*` と `/admin/sessions/*` を使って一時会話を作成・停止・削除します。

```sh
KOTOYOSE_SMOKE_PASSWORD=<管理パスワード> node tests/smoke/console-smoke.mjs http://127.0.0.1:8099 --chat-alias <alias>
```

`KOTOYOSE_SMOKE_USER` (既定 `kotoyose-service`)、`KOTOYOSE_SMOKE_CHAT_ALIAS` (`--chat-alias` 省略時の alias、未指定時は先頭の alias)、`KOTOYOSE_SMOKE_CHAT_TIMEOUT_MS` (既定 `120000`)、`PLAYWRIGHT_NODE_MODULES` (`playwright` を含むディレクトリ、既定 `npm root -g`)、`CHROME_PATH` (既定 `/usr/bin/google-chrome`) で環境に合わせます。
対象サーバーには、alias が使う prompt、prompt を 2 つ以上持つ alias、MCP サーバーが 1 つ以上、および Chat 用の alias が必要です。

Child UI の smoke test は、ローカルのモックサーバーを自動で起動し、Chrome のヘッドレスモードで Overview の状態表示、Providers の詳細とログイン状態の更新、Child 名メニューから開く Settings、Folders の未保存変更を残して移動する際の確認ダイアログを検証します。
リポジトリのルートから手で実行します。Playwright と Chrome の指定には上と同じ環境変数を使います。

```sh
node tests/smoke/child-smoke.mjs
```

リリース前の E2E スモーク (`tests/smoke/e2e-v2.mjs`) は、稼働中の Host に API キーで接続し、各 driver の実 turn、ストリーミング、会話の継続、skill の配信、MCP 付き turn、Child turn を確認します。
対象 alias を参照できる client の API キーを使い、キーはファイルで渡すと出力や履歴に残りません。

確認する alias と内容は、環境ごとの計画ファイル (JSON) に書きます。形式は [見本](../tests/smoke/e2e-plan.example.json) を参照し、実際の alias 名を書いたファイルはリポジトリの外に置きます。デタッチ実行・再接続・キャンセル・`tool_call.input` を確認する場合は `--detach` と `--aliases` を指定します（管理認証が有効な Host では `KOTOYOSE_E2E_ADMIN_PASSWORD` または `KOTOYOSE_E2E_ADMIN_PASSWORD_FILE` を設定します）。

v2.2 の委譲と並列は、管理 API だけで確認できます (計画ファイルは不要)。`--delegation --lead <orchestrator> --worker <alias>` は、orchestrator から worker への `ask_agent`・`start_agent`・`agent_status`・`cancel_agent` を流し、子の進捗がその場と記録の両方に残ること、子の会話が親を指すことを確かめます。子が承認を求める alias では `--approve` を付けると `allow_once` で答えます。worker が委譲先にない、または `kotoyose` MCP が注入されないときは SKIP です。`--parallel --aliases <a>,<b>` は、別会話の同時実行がどちらも完了すること、同じ会話への二重送信が 409 になること、付け直して最後まで読めることを確かめます。受入の通し方は [v2.2 受入の手順](acceptance/v2.2.md) にまとめています。

```sh
KOTOYOSE_E2E_PLAN=<計画ファイル> KOTOYOSE_E2E_API_KEY_FILE=<キーのファイル> node tests/smoke/e2e-v2.mjs
KOTOYOSE_E2E_PLAN=<計画ファイル> KOTOYOSE_E2E_API_KEY_FILE=<キーのファイル> node tests/smoke/e2e-v2.mjs --only <alias>,<alias>
KOTOYOSE_E2E_ADMIN_PASSWORD_FILE=<管理パスワードファイル> node tests/smoke/e2e-v2.mjs --detach --aliases claude-local,codex-local,agy-local
```

`KOTOYOSE_E2E_URL` (既定 `http://127.0.0.1:8000`) で接続先を変えられます。
検証用のキーは終了後に Settings › Connect other apps の `Stop` で止めます。

漏洩チェックのスクリプトには Python 3 が必要です。
これは Host / Child のランタイム依存ではありません。
Git が追跡しているファイルを書き出して検査します。

```sh
scripts/public-tree.sh /tmp/kotoyose-public-check
python3 scripts/check-public.py /tmp/kotoyose-public-check
```
