# 委譲の道具の引数と、断られたときの文

`kotoyose` の MCP が公開する道具は 5 つです。引数は `tools/list` の定義と同じです。

## 引数

`ask_agent` と `start_agent` は同じ引数を取ります。必須は `task` だけです (ただし `alias` か `compose` のどちらか一方が要ります)。

| 引数 | 内容 |
| --- | --- |
| `alias` | `list_agents` の名前付きの相手。`compose` とどちらか一方。 |
| `compose` | チームの枠の中で組み立てる一時的な組み合わせ。`alias` とどちらか一方。 |
| `compose.model` | 必須。`provider/model` (`team.models[].model_ref`) か combo 名。 |
| `compose.effort` | その model が提供する値。combo には渡せない。 |
| `compose.toolset` | `team.toolsets` の名前。 |
| `compose.place` | 任意。省くと自分の place。 |
| `compose.approval` | 承認プリセット名。`team.max_approval` 以下。 |
| `task` | 相手に渡す依頼文。 |
| `conversation_id` | 前回の呼び出しが返した ID。続きを頼む。 |
| `cwd` | 相手の place の `roots` の内側の作業フォルダ。 |
| `effort` | 推論の強さ。カードの `efforts` にある値。 |
| `worktree` | `true` で、`cwd` の git リポジトリに専用の作業コピーを作って動く。 |

`agent_status` は `task_id` (必須)・`wait_seconds` (任意、最大 45)・`full_text` (任意。`true` で完了した子の全文)、`cancel_agent` は `task_id` (必須) を取ります。
`task_id` は `start_agent` か `ask_agent` が返した値です。`wait_seconds` を 45 秒を超えて指定しても 45 秒で返ります。子が走っていれば `running` が返るので、もう一度呼びます。結果を受け取った turn が完了で終わるまで、通知は配送済みになりません。

旧 `compose.engine` は `compose.model` に替わりました。`engine` だけを渡すと `compose.engine was replaced by compose.model: ...` で断られます。

## 戻り値

- `ask_agent`: `text`・`conversation_id`、取得できたときは `usage`、`worktree` を使ったときは `worktree`。`worktree` を使った依頼で子が失敗または取り消されたときは、エラーにならず、`status`・`conversation_id`・`worktree`・`error` を持つ通常の結果を返します。
- `start_agent`: `task_id`・`conversation_id`。
- `agent_status` / `cancel_agent`: `task_id`・`status`・`conversation_id`。終わっていれば、`completed` は `text`、それ以外は `error`。取得できたときは `usage` と `worktree` も付きます。
- 完了した子の `text` は、最後に道具を使った後の本文だけです。それより前を省いたときは `earlier_text_omitted: true` が付き、`ask_agent` の結果には `task_id` も付きます。

## 断られたときの文

| 文 | 意味 |
| --- | --- |
| `Give either alias or compose` | `alias` と `compose` の両方、または両方なし。 |
| `task is required` | `task` が空。 |
| `Not a delegate of this agent` | 自分の委譲先に無い名前 (API キーの直接接続では `Unknown agent`)。 |
| `This agent has no team frame` | チームの枠が無いので `compose` を使えない。 |
| `Compose is available only to agents run by an administrator` | Client API キーの権限で動く親は `compose` を使えない。 |
| `API keys can call named agents only` | API キーの直接接続は名前だけ。 |
| `model "x" is outside the team frame (allowed: ...)` | `model`・`toolset`・`place` が枠の外。 |
| `approval "x" is above the team limit "y"` | 承認が上限より寛容。 |
| `a combo takes no effort; set it per member` | combo に `compose.effort` を渡した。 |
| `effort "x" is not offered by <相手>; choose one of: ...` | その相手が提供しない effort。 |
| `<相手> takes no effort` | effort を選べない相手に `effort` を渡した。 |
| `... has no place with folder roots; cwd is not accepted` | `roots` の無い place に `cwd` (または `worktree`) を渡した。 |
| `worktree needs an agent that can write` | 書き込めない相手に `worktree: true` を渡した。 |
| `Another agent that can write is already working in <cwd>.` | 同じフォルダを別の書き込める子が使っている。 |
| `Unknown conversation` | 自分が作っていない会話の ID。 |
| `That conversation already has a running agent` | 同じ会話で子が動いている。 |
| `Too many agents are running at once (limit 4).` | 同時の子の上限。 |
| `Too many agents were started in the last hour (limit 60).` | 1 時間の上限。 |
| `Unknown task` | 自分の `task_id` ではない、または捨てられた。 |
| `This agent's turn has ended` | 親の turn が終わったあとの呼び出し。 |
| `The agent failed: ...` / `The agent was cancelled` | 子の失敗と取り消し。ただし `worktree` を使った依頼では、この文ではなく `status` と `error` を持つ通常の結果で返る。 |
