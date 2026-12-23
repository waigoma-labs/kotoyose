---
name: kotoyose-delegation
description: Kotoyose の MCP (list_agents / ask_agent / start_agent / agent_status / cancel_agent) で、別の alias や、チームの枠内で組み立てたモデル・toolset・place の組み合わせに作業を頼むときに使う。いつ頼むか、list_agents のカードの読み方、名前で頼むか組み立てるか、effort とコストの選び方、依頼文の書き方、worktree と書き込みの競合、子の寿命と通知、上限を定める。
---

# kotoyose-delegation

Kotoyose の MCP サーバー `kotoyose` が使えるとき、自分とは別のエージェントに作業を頼めます。
別の会社の model、別のサブスクの枠、別のマシンの作業環境を使えます。
頼む相手の指定は 2 通りあります。

- 名前で頼む: `list_agents` に出る alias の名前を `alias` に渡します。
- 組み立てて頼む: チームの枠 (`team`) の中からモデル・toolset・place を選び、`compose` に渡します。

道具ごとの引数と、断られたときの文の一覧は [references/tools.md](references/tools.md) にあります。

## 道具

- `list_agents()`: `agents` と `hints` を返します。`team` は、自分にチームの枠があるときだけ付きます。
- `ask_agent(alias | compose, task, conversation_id?, cwd?, effort?, worktree?)`: 1 回頼み、終わるまで待ちます。
- `start_agent(同じ引数)`: 待たずに始め、すぐ `task_id` と `conversation_id` を返します。
- `agent_status(task_id, wait_seconds?, full_text?)`: `running` / `completed` / `failed` / `cancelled` を返します。完了した子の `text` は最後の報告だけです。`earlier_text_omitted` が付き、報告が足りないときは `full_text: true` で全文を読みます。`wait_seconds` は最大 45 で、超えて指定しても 45 秒で返ります。子が走っていれば `running` が返るので、もう一度呼びます。結果を受け取った turn が完了で終わるまで、通知は配送済みになりません。
- `cancel_agent(task_id)`: 実行中の依頼を止め、最大 10 秒待って状態を返します。

`alias` と `compose` はどちらか一方だけを渡します。両方、または両方なしは `Give either alias or compose` で断られます。
失敗は例外ではなく、`isError: true` の結果に入った 1 文で返ります。文を読んで直し、出し直せます。

## 頼むかどうか

次のときに頼みます。

- 別の model の意見や、別の契約の枠で動かしたい仕事。
- 互いに依存しない仕事を並べて進めたいとき。
- 自分より安い model で足りる下調べや、読むだけの調査。

次のときは自分でやります。

- 数行で答えられる質問。
- 自分の会話の流れ全体を知らないと判断できない仕事。
- 自分が今編集している場所への書き込み (後述の「書き込みの競合」)。

利用者が「別の alias に頼んで」「並列でやって」と言ったときは、迷わず頼みます。

## list_agents の読み方

`agents` の各カードは `name`・`kind`・`description`・`tags`・`model`・`model_description`・`strengths`・`cost`・`place`・`approval`・`efforts` を持ちます (無い値は項目ごと省かれます)。

- `strengths` はモデルの得意分野の評点です。`scores` に、仕事の種類ごとの 1〜5 の点が入ります (5 が最も得意)。`model_description` はそのモデル自身の説明で、`description` は alias の説明です。点のない相手は `tags` と `description` で読みます。点の読み方と選ぶ手順は [references/choosing.md](references/choosing.md) にあります。
- `cost` は 1〜5 の整数です (1 が最も安く、5 が最も高い)。金額ではなく相対的な目安です。
- `efforts` はその相手に渡せる値の一覧で、空なら effort は選べません。
- combo を指す alias は `model` に combo 名が入り、`cost`・`strengths`・`model_description` を持たず、`efforts` は空です。どの候補のモデルが動くかは、依頼したときに決まります。
- `approval` はプリセット名です。旧形式の alias は `legacy:<surface>/<approval>` になります。

`team` があれば、組み立てに使える材料です。

- `models`: `model_ref`・`label`・`cost`・`description`・`strengths`・`efforts`。combo は名前が `model_ref` に入り、`cost` と `strengths` は省かれ、`efforts` は空の一覧です。
- `toolsets`: `name`・`description`。
- `places`: `name`・`on` (どのマシンか)・`usable`・`note`、既定の place には `default: true`。
  - `usable` が `false` の place では動かせません。`note` に理由 (例: 子機が offline) が入ります。
  - `usable` が `true` でも、`note` に `no folder roots; cwd is not accepted` と出る place には `cwd` を渡せません。
- `max_approval`: 組み立てた子に許す承認の上限。

`hints` には、`compose.place` の既定がどこか、または使える place が無い理由が入ります。
一覧は呼び出した時点の設定から毎回作られます。名前を推測せず、必ず `list_agents` を呼んでください。一覧に無い名前は `Not a delegate of this agent` で断られます。

## 組み立てて頼む (compose)

`compose` は `{model, effort?, toolset?, place?, approval?}` で、必須は `model` だけです。

- `model` には `team.models[].model_ref` をそのまま渡します (モデル参照か combo 名)。
- `place` を省くと、自分と同じ place になります。`team.places` に自分の place が無い、または `usable` が `false` のときは `place` を渡します。
- `model`・`toolset`・`place` は、`team` に出ているものだけが使えます。枠の外は `model "x" is outside the team frame (allowed: ...)` のように断られます。
- `approval` を省くと、toolset の既定、それも無ければ `edit-auto-ask` になります。
- 承認は `team.max_approval` と同じかそれより厳しい必要があります。たとえば上限が `ask-all` なら `edit-auto-ask` も `edit-auto` も断られ、上限が `edit-auto-ask` なら `edit-auto` と `read-only` は選べます。
- combo を指すときは `effort` を渡せません。
- 組み立てた子は一時的です。利用者が Console の子の行から `Save as alias` を押すと、alias として保存できます。MCP の道具は設定を書きません。

次のときは `compose` を使えません。

- チームの枠が無いとき: `This agent has no team frame`。
- Client API キーの権限で動いているとき: `Compose is available only to agents run by an administrator`。
- Client API キーで `/v1/mcp` に直接つないでいるとき: `API keys can call named agents only`。名前だけで頼みます。

## コストと effort の選び方

- まず安い相手に頼み、足りなければ強い相手に頼みます。仕事の種類に合う得意分野の点がカードにあれば、その点が足りる相手の中から `cost` の低い順に選びます。手順は [references/choosing.md](references/choosing.md) にあります。
- `effort` は任意です。省くと、相手の設定の既定です。
- 渡せる値は、そのカードの `efforts` (組み立てるなら `team.models[].efforts`) にあるものだけです。範囲外は `effort "<x>" is not offered by <相手>; choose one of: <一覧>`、選べない相手は `<相手> takes no effort` で断られます。
- 重い推論は時間も枠も使います。調べものや整形は低い effort で足ります。設計の判断や難しいデバッグにだけ高い effort を使います。

## 依頼文 (task) の書き方

相手には、**`task` の文章だけ**が渡ります。自分の会話の履歴、読んだファイル、決めたことは渡りません。

- それだけ読めば仕事ができるように書きます。目的、前提、範囲、終わりの条件、返してほしい形を入れます。
- 必要な事実や本文は、`task` の中に書き写します。「さっきのファイル」のような参照は通じません。
- `task` が空だと `task is required` で断られます。
- **秘密を入れません。** API キー、パスワード、token、個人情報は書かないでください。

## 作業フォルダと書き込みの競合

- `cwd` は任意です。省くと、相手の設定の `cwd` で動き、それも無ければ Host のサーバーの作業フォルダで動きます。
- `cwd` は、相手の place の `roots` の内側だけです。`roots` を持たない place に渡すと `... has no place with folder roots; cwd is not accepted` で断られます。
- 書き込みができる承認 (`read-only` 以外のプリセット) の子は、動いているあいだ、そのマシンの実効フォルダを独占します。同じフォルダで 2 人目の書き込める子を始めると、`Another agent that can write is already working in <cwd>.` で断られます。
  - `read-only` の子は独占せず、同じフォルダで何人でも並べられます。
  - フォルダを分ける、先の子が終わるのを待つ、後の子を読み取りだけにする、または `worktree` を使います。
  - 独占は、終わる・失敗する・取り消されるのどれでも外れます。
- 独占されるのは子どうしだけです。自分 (親) のフォルダは登録されないので、子が自分の編集中のフォルダへ書き込んでも止められません。自分が今編集している場所に書き込む子は頼まないでください。
- `worktree: true` を渡すと、`cwd` (省けば実効フォルダ) の git リポジトリに、HEAD を基点とした専用の作業コピーを作って動きます。ブランチは `kotoyose/<task_id>` で、コミットしていない変更は含まれません。
  - 書き込める相手にだけ使えます (`worktree needs an agent that can write`)。`cwd` が git リポジトリの中で、place の `roots` の内側である必要があります。
  - 終了すると結果に `worktree` (`path`・`branch`・`base`・`changed`・`removed`) が付きます。変更が無ければ作業コピーは消され (`removed: true`)、変更があれば残るので、取り込みは自分で確かめてから行います。

## 待つ依頼と、並べる依頼

- 返事が次の判断に必要なら、`ask_agent` を使います。
- 互いに依存しない依頼を同時に進めるなら、`start_agent` で先に並べ、自分の作業を続けます。
- 様子を見るときは `agent_status`、要らなくなった依頼は `cancel_agent` を使います。短い間隔で繰り返し呼ばないでください。
- 続きを頼むときは、前回の `conversation_id` を渡します。別の会話 (または別の API キー) が作った ID は `Unknown conversation` になります。同じ `conversation_id` の子は同時に 2 つ動けません (`That conversation already has a running agent`)。

## 子の寿命と通知

- `ask_agent` の子は、自分の turn の中で待ちます。turn が取り消される、または呼び出しが切れると、待っていた子も止まります。
- `start_agent` の子は、親の turn が終わっても動き続け、次の turn からも `agent_status` / `cancel_agent` で扱えます。親の会話が削除されると、取り消されます。
- 非同期の子が終わると、Console の管理者の会話では、結果が `<agent-notification>` として次の turn に渡されます。中身は `task-id`・`agent`・`conversation-id`・`status`、`<result>` または `<error>`、作業コピーを使ったときは `<worktree>` です。結果は 8,000 文字で切れ、続きは `agent_status` で読めます。失敗・取り消しで終わった子が途中まで書いた文は `<partial-result>` に入り、`agent_status` では `partial_text` で読めます。
- 自動で起きる回数には上限があります。上限は親の toolset (なければ alias) の `background.auto_wake`、なければ全体の既定 (既定 30) で、`0` なら自動では起きません。上限に達した後や、Client API キーで直接つなぐ場合は自動では起きないので、結果は `agent_status` で読みます。通知を待って繰り返し呼ぶ必要はなく、通知の前に結果が要るときだけ `wait_seconds` を付けます。
- 実行時間の上限があります。
  - `ask_agent` の子: 子の alias の `timeout_seconds`、なければ 300 秒です。
  - `start_agent` の子: 子の alias の `timeout_seconds`、なければ親の `background.timeout_minutes` (1〜1440 分、既定 60) です。
  - 承認の要求を出せる呼び出しでは、承認を待つ時間を数えません。過ぎると失敗または取り消しになり、理由が返ります。長い仕事は小さく分けて頼みます。
- Host が再起動すると、動いていた子は取り消されます。続きが要るなら `conversation_id` を渡して頼み直します。

## 上限

- 1 つの会話が頼める数は、同時に動く子が 4 件まで、1 時間に始める子が 60 件までです。`ask_agent` も同時の数に入ります。超えると `Too many agents are running at once (limit 4).` または `Too many agents were started in the last hour (limit 60).` で断られます。
- Client API キーで直接つなぐ場合は、`start_agent` の子が同時 4 件までで、`ask_agent` と 1 時間の上限は数えません。
- 子は、さらに別のエージェントに頼めません。子に `kotoyose` の MCP は渡りません。
- 終わった結果は、メモリ上では終了から 1 時間で捨てます。そのあとも、同じ会話からなら記録から状態を読めます。

## 子の承認

- 子が承認を要する操作 (プリセットのルールが Ask) をすると、親が承認の要求を受けられる会話 (Console のチャットなど) では、題が `<子の名前>: <道具>` の要求として親側に出ます。
- 親の呼び出しに承認の受け口が無いとき (Client API キーでの直接接続を含む) は、Ask の操作は待たずに自動で拒否され、実行されません。Allow のルールの操作は動きます。
- 承認を要する書き込みや実行を頼むときは、先に利用者へ伝えます。
- 委譲の道具 (`kotoyose` の MCP) 自体は、Claude・Codex・ACP の driver では承認なしで呼べます。

## 返ってきたものの扱い

- 返事は、相手の model の意見や作業の結果です。そのまま正しいとは限りません。大事な事実は、自分で確かめてから使います。
- 返事を利用者に伝えるときは、どの相手に頼んだか (名前、または組み立てたモデルと place) を添えます。
- 失敗の文 (`The agent failed: ...`、`The agent was cancelled`) は、そのまま利用者に伝え、原因が分かるまで同じ依頼を繰り返さないでください。
- ただし `worktree` を使った依頼では、子が失敗または取り消されても `ask_agent` は上の文ではなく通常の結果を返します。`status`・`conversation_id`・`worktree`・`error` を読み、残った作業コピーの扱いを決めます。非同期の完了通知にも、同じ作業コピーの情報が `<worktree>` として付きます。
