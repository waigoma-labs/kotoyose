# Kotoyose ロードマップ

## v2.6 — Child を楽に、Chat を手元のアプリに

2026-12-21 提案。基準は 2.5.9。Child の追加と MCP の二度登録をなくし、長い作業を待たずに進められるようにし、Windows でブラウザから離れて使えるようにする。サイドチャットとやることメモ (「Chat の追加案」) は v2.7 に回す。範囲が大きいので 1〜3 を 2.6.0、4〜5 を 2.6.x と区切り、1〜3 は feature/v260 で実装済み (2.6.0 のリリース待ち)、4 は未着手。5 はファイルのドラッグを除いて実装済みで、Windows の実機の確認が残る。

### 1. Child の追加を簡単にする

今は install → enroll の後に、Host で `on: child:<名前>` の接続と models を手で設定する。Child の「Run turns here」は Host に動かせることを伝えるだけで、モデル一覧の自動取得も `on: child:*` を対象外にしている。

- [x] Child で Run turns here を入れたら、Host が `on: child:<名前>` の接続を 1 つ自動で作る (名前は `<prefix>-child-<child>` の形。例: `claude-child-win`)。外したときは、手で編集していない自動作成の接続だけを消す。 ✅ 2026-12-21 (feature/v260)
- [x] Child にモデル一覧を尋ねる通信を足し、Host と同じ方法で Child の CLI から取る。接続ができたときと Check now で取り直す。 ✅ 2026-12-21 (feature/v260)
- [x] Host の MCP を Child の turn で使えるようにする (二度登録をなくす)。MCP は Host で動かし、Child のループバックの口 (`/host-mcp/<名前>`) から turn ごとの `kyh_` トークンで Host へ中継する。秘密の値は Host から出さない。対象は HTTP MCP。Python 版の中継 (#285) で残っていた Child 側の一覧・承認の画面を使い直し、Linux 限定を外した。 ✅ 2026-12-21 (feature/v260)
  - Child での許可は、MCP ごとの承認 (既定) と自動許可の 2 通り。自動許可は Settings › Connection と enroll の `Approve host MCPs automatically` で切り替え、オンにしたときの Host の fingerprint に結び付く (別の Host に登録し直すと効かない)。自動許可にすると、後から Host に足した MCP も使える。Host 側には置かない (Host が乗っ取られたときに Child の許可を外せないように)。
  - Child の機械の中を触る MCP (UE など) は今の `child:` のまま Child に登録する。中継した MCP は Host の機械で動くことを登録画面に明示する。
  - 後で: 定義を Child へ配って Child で動かす形 (Playwright など)。OS ごとのコマンドと秘密の値の受け渡しを決めてから。

### 2. タイトルの自動生成

- [x] 最初の返答の後に、安いモデルを並行で呼んで会話のタイトルを付ける。表示名の順は 手動タイトル → 自動タイトル → 表示ルール → 先頭の文 とし、手で付けた名前を上書きしない。 ✅ 2026-12-21 (feature/v260)
- [x] タイトル用のモデルは設定で選ぶ。元の会話より `data_policy` が緩い接続には送らない (学習されない会話を学習されうる接続に渡さない)。使える接続がなければ付けない。 ✅ 2026-12-21 (feature/v260)
- [x] `docs/CHAT_DESIGN.md` の「タイトル生成の追加 LLM 呼び出しは行わない」を改める。取り込んだ過去の会話にはさかのぼらない。手動の Generate title は v2.7。 ✅ 2026-12-21 (feature/v260)

### 3. 実行中の追加メッセージとバックグラウンドのコマンド

- [x] 実行中に送ったメッセージを Host のキューに保存し、入力欄の上に並べる (編集・削除できる)。turn が正常に終わったら、溜まった分を 1 つにまとめて送る (Claude Code と同じ)。失敗・停止・承認の拒否で終わったときは送らずに残す。端末をまたいで同じキューを見る。`docs/CHAT_DESIGN.md` の「次の指示として端末内に 1 件保持、自動送信しない」を改める。 ✅ 2026-12-21 (feature/v260)
- [x] 途中指示: 対応する driver では、turn を止めずに区切り (道具の後など) で渡す。Claude は stream-json の入力を開いたままにして渡す (`priority:"next"`、2.1.353 で確認)。Codex は app-server の `turn/steer` で渡す。ACP の CLI と Child は標準がないのでキューに回す。送信ボタンは 1 つで、どちらで扱ったかを表示する。渡ったか確認できない指示は二重実行を避けて保留にする。 ✅ 2026-12-22 (feature/v260)
- [x] 子の完了で親が起こされないことがある不具合を直す。2026-12-21、v2.6 の作業中に、Console の会話から `start_agent` した子が完了しても親の turn が始まらず、次の送信にも通知が添えられなかった。親の turn の CLI が裏のコマンドで開いたままの間に子が終わったときの起床の扱いを疑っている。原因を確かめ、起床と通知の取りこぼしが無いことを試験で固定する。 ✅ 2026-12-21 (feature/v260) 親の `agent_status` の待ちを 45 秒で返し、通知は親の turn が完了で終わったときに既読にする。
- [x] ACP の子 (agy) で道具を断ると、空の結果のまま「完了」になる不具合を直す。2026-12-21、review の toolset で carbon がシェルのコマンドを使おうとし、Kotoyose が `reject_once` を返すと、agy は turn ごと取り消して (`CancelCascadeInvocation`) 本文なしで返し、Kotoyose はそれを成功として子の結果にした (3 回続いた)。`stopReason` が取消のときは失敗として扱い、断った道具の名前と途中までの本文を親に返す。読み取りだけのシェルを review で許すかも決める。 ✅ 2026-12-21 (feature/v260) 断られた道具の後で止まった turn は失敗 (`tool_refused`) にし、断った道具の名前と途中までの本文 (8000 文字まで) を親への通知に入れる。読み取りだけのシェルを review で許すかは、今回は変えていない (許さないまま)。
- [x] 委譲の子の承認を段階で判断する (2026-12-21 オーナー了承)。今は子の「聞く」が親の turn に映されて利用者が答え、`auto` preset は CLI 自身の auto mode がある driver でしか使えない。
  - 順番: preset の規則 (許す・断る・聞く、上限は team limit) → Kotoyose の判断役 (安いモデルに道具の要求を渡し、許す・断る・わからないを返させる) → わからなければ親の agent (寝ていれば起こし、`kotoyose` MCP の道具で答える) → それでも決まらなければ利用者。
  - team limit を超えるものは判断役に回さず断る。判断役は 2 番のタイトル生成と同じ「Host から 1 回だけモデルを呼ぶ」仕組みを使い、将来の判断専用モデルに差し替えられる形にする。
  - 判断の記録 (誰がどう判断したか、理由) を残し、Console で見られるようにする。 ✅ 2026-12-22 (feature/v260) `settings.approval_judge` の判断役 (段 ②) と親の agent (段 ③、`list_pending_approvals` / `answer_approval`)。対象は委譲の `compose` の子だけ (Child の子・旧 alias・名前付きの委譲先は対象外)。記録は `approval_decisions`、Console は Settings › General の card・承認カードの注記・Agents パネルの履歴。
- [x] バックグラウンドのコマンド: `kotoyose` MCP に、コマンドを turn から切り離して動かす道具 (開始・状態と出力の末尾・取消) を足し、終わったら委譲の子の完了と同じ仕組みで元の会話を自動で再開する。今は turn の終わりに CLI を閉じるので、Claude の `run_in_background` などは turn をまたいで残らない。CLI を開いたまま待つと、turn の上限時間と資源を使い続け、キューも流れない。実行場所は turn と同じ (Host / 隔離 / Child)、権限と承認は Bash と同じに扱う。出力の上限、実行時間の上限、会話の削除と Host の再起動のときの扱いを決める。 ✅ 2026-12-22 (feature/v260) `start_command` / `command_status` / `cancel_command` (execute 扱い、承認に命令と cwd)。Host の Full 未満は bwrap の中、Child も対応 (`policy.json` の `background_commands`)。出力・時間・数の上限、再起動の `lost`、Console の Agents パネルの行と停止まで。codex は対象外。
- [x] 連続の自動起床の上限 (既定 30 回) を、Console の Limits でも全体の既定として変えられるようにする。今は toolset ごとの `background.auto_wake` (Toolsets の画面) でしか変えられず、長い作業を委譲で回すと途中で起きなくなる。toolset の指定があればそちらを優先する。上限に達したときは、会話にそのことを 1 行残す。 ✅ 2026-12-21 (feature/v260) `settings.auto_wake_default` (既定 30、`0`〜`200`) を Settings › Limits の「Auto-wake limit」で変える。toolset と alias の `background.auto_wake` があればそちらを優先する。

### 4. ファイルの土台

今の添付は画像 (20 MiB まで) とテキスト (256 KiB まで、プロンプトに埋め込み) だけで、mp3・mp4・zip などは断っている。

- [x] 作業する機械 (Host か Child) にファイルを置き、パスを agent に渡す形の添付を足す。Child へは今の接続 (mTLS の WebSocket) で分割して送る。書き込み先は workspace の範囲か受け取り用のフォルダに限る。 ✅ 2026-12-22 (feature/v260) 書き込み先は受け取り用のフォルダだけ。実機の Windows では未確認。
- [x] 「この機械でビルドして」の流れ: ファイルを送る → その機械の agent を起こす → 成果物を Chat にダウンロードのリンクとして返す。 ✅ 2026-12-22 (feature/v260) 成果物は返答の `file://` リンクから File タブで開き、`Download` で受け取る。通しの動きは実機で未確認。
- [x] 送り元と作業先が同じ機械 (デスクトップアプリと Child が同じ Windows) なら、Host を通さずにその機械の中で渡し、Host には場所の情報だけを送る。 ✅ 2026-12-22 (feature/v260) 使えないときは Host 経由に切り替える。実機の Windows では未確認。
- [x] 決めること: 道具を持たない `openai` driver に送られたときの扱い (初版は断る案)、学習されうる接続に渡してよいか (フォルダの許可と同じ扱いにするか)。Child 同士の直接の受け渡しは後回し。 ✅ 2026-12-22 (feature/v260) `openai` driver は断る。学習されうる接続には、Host ではフォルダ共有の同意、Child ではファイルだけの同意 (`attached files`) があるときに渡す。

### 5. デスクトップアプリ (Windows)

ブラウザだとタスクバーで分かれず埋もれるので、Console Chat を別ウィンドウで開く。画面は作り直さない。Android は後回し。

- [x] Windows の Child の任意部品として `kotoyose-desktop.exe` を足し、インストーラー (NSIS) のチェックで入れる。画面の要らない機械には入れない。常駐せず、開いたときだけ動く (自動起動は設定)。更新パッケージは 1 種類のまま、入っている exe だけ置き換える。 ✅ 2026-12-22 (feature/v260) ピン留めと自動起動は固定の `KotoyoseDesktop.exe` を指す。インストールと更新は Wine で確認。実機の Windows では未確認。
- [x] 表示は wry (WebView2)、点滅は `FlashWindowEx`、数字はタスクバーのアイコンに重ねる絵 (`SetOverlayIcon`)、通知は Windows のトースト。Child にある `tray-icon` / `windows-sys` と合わせる。最初に、今の `x86_64-pc-windows-gnu` のクロスビルドで WebView2 が動くかを試作で確かめる。 ✅ 2026-12-22 (feature/v260) クロスビルドは通る。窓の表示、ログインの保持、トーストは 2026-12-23 までに実機の Windows で確認。点滅と重ね絵は未確認。
- [x] Host に注意件数を持たせる: 承認待ち・質問待ち・未読の完了。会話ごとにどこまで見たかを保存し、ブラウザとアプリで既読をそろえる。 ✅ 2026-12-22 (feature/v260)
- [x] ファイルのドラッグで添付し、同じ機械の Child へ直接渡す (4 の後)。 ✅ 2026-12-22 (feature/v260) 直接渡しは 2026-12-23 に実機の Windows で確認。

### 2.6.1

2.6.0 の実機テストと公開を Kotoyose の Chat だけで進めたときに困ったことと、公開直後に見つかった不具合 (2026-12-23)。

- [x] 停止の誤操作を防ぎ、停止元を残す。始めたばかりの turn が停止 API で止まったが、誰がどこから止めたかの記録が無く、原因を追えなかった。送信ボタンは送信後に同じ位置で停止ボタンに変わるので、直後の短い間は停止を受け付けない。停止の要求は、送信からの時間と操作の種類をログに残す。
- [x] 自動タイトルに、モデルの返事や前置きが入らないようにする。題を決まったタグに入れさせ、その中だけを使う。最初の turn が停止・失敗した会話では、その依頼も題の材料にする。
- [x] 会話の名前を agent が変えられる道具を `kotoyose` MCP に足す。手で付けた名前と同じ扱いで保存する。
- [x] 会話の作業フォルダを固定する。turn ごとに CLI を起動し直し、会話に保存したフォルダへ戻るのが原因 (Kotoyose 側)。agent が次の turn からの作業フォルダを変えられる道具を足し、`start_command` の既定の cwd もそれに合わせる。
- [x] `start_command` が終わった後に、残ったプロセスを止める。止めるのが元の process group だけなので、`timeout` などが作る別の group が残る。環境変数のコマンド ID を目印に探して止める。
- [x] 委譲の結果は、子の最後の報告だけを親に渡す。今は途中の発言がすべてつながって届く。途中の発言は Console で見られるようにしておく。
- [x] 前の turn の裏の作業が残っている会話で、送った文が処理されずに空の返答 (`(empty response)`) で終わるのを直す。再開した CLI が先に返す通知だけの `result` を、turn の終わりと取り違えていた。
- [x] 推論が返答の本文の途中に割り込んで見えるのを直す。伏せ字のために保留した末尾を、本文と推論が入れ替わるときに先に出す。
- [x] 作業フォルダが worktree のとき、フォルダのチップはリポジトリの名前のままにし、worktree の名前を別枠に出す。
- [x] ファイルの直接渡しをやめて Host 経由に切り替えたことを、Console に小さく出す。

#### 生成速度 (`tok/s`) を実際に近い値にする

2026-12-23、Usage の Recent requests で Claude の turn が 919.2 や 2259.8 tok/s と出ていた。分子はプロバイダーが返す turn 全体の出力トークン数なのに、分母 (`turn_metrics.rs` の `compute`) は本文と思考の文字が届いていた時間だけで、道具の引数を書いている時間などが抜けている。

- [x] Claude: 生成時間を、`message_start` の後の最初の `content_block_start` から `message_stop` までの合計で測る。道具の引数と中身の空の思考の時間を含め、道具の実行時間は含めない。子の agent (`parent_tool_use_id` あり) の出力がトークン数に入るかを確かめ、分子と分母の範囲をそろえる。
- [x] `openai` driver: 推論の差分 (`reasoning_content` など) も生成時間に入れる。今は読み捨てているので、推論モデルでは推論のトークンだけが分子に入り、速く出る。
- [x] サーバーが生成時間か速度を返すときは、その値を優先する (llama.cpp の `timings` など)。Ollama、LM Studio、vLLM、DeepSeek が何を返すかは、着手時に実際の応答で確かめる。
- [x] 値の出どころ (サーバーの実測・Kotoyose の計測・文字数からの見積もり) を記録し、Console で見分けられるようにする。Codex と ACP の CLI は、生成の区切りが取れるかを調べ、取れないものは `—` にする。
- [x] 旧方式で記録した行は、区切りの時刻が残っておらず計算し直せないので `—` にする案。`docs/usage-guide.md` の「やや高く表示されることがあります」も直す。

### 2.6.2

- [x] モデル選択を提供元ごとに折りたたむ。提供元 (Claude Code、Codex、Cursor など) の名前をトグルにして、モデルを 1 段字下げする。最初は選択中のモデルの提供元、`Combos`、`Saved` だけを開き、手で変えた開閉はブラウザに覚える。検索中は一致した提供元をすべて開く。 (feature/v262)
- [x] デスクトップアプリの左上の `Kotoyose ⌄` のメニューで、Console と、同じ機械の Kotoyose Child の設定画面を、同じ窓の中で切り替える。Child が動いていなければ自動で起動する。「起動」のボタンや文字は出さない。Chat の一覧の側には置かない (2026-12-23 オーナー指定)。(feature/v262) 実機の Windows でも動かした。Child の画面を出している間は Console のページが無いので、新しい通知は出ない。
- [x] agent が作った画像とファイルを Chat で見せる (2026-12-23 オーナー要望)。返答の `![説明](file:///…)` をその場に画像で出し、ファイルのリンクだけの行を `Download` 付きの札にする。書き方の案内は、添付のある turn だけでなく、Chat の作業フォルダのある turn すべてで agent に渡す。 (feature/v262)
- [x] 会話一覧の未読と要対応の点を、Host の記録から付ける (2026-12-23 オーナー要望)。未読は塗りつぶした緑、承認待ちと質問待ちは黄。これまでは、そのタブが追っていた turn にしか点が付かなかった。 (feature/v262)
- [x] Windows の Child が、更新や再起動の途中で固まることがあるのを直す (2026-12-23 に発生)。CLI の孫プロセスが出力を握ったまま残ると、終了時に裏のスレッドを無期限に待っていた。待つのを 5 秒までにする。 (feature/v262)

### 2.6.3

2.6 で残った運用の穴を埋める (2026-12-24 オーナー了承)。新しい体験は v2.7 に分ける。

- [x] 許可した Child のログを、Host の会話の agent が読めるようにする (読み取りだけ)。Child の設定の `Share logs with the Host` で Child ごとに許し、既定は off。`kotoyose` MCP の `read_child_log` で、Child アプリとデスクトップアプリの記録の末尾を読む。秘密の値は Child と Host の両方で伏せる。 (feature/v263) 実機の Windows では未確認。
- [x] Claude 自身の裏実行 (`run_in_background`) などで始めたプロセスを、CLI を閉じるときに止める。Bash は CLI と別の process group で動くので、環境に付けた印で探す (Linux だけ)。 (feature/v263)
- [x] Linux の Child でも、`start_command` の終了後に別の process group へ移ったプロセスを止める。Host と同じ処理を共通にした。 (feature/v263)
- [x] agent が `Read` で開いた画像ファイルを、道具の行から見られるようにする。 (feature/v263)
- [x] 長い処理の裏実行を `start_command` に寄せる (2026-12-24 オーナー了承)。Claude 自身の裏実行は turn の終わりで止まり、Commands の一覧にも出ないため。上の「CLI を閉じるときに止める」は後始末で、こちらは始めさせない側。 (feature/v263)
  - `start_command` を使える会話だけ、CLI を `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1` で起動し、`start_command` と `command_status` を `anthropic/alwaysLoad` で最初から見せ、システムプロンプトに短い案内を足す。
  - CLI 2.1.357 で確かめた動き: `Bash` と `Agent` の `run_in_background` が消え、制限時間を超えた `Bash` は裏へ移らずに失敗する。`Monitor` と `Workflow` の裏実行は残る。
  - 残り: 委譲された子の turn には `start_command` が無く、子が裏で始めた試験は結果を待たずに終わる。Codex などの裏実行も別に調べる。
- [x] 入力欄の上の worktree の名前を、隣と同じチップにして、そこで worktree を選び直せるようにする (2026-12-24 オーナー要望)。一覧には branch も出す。Host と Child が `.git` のファイルを直接読み、Place の roots の中にあるものだけを扱う。 (feature/v263)
- [x] フォルダを選ぶ一覧の `Recent` で、リポジトリと worktree を 1 行にまとめる (2026-12-24 オーナー要望)。一覧の中のトグルは一度入れたが、入力欄の worktree のチップに一本化して消した。フォルダを開いていく画面と Place の名前は変えない。 (feature/v263)

### 2.6.x の候補

- [ ] 道具が返した画像のうち、ファイルの無いもの (ブラウザの MCP のスクリーンショットなど) を、道具の行から見られるようにする。今は画像の中身を記録に残していないので、置き場と消す時期を決めてから。

## v2.7 — Chat の体験を広げる

やることメモ、サイドチャット、スマートフォンでの利用。上から順に作る (2026-12-24 オーナー了承)。3 つとも feature/v270 で実装済み。**v2.7.0 で公表する (2026-12-25 オーナー決定)。**`/v1` のツール中継 (「2.5.x の候補」の 2.5.10) は Chat と別の系統なので、v2.8 か独立した小さい版で扱う。

- [x] やることメモ (会話ごとの 1 枚)。内容は「Chat の追加案」を参照。 ✅ 2026-12-24 (feature/v270)
  - 決めたこと: 書くのは親の agent と利用者だけ。agent は利用者の項目の状態だけを変えられる。完了は新しい 50 件を残す。毎 turn の文脈には入れず、`read_memo` で読ませる。道具は委譲を許した会話の agent だけに出る。
  - 残り: 項目から元の発言へのリンク。項目は turn の ID を持つが、画面の履歴に turn の ID が無い。
- [x] サイドチャット。内容と決めることは「Chat の追加案」を参照。 ✅ 2026-12-24 (feature/v270) 本物の Claude (Host) で、実行中の質問・続きの質問・削除まで確認。
  - 決めたこと: 元の会話ごとに 1 本で、続けて話せる。作業フォルダは元の会話に固定し、道具はファイルの読み取りと Web 検索だけで、続きの質問には元の会話が進んだ分も渡す (2026-12-25 オーナー要望。初めは道具なしで、最初の質問までの会話だけだった)。モデル・effort・接続は元の会話の値で始め、選び直せる (2026-12-24 オーナー要望。初めは固定だった)。
  - 残り: Codex と ACP の CLI (道具なしで動かす方法が無い)、Child の会話、学習されうる接続での同意。消した会話の CLI の記録が取り込みで戻り得る (通常の会話も同じ)。
- [x] スマートフォンでは、今の Chat を PWA としてホーム画面に置く (2026-12-23 オーナー決定)。Host までの接続は利用者が Tailscale などで用意し、Kotoyose はポートの開放や中継を持たない。ホーム画面への追加と通知には HTTPS が要るので、`tailscale serve` などで証明書付きの URL を作る手順を載せる。作るもの: manifest とアイコン、最小の service worker、狭い画面の見直し、承認待ち・質問・完了の Web Push。 ✅ 2026-12-24 (feature/v270)
- [ ] 実機の Android と iOS で確かめる: ホーム画面への追加、Push の到達 (本物の push サービスへはまだ送っていない)、通知を押したときの動き、ソフトキーボードと入力欄。
- [x] デスクトップアプリが、Child の更新の後に自分で再起動する (2026-12-24 オーナー要望)。失うものが無く前面に無いときは自動、それ以外は `Restart` ボタン。 ✅ 2026-12-24 (feature/v270) 実機の Windows では未確認。

### v2.7.0 のリリースと公表の準備

- [ ] 実機の確認を終える (やることメモの `[確認]`)。
- [x] リポジトリを `waigoma-labs/kotoyose` へ移す (オーナーが GitHub で行う)。 ✅ 2026-12-25
- [x] 配布元の名前を `waigoma-labs/kotoyose` に変える: Host と Child の更新の取得元、Updates 画面のリンク、`.env.example`、文書、skill の plugin。 ✅ 2026-12-25 (feature/v270) 2.6.3 以前の Host は画面から更新できないので、手で入れ替える手順を利用ガイドに載せた。
- [x] 全履歴に `Co-authored-by` を足し、Gmail が出ている 2 件の作者を `users.noreply` に直す。履歴を書き換えるので、バックアップを取り、開いている worktree をまとめてから強制 push する。 ✅ 2026-12-25 マージ済みの PR #4 の参照には古い commit が残る。
- [ ] GitHub の設定: `accepted` ラベル、PR の同時数の上限、脆弱性の非公開報告。`contribution-gate` を試しの PR で確かめる。ラベルと非公開報告は 2026-12-25 に設定済み。小さな PR は Issue なしで受けるように緩めた (同日オーナー決定)。
- [ ] 版を 2.7.0 に上げてリリースし、2.6.3 から手順どおりに入れ替えられることを確かめる。
- [ ] 紹介動画 (`feat/promo-video`) の最後の URL が移転先になっていることを確かめて公表する。

## v2.7.1 — 初めての人が使い始められるようにする

2026-12-25 オーナー提案。v2.7.0 とは別のセッションで作る。いまは配布版を展開し、`config.yml` と `.env` を手で書かないと始められず、使い方が分かるまでに時間がかかる。1〜4 を v2.7.1、5 は 1 の後の版に分ける案 (分け方は未決定)。

- [ ] 1. SQLite を既定の保存先にし、アプリの設定で PostgreSQL も選べるようにする。
  - 今の状態: `DATABASE_URL` が無いとメモリに保存し、再起動で会話が消える。`crates/kotoyose-storage` は PostgreSQL とメモリの 2 通りで、SQL の呼び出しは 200 か所以上。`jsonb`、`ANY(配列)`、`DISTINCT ON`、`LATERAL`、`pg_advisory_xact_lock` など PostgreSQL だけの書き方を含む。
  - 守ること: 今の PostgreSQL の利用者は、何もしなくても今のまま動く。メモリ保存は試験用に残す。同じ試験を両方の DB で流す。
  - 決めること: DB の選択を置く場所 (DB の中には置けない)。切り替えるときのデータの引っ越しと再起動。SQLite のファイルのバックアップ。
- [ ] 2. CLI だけの環境に、`curl … | bash` の 1 行で入れられるようにする (Claude Code などのインストーラーと同じ形)。Child を先に作り、Host にも用意する。
  - 今の状態: Linux の Child は、tar.gz を手で取得・照合・展開し、中の `install-linux.sh` を実行する。足すのは、機種の判定、取得、SHA-256 の照合、展開と、その呼び出し。
  - 案: Console の `Enroll a child` で、登録コード入りの 1 行をコピーできるようにする (コードは単回使用、5 分で期限切れ)。
- [ ] 3. 初回の案内画面。入っている CLI を見つけ、ログイン、フォルダ選び、最初の会話まで進める。`config.yml` を手で書かなくてよいようにする。スマートフォンの通知の有効化もここで案内する (設定の中にあり、オーナーも気づかなかった)。
  - 今の状態: `places` の無い `config.yml` では、接続を足しても Chat が `Choose a place` で止まり、フォルダの一覧から `This machine` を選んでも進めない (2026-12-25 に画面で確認)。README の手順は `places` を書く形にした。最初の接続を足したときに、Host の place も作る。
- [ ] 4. Chat のモデル名の近くに、選んだモデルの接続の利用枠を簡易に出す。データは Dashboard の Quota と同じものを使う。
- [ ] 5. Windows だけで使う人のために、Host を Windows に入れられるようにする。
  - 今の状態: 配布しているのは Child とデスクトップアプリだけ。`cargo check -p kotoyose-server --target x86_64-pc-windows-gnu` は通る (2026-12-25、警告 7 件)。起動と動作は未確認。
  - 要るもの: インストーラーで Host を選べるようにする、常駐と自動起動、実機の確認、Unix 専用の機能の扱い (`place: isolated` は `bwrap` を使うので Linux だけ)。1 の SQLite が先にあると、PostgreSQL を入れずに済む。
- [ ] 利用ガイドの入り口を、初めての人が順に進める形に書き直す (README は v2.7.0 で書き直した)。

公表は v2.7.0 で行う (2026-12-25 オーナー決定)。初めての人が SQLite やインストーラーの前に触ることになるので、README のクイックスタートに、試すための構成であることと PostgreSQL が要ることを書いてある。

### 次の候補 (2026-12-24 オーナー提案。`(v2.8)` 以外は版が未定)

- [x] Child の更新を、Host の画面からまとめてかけられるようにする (2026-12-25 オーナー提案。v2.7.0 で実装)。
  - 今の状態: Host は自分と同じ版のパッケージを自動で取り込んで各 Child へ知らせるが、入れるには Child ごとに設定画面でボタンを押す必要がある。
  - 案: `Machines › Children` に、各 Child の版と `Update` / `Update all` を出す。Child は動いている turn とコマンドが終わるのを待って入れ替わる。取得・照合・失敗したときの扱いは、今の `app-update/1` の流れを使う。
  - 守ること: Host を乗っ取られると Child で任意のプログラムを動かされるので、許可は Child 側の設定で持つ (Host の設定だけで Child の許可を広げない方針のまま)。
  - 注意: Child 側にも受け口が要るので、対応版を入れるまでは 1 台ずつの更新が残る。早い版に入れるほど、回る回数が減る。
- [ ] Host の更新で、動いている会話を失わないようにする (2026-12-25 オーナー提案。1 と 2 は v2.7.0 で実装。残りは 3)。CLI は Host の子プロセスで、入出力・承認・委譲の状態も Host のメモリにあるので、Host を入れ替えると止まる。段階に分ける。
  - 1. 画面の `Restart when idle`。リリース版の更新には、作業が終わるのを待って再起動する仕組みが既にある (Settings › Updates)。同じ待ち方を、手で置いたビルドの再起動にも使う。
  - 2. 更新で止めた turn を、起動後に CLI のセッションから自動で再開する。下の利用制限の自動再開と同じ土台で作る。実行中だった道具は途中で切れるので、再開した agent に確かめさせる。
  - 3. CLI を動かす部分を別のプロセスに分け、Host だけを入れ替えて繋ぎ直す。会話は止まらないが、承認・MCP の中継・委譲・途中の出力の引き渡しと、systemd の `KillMode` の見直しが要る大きな変更。1 と 2 で足りなければ設計する。
- [ ] Host の引っ越しを、画面かコマンドで一度にできるようにする (2026-12-25 オーナーの質問から)。DB のほかに、`~/.local/share/kotoyose` (Child の証明書と登録簿、Secrets の鍵、CLI のログインと会話の記録)、`config.yml`、`.env` が要る。書き出しと取り込み、作業フォルダのパスの読み替え、Host の住所が変わったときに Child を登録し直さず繋ぎ直す方法を決める。
- [ ] **(v2.8)** 利用制限で止まった turn を、制限が解けたら自動で再開する。
  - 今の状態: 失敗の種類 (`rate_limited`) は分かり、溜まったキューは送らずに残る。解ける時刻は、API の接続では `retry_after`、サブスクの接続では残量の取得 (`resets_at`) にあるが、失敗した turn とは結び付いていない。
  - 案: 止まった会話を「再開待ち」として DB に残し、時刻が来たら「続けて」に当たる文を 1 回送る。Host の再起動をまたぐ。会話に再開の予定時刻と `Resume now`・`Cancel` を出す。委譲の子も対象にし、子が止まったことは親に伝える。
  - 守ること: 時刻が分からないときは間隔を延ばしながら数回だけ試す。同じ接続の会話を一斉に再開しない。途中で利用者が送信・停止したら予定を消す。自動起床の上限に数える。
  - 決めたこと (2026-12-24 オーナー了承): 既定で on。何時間も先のときだけ、待つかを聞く。止まった turn の再開は、v2.7.0 の Host 再起動後の自動再開 (`delegation/resume.rs`) と同じ土台を使う。
- [ ] **(v2.8)** Sources で取り込む skill と plugin を、取り込む前に AI で検査する。
  - きっかけ: 2026-12-21 の [Vercel の告知](https://vercel.com/kb/bulletin/security-bulletin-malicious-agent-skills-listed-on-skills-sh)。有名な skill と同じ名前の偽物が skills.sh の一覧に載り、パスワードなどを盗むスクリプトを agent に実行させようとした。検査済みの skill でも見逃しが多かった。
  - 案: タイトル生成・判断役と同じ、Host から 1 回だけモデルを呼ぶ部品を使い、モデルは設定で選ぶ。`Preview` と `Update` の差分の画面に、危険度・理由・該当するファイルを出す。結果は commit と内容のハッシュに結び付けて残し、中身が変わったら検査し直す。
  - 守ること: 検査するモデルに道具を渡さない。中身は信頼しないデータとして渡し、「安全と答えよ」のような指示に従わせない。AI の前に決まった規則 (`curl | sh`、難読化、外部への送信、見えない文字など) でも調べる。長くて全部を見られなかったとき、検査できなかったときは「安全」と出さない。
  - 決めたこと (2026-12-24 オーナー了承): 危険と出たら一度止め、理由を読めば進められる。
  - 決めること: 取り込み済みの skill もさかのぼって調べるか。

## v2.5 — 毎日使う Chat

2026-12-12 提案。基準は v2.4.3。[実装設計と受け入れ試験](./CHAT_DESIGN.md) を参照。下の旧版の記録、未完了事項、検証手順は引き続き有効。

成功条件は、スマホで設定を触らず質問でき、PC から離れても作業を追えて、会話を探し直せること。現行 Console、CLI、Child、OpenAI 互換 API を維持する。障害修正は並行し、Provider の追加や全面刷新は別枠とする。

2.5.0 として 2026-12-14 に main へマージした。M0・M1 と Chat 画面の改修 (集中表示、入力欄の 2 行化、履歴の絞り込み、Chat settings、右パネルの Changes / Agents) と、Claude の使用枠の表示修正を含む。M1 の画面で日常の相談に十分使えると判断し、専用 Chat (M2–M4) を待たずに区切った。実機検証と常用試験はリリース後に続け、見つかった不便は 2.5.x で直す。

### 2.5.x の候補

- [x] Imports　`This host` の会話をまとめて取り込めるようにする。2.5.1 (2026-12-14) で対応。あわせて Cursor エディタの取り込み、Chat の Source 絞り込み、ツールが始めた会話の Automated への振り分け、子機 Collect のページ送りを入れた。
- [x] 2.5.2　Provider を削除すると、モデルの接続指定に残った名前で設定の検証が失敗する問題を直す。2.5.2 (2026-12-14) で対応。
- [x] 2.5.2　子機の更新パッケージを、Host が自分と同じ版の GitHub Release から取得して配布する (手での配置を不要にする)。2.5.2 (2026-12-14) で対応。
- [x] 2.5.2　同梱 skill を Claude Code の plugin と Sources の両方から入れられるようにする (`.claude-plugin/marketplace.json`、委譲の skill の公開、設定の全項目を扱う `kotoyose-config`、skill の配線を扱う `kotoyose-skills`)。
- [x] 2.5.2　モデルの得意分野 (`models.<ref>.strengths`、種類ごとの 1〜5 の点数) を `list_agents` と Console の Models に出す。課題を解かせて採点するベンチマークは、この後に別に計画する。
- [x] 2.5.3　Chat の会話一覧を速くする。2.5.3 (2026-12-14) で対応。絞り込み (Source / Mine / Automated / 検索)・会話ごとのまとめ・並べ替え・ページ分けを SQL に移し、タイトルと設定はページの会話分だけまとめて取る (以前は 1 ページごとに全ターンを読み、会話ごとに問い合わせ、ブラウザで絞って最大 5 ページを追加で読んでいた)。分類ルールはブラウザが毎回 API の引数で送り、ルールの画面の件数は全会話を数える `/admin/session-facets` から取る。検索は日時やトークン数の文字列に当たらなくなった。本番の写し (9,013 ターン / 2,783 件、PostgreSQL 18) で 1 ページ 50 件が約 1.4 秒から約 45 ms、検索が約 1.4 秒から約 170 ms になった。初回起動時の列と索引の追加は約 1 秒。
- [x] 2.5.4　Sources の GitHub トークンの既定値。✅ 2026-12-15 取り込み元にトークンの指定がないとき、Sources 画面で選んだ 1 つの Secret (`settings.sources_github_token`) を使う。Secret が見つからないときはトークンなしで続け、名前だけを警告に出す。
- [x] 2.5.4　Sources の Check all の問い合わせを減らす。✅ 2026-12-15 1 回の Check all の中で、同じリポジトリのカタログ・既定ブランチ・先頭のコミットの読み取りを使い回す (トークンごとに分け、失敗も使い回す)。
- [x] 2.5.4　API キー周りの改修。✅ 2026-12-15 無料・互換エンドポイントのプリセット (OpenAI 互換 7 件、Claude Code の Anthropic 互換 5 件)、接続ごとの複数キー (`auth.keys`) と切り替え (429 はそのモデルだけ次のキー、402 はキー全体を休ませる、401/403 は進まない)、combo の候補での接続とキーの指定、Claude Code の接続ごとの環境変数 (許可リスト)、キーごとの残量 (応答ヘッダーと OpenRouter の `/api/v1/key`) と Console の Keys の表。公式クライアントを装う中継は ADR-0002 により入れない。
- [x] 2.5.4　Models と各 CLI のモデル一覧の同期。✅ 2026-12-15 codex・claude・cursor・agy の CLI が出すモデル一覧で Models を更新し、一覧から消えたモデルは消さずに「not supported」として選択肢から外す。NVIDIA の一覧から会話に使えないモデル (埋め込み・安全判定など) を除く。
- [x] 2.5.4　Chat のフォルダまわり。✅ 2026-12-15 フォルダの選択に「No folder」を足し、フォルダを使わない `openai` driver のモデルではフォルダなしで送る。学習に使われる接続 (API キーのものに限る) では、会話ごとに許可したときだけ、そのフォルダとフォルダ内のファイル編集 (コマンドの実行はなし) を渡す。New folder で作ったフォルダをそのまま選ぶようにし、`~` で書いた Place の場所も展開する。
- [x] 2.5.5　OpenAI 互換の API キーの接続を、Claude Code から使えるようにする。✅ 2026-12-16 `driver: claude` の接続に `auth: { kind: bridge, connection: <openai の接続> }` (Console では Through Kotoyose) を書くと、Claude Code は Host の `/v1/bridge/anthropic` へ向かい、Host が Anthropic Messages と OpenAI Chat Completions を相互に変換して、変換先の接続を利用者自身のキーで呼ぶ。外部の中継 (9router・LiteLLM) は要らない。ターンごとの一時トークン (`kyb_`) と Host と同じマシンからの呼び出しだけを受け付け、`provider` と `data_policy` は変換先に従う。学習されうる変換先は隔離実行で、会話ごとの記録 (transcript だけ) を残して 2 ターン目以降も続ける。ネイティブ版 Claude Code を隔離の許可リストに足した。あわせて、学習されうる接続への引き継ぎ (同じ提供元なら自動、それ以外は 1 回ごとの承諾)、承諾の欄を入力欄の上の帯にまとめ、承諾するまでフォルダを選べなくした。制限された turn では Claude Code に Bash を出さない。404 / 410 を返したモデルを選択肢から外す。
- [x] 2.5.6　Child まわりの issue 2 件。#1: Linux の Child を systemd で常駐させていると、`kotoyose-child-app ui` が何も出さずに終わる (URL を `ui` を実行した端末へ返して出し、ブラウザも呼んだ側で開く。WSL では `wslview` か `cmd.exe /c start` で開く)。#2: 登録コードの住所 (入力例を Host の実際の待ち受けポートに合わせる、発行したコードの住所を画面に出す、ループバックの住所なら警告する、Child の接続エラーに住所とヒントを入れる、コードは省略表示とコピーボタンにする)。 ✅ 2026-12-16 #1: 常駐中の Child が `ui` を実行した端末へ URL を返し、その端末でブラウザを開く (WSL は `wslview` / `cmd.exe /c start`)。#2: Enroll a child に既定の住所・接続先・有効期限・ループバックの警告・コピーのボタン、Child の接続エラーに住所とヒント。あわせて、ターンの実行時間の上限を既定 300 秒から 3600 秒へ延ばし、`settings.turn_timeout_seconds` と Settings › Limits の Turn run time で変えられるようにした。Chat のサイドバーにプロジェクト見出しの整理と会話の右クリックメニュー (新しいタブ・名前変更・リンク・移動・Fork・ID・削除)、Claude Code から取り込んだ会話を同じフォルダ・モデルならネイティブに分岐して続ける機能を足した。
- [x] 2.5.7　Chat の改善 (オーナーが使ってみての要望)。プロジェクトなどで開いた New Chat の下書き (入力・添付・選択) を、別の画面へ移っても残す。返答の表示を Claude と同じ時系列の並び (文章 → 考え・道具 → 文章) にし、返答は幅を広げて吹き出しの背景をなくす。送った画像を縮小表示し、押すと大きく見られる。Claude の `AskUserQuestion` と Codex の `request_user_input` を質問カードで答えられるようにする (自動では答えない)。承認のプリセットに Auto を足す (Claude は `--permission-mode auto`、Codex は `approvalsReviewer: auto_review` で、各社の AI が危険と判断したものだけ承認カードに来る。ACP の Cursor・Grok・Antigravity は 2026-12 時点で auto のモードを出していないので非対応と表示し、`auto` のモードを出したら使う)。Claude・Codex・ACP の CLI で画像を送れるようにし、途中の上限 (HTTP 2 MB・CLI へのパイプ 1 MiB・Child のフレーム 1 MiB) を広げる。 ✅ 2026-12-18 上記に加え、質問カードは ✓ の選択肢・Other の枠内入力・‹ › で 1 問ずつ (最後だけ Submit)、続く Thinking と道具の行を 1 行に畳む、動いている間の進み具合の行、承認・質問のカードを届いた位置に残す、既存の会話の下書きも残す、入力欄を空のとき 1 行にする、を入れた。終わった turn の Activity をタブの間だけ残すキャッシュは次に回す。
- [x] 2.5.8　Kotoyose のリファクタリングと速度改善。✅ 2026-12-20 チャットの候補選択と接続処理を分離し、出力の秘匿に使う照合順や正規表現を再利用する。所有者ごとの履歴選択、キーの切り替え、分割された出力の秘匿を回帰テストで確認した。
- [x] 2.5.8　Host と Child の履歴取り込み。✅ 2026-12-20 重複確認と完了行の保存を最大 64 件ずつまとめ、旧形式の会話キーと同じ収集内の再送も照合する。Child 由来のタイトルにも本文と同じ秘匿処理を適用した。
- [x] 2.5.8　履歴の保存と取得。✅ 2026-12-20 イベントを一括保存し、差分取得では新着だけを読む。管理画面の統計は本文を読み出さずに時間帯ごとに集計する。履歴の引き継ぎでは所有者ごとに分岐を区別したまま一括取得する。メモリと PostgreSQL 18 の両方で確認した。
- [x] 2.5.8　履歴のエクスポート。✅ 2026-12-20 サブエージェントを除外してからページを区切り、上限の 100 件を指定しても次のページがあるかを正しく返す。
- [x] 2.5.8　Chat のストリーム表示。✅ 2026-12-20 続けて届いた本文は画面の描画に合わせてまとめ、承認・停止・完了はすぐに反映する。既に表示したツールの見出しや、別の会話の状態を差分ごとに作り直さない。通信の途中で分割された大きなイベントは、受信済みの部分を繰り返し読まない。
- [x] 2.5.8　画像付きの送信と実行準備。✅ 2026-12-20 画像の検証を小分けにし、保存済みの本文・添付や Host の skill のコピーを減らした。子の進捗が先に届いた場合も、親で選ばれたモデルと再開先を保存する。
- [x] 2.5.8　開発時の待ち時間の短縮。✅ 2026-12-20 統合テストを機能ごとにまとめ、差分ビルドのリンク回数を減らした。Child の更新通知とモデル一覧のタイムアウトはテスト内の時計を進めて確かめ、Cursor のテスト用データはまとめて書き込む。
- [x] 2.5.8　Host と Child の履歴取り込みのストリーム処理と送信計測。✅ 2026-12-20 JSONL を 1 行ずつ処理して圧縮ファイルの展開上限とタイトルの選択順を維持し、更新時刻とサイズが同じ間は Codex の `session_index.jsonl` の索引を再利用する。Child の収集では追加分のバイト数で送信単位を決め、上限付近の日本語・改行・切り詰めでも送信データの再 JSON 化を避ける。
- [x] 2.5.9　Chat のファイル表示。✅ 2026-12-21 返答の `file://` リンクを右パネルの File タブで開く。Host と Child の Place の roots 内だけ、1 MiB まで、読み取り専用。開いたファイルは実パスで roots を確かめ直す (Linux・macOS・Windows)。色付け・折り返し・Markdown の描画切り替えあり。
- [x] 2.5.9　モデル選択とプロジェクト一覧の整理。✅ 2026-12-21 Older を閉じたトグルにして字下げ、開くと選択中のモデルへスクロール。プロジェクトの折りたたみとドラッグ並べ替え (`PUT /admin/project-order`)、行を 1 行に、プロジェクトごとに 5 件と Show more。
- [x] 2.5.9　Claude Code と Codex をマシンの設定から切り離す。✅ 2026-12-21 Claude は `--setting-sources ""`・`--strict-mcp-config` で、作業フォルダの CLAUDE.md だけ `--add-dir` で読む。委譲が使える turn では `Agent` を禁止 (Child にも届ける)。Codex は thread の config で hook を止める。MCP・plugin・skill まで切るには接続の `home` に専用の CODEX_HOME を指定する。
- [ ] 2.5.10　`/v1/chat/completions` で、呼び出し側のツールをそのまま中継する。Kotoyose を API キーの一元管理の口 (9router のような役割) として使い、dsh などの外部のツールが自分の道具を Kotoyose 経由で動かせるようにするため。今は `tools` を読み込んで捨て、メッセージも `role` と `content` しか持たないので、`tools`・`tool_choice`・`tool_calls`・`tool_call_id` (道具の結果) を通せるように広げ、ストリームでも `tool_calls` を返す。道具を実行するのは呼び出し側で、Kotoyose は実行しない (openai driver に道具を持たせない方針はそのまま)。中継できるのは API キーの openai 接続 (`api_key` / `local_llm`) だけ。combo は中継できる候補だけに絞り、1 つも無ければ 400。サブスクの接続 (Claude Code・Codex・Cursor などの CLI) と bridge の接続に `tools` 付きで来たら 400 で断る。理由: CLI は道具を自分で実行し、外から渡した道具の呼び出しを返さないので、中継するにはサブスクのログインで非公開の API を直接呼ぶしかない。Anthropic は Free / Pro / Max の認証情報で要求を中継することを禁止している (https://code.claude.com/docs/en/legal-and-compliance)。Cursor も非公開の口への中継は規約違反としている。OpenAI (Codex) は公式の方針が見つからない。ADR-0002 (公式クライアントを装う中継を入れない) とも合う。キーの切り替え・cooldown・combo のフォールバック・履歴は通常の turn と同じに効かせる。
- [ ] 2.5.10 以降　`/v1` の `model` に `<接続>/<モデル>` も書けるようにする (alias を作らなくても、登録した API キーの接続の全モデルを使える形。9router と同じ指定のしかた)。client の権限に「使ってよい接続」を足し、`/v1/models` にも並べる。サブスクの接続は対象にしない。

### Chat の追加案 (2026-12-18 オーナー提案、版は未定)

長い作業やサブエージェントの運用中に、本筋を止めずに聞けることと、流れていった大事なことを後から拾えることを目的とする。どちらも 2.5.0 の右パネル (今は Changes と Agents) にタブとして足す。

- [x] (v2.7 で実装) サイドチャット (Claude Code の `/btw` のような脇の質問)。今の会話の文脈を引き継いだまま、右パネルで別に質問できるようにする。質問と返答は元の会話に入れず、元の turn が動いている間も使える。
  - 土台は既存の Fork (ネイティブの分岐と、記録からの引き継ぎ)。会話一覧には別の会話として並べず、元の会話にひも付ける。
  - 初版の案: 道具なし (読むだけ・答えるだけ) とし、同じフォルダを元の turn と同時に書き換えないようにする。役に立った返答は、ボタンで元の会話の入力欄へ送れるようにする。
  - 決めること: 1 問ごとに消すか、続けて話せて残るか。モデルは元の会話と同じに固定するか、軽いモデルも選べるようにするか (変えるとキャッシュが効かず、文脈の全量を読み直す)。
  - 着手前に確かめること: 今の Fork は終わっていない turn を落とすので、実行中の turn の途中経過をどこまで渡せるか。CLI ごとに、実行中のセッションを分岐できるか。
- [x] (v2.7 で実装) やることメモ (常に更新される、会話ごとの 1 枚)。サブエージェントの結果待ち、ユーザーの判断待ち、後回しにしたこと、気を付けることなど、チャットが流れると見失うものを右パネルに残す。artifact のような作りっぱなしの成果物ではなく、同じ 1 枚を書き換え続け、いつ開いても今の状態が見えるようにする。
  - 項目は、種類 (やること / 判断待ち / 知っておくこと)・状態 (未完了 / 完了)・書いた agent・元の発言へのリンクを持つ。ユーザーも追加・編集・完了・削除ができる。未完了の件数を右パネルのボタンに出す。
  - 書き込みは、委譲の道具と同じ `/v1/mcp` にメモの道具を足し、agent が作業の中で更新する案を第一候補とする。サーバーに会話ごとに保存し、別の端末や次の turn でも同じものを見る。
  - 参考にした Claude Code の You Should Know は、別の agent が会話を定期的に読み直し、見落としそうなことを入力欄の上に一時的に出すもの。見張り役の agent は読み直しのたびに費用がかかるので、初版には入れず、agent の書き漏れが多いときに足す。
  - 決めること: 委譲先の agent に親の会話のメモへ直接書かせるか、親だけが書くか。完了した項目をいつ片付けるか。メモの内容を毎 turn 文脈に入れるか、道具で読ませるか。
  - 着手前に確かめること: MCP を渡さない turn (読み取り専用、学習されうる接続など) での扱い。「v2.4 以降の候補」の共有タスクボード (agent 同士が作業を分け合うもの) とは目的が違うが、保存の形を共用できるか。

### M0–M1　既存 Console 内で手触りを検証

- [x] M0　既存テストと代表データで比較基準を固定する。履歴に自動実行が混ざるケース、IME、切断復帰を含む。
  - [x] 実装完了 (2026-12-13)　710 件の代表データ、IME・新規送信・既定承認の基準テスト、狭幅と PC の撮影スクリプト (`tests/smoke/chat-shots.mjs`)。
- [ ] M1　管理者限定で切り替え可能な集中表示を試す。履歴を一本化し、新規入力、検索、実行先確認を片手で行えるようにする。
  - [x] 実装完了 (2026-12-13)　Chat ページ内の集中表示 (Focus / Console で切り替え)、履歴の Mine / Automated / All、自動実行の表示名、送信キーの設定、Options の折りたたみ、既定 alias (新規画面の直近 3 件は 2.5.0 の前に外した)。検証用 Host の実ブラウザで送信・停止・再接続・Fork・Rewind・プロジェクト操作を ON / OFF とも確認。
  - [ ] 実機検証　Android と PC の実機、日本語 IME での変換確定、ソフトキーボード表示中に送信ボタンが隠れないこと (`100dvh` と Auto の送信判定)、物理キーボード付きタッチ端末の Enter 送信、承認カードの表示と許可。
  - [ ] 3 日間の常用試験　実際の相談で試す。操作が減らない場合は画面と初期値を修正してから独立版へ進む。
    - 記録する項目: 相談の総数、そのうち Kotoyose で始めた件数、他アプリへ移った回数と理由、送信前に設定 (モデル・フォルダ・承認) を変えた回数。
    - 既知の制限: 分類ルールと既定 alias は端末ごとの保存で、M3 でサーバー保存へ移す。絞り込みは 2.5.3 からサーバーで行う (ルールは一覧の要求ごとに引数で渡す)。

### M2–M4　専用 Chat を公開 (2.5.0 から分離。v2.6 では Windows のデスクトップアプリを先に作り、所有者別の API と Android は後で判断)

アプリ化 (Android のホーム画面からの起動、PC アプリ) はここに含む。自分ひとりで使う範囲なら、所有者別の API (M2) より先に、今の Console Chat を PWA としてホーム画面に置く方法も検討する。

- [ ] M2　所有者を限定したブラウザ用 API を追加。既存の実行管理に接続し、別所有者からの閲覧・操作拒否をテストする。
- [ ] M3　専用 Web 画面で会話、添付、履歴、承認、停止、復帰、下書きが一巡する。管理権限なしで動作する。
- [ ] M4　Android のホーム画面起動、PC との往復、更新と切り戻しを確認。実行中の次の指示を保持できる。
- [ ] 公開判定　設計書の必須試験を通し、7 日間の試用結果と未対応機能を利用ガイドに記録。既定の入口変更は別途判断する。

### v2.5 後の判断

| 実際に残った不便 | 次の候補 | 採用判断 |
| --- | --- | --- |
| 毎回同じ背景を説明する | memory-gateway のプロジェクト別参照 | 参照元の表示・解除とモデル送信先の選択ができる |
| 実行中の補足を送り忘れる | 永続キュー、対応 driver の途中指示 | 二重実行・権限変更・停止時の試験に通る |
| PC の画面や選択範囲を渡すのが遅い | Tauri と共通 Web UI | OS 固有操作で手順を減らせる |
| IDE から離れる回数が多い | Kotoyose を ACP Server として提供 | 対象クライアントで承認と取消が成立する |

### 委譲先の得意分野 (あとで検討する分)

得意分野を `models` に書いて lead の判断材料にするところまでは、2.5.2 で入った (点数は手で書く)。次に作るのは、点数を測る仕組みである。

- [ ] 得意分野のベンチマーク: モデルに課題を解かせ、成果物を採点役のモデルが観点ごとに採点し、結果を `strengths` へ反映する。課題の束、実行、採点、結果の画面、反映の操作を含む。計画はこれから作る。
- [ ] 管理 API の catalog と Console の Models が、`models` のキーを provider の別名 (`anthropic/…` と `claude/…` など) で書いた上書きを引けない問題を直す。委譲のカードは別名をたどって引けるので、同じ引き方にそろえる。ベンチマークの反映と一緒に扱う。

次の項目は範囲が大きいので、その後に判断する。

- [ ] 委譲先の自動選択: `ask_agent` / `start_agent` に、相手を名指しせず仕事の種類だけを渡す指定を足す。チームの枠と承認の上限の中で、得意分野の点数とコストから選ぶ。
- [ ] 判断専用モデル (Jev など) による選択: 候補の一覧を渡し、選択と確信度だけを受け取る。ローカルで動かす形と API の両方を候補にする。未設定・障害・確信度が低いときは、点数とコストの計算に戻る。着手前に API の仕様を一次資料で確かめる。
- [ ] 公開ベンチマーク (Artificial Analysis など) の値を、参考値として取り込む。
- [ ] 実際の委譲の完了率と所要時間を、点数とは別の軸としてモデルごとに集計する。

## v2.0.0 (Pure Rust) の到達点

Host と Windows / Linux Child を単一 Cargo workspace に統合しました。
Python ランタイムと同梱 Python を除去し、TLS は OpenSSL に依存しない `rustls` を使います。

- [x] `kotoyose-domain`: Config v2、配置、権限、検証。
- [x] `kotoyose-protocol`: API、SSE、Host / Child 通信、provider 宣言。
- [x] `kotoyose-storage`: PostgreSQL、会話取り込み、暗号化 secret、API key。
- [x] `kotoyose-runtime`: Claude / Codex / ACP / OpenAI 互換 driver と隔離。
- [x] `kotoyose-server`: axum API と `assets/console/` の埋め込み Console UI (`/admin/ui`)。
- [x] `kotoyose-cli`: v1 移行と v2 検証。
- [x] `kotoyose-child-app` v2.0.0: Pure Rust、14 MB Windows インストーラー、Linux 配布、mTLS WebSocket (`:8443`)、`app-update/1`。
- [x] `Operation::Turn` / `Status` / `Quota` / `SessionCollect`。
- [x] Claude / Codex / Grok Build / Antigravity の Host / Child quota probe、Cursor status probe。
- [x] Linux `bwrap` の `--unshare-all --share-net --cap-drop ALL`、Host secret を除外する binary/tool ro-bind。
- [x] 明示的な `Surface::Full` 認可、Child unrestricted 承認の検査。
- [x] `/admin/browse` と `/admin/imports/run` の allowed-roots 強制。
- [x] `/admin/settings` と `/admin/config` のマスク、`output_guard` の出力 secret 除去。
- [x] Console UI の共通部品化と Library (管理型 / リンク型の prompt・skill、skill ファイル、MCP の Secrets 参照・接続確認・名前変更)。
- [x] skill の配信 (`skills_mode: index | inline`) と隔離実行・Child への展開。
- [x] Host の ACP 実行コマンドを provider 宣言から組み立てる。
- [x] Host 側の E2E スモーク (`tests/smoke/e2e-v2.mjs`): claude / codex / cursor / grok / agy、ストリーミング、会話の継続、隔離 codex への skill 配信、MCP 付き turn。

## v2.0 リリース前の残作業

- [x] Child の E2E: win (claude / grok の turn) と Linux (Host と同居させた検証用 Child: claude の turn、Child への skill の index 配信)。
- [x] 本番の MCP で `secret:` 参照が turn 内で解決されることの確認 (Secrets へ移行後に MCP 付き alias で E2E)。
- [x] PostgreSQL に保存した管理型の本文が再起動後も残ることの確認。
- [x] Child の v1 の名残 (SDK パッケージ管理・自動修復の UI と API) の削除 (Linux 版 Child の画面で確認)。
- [x] タグ付けと公開エクスポートの検査 (`v2.0.0`、2026-12-01)。

## v2.0.1: Windows インストーラーの公開

`v2.0.0` の公開 Release には Windows インストーラーが添付されていない。公開側の wine テストで、新規インストール先 (まだ存在しないフォルダ) を「ドライブ直下」と誤判定して中断したため。

- [x] インストーラーの修正と wine テストでの確認 (ローカル)。
- [x] 2.0.1 として公開し、インストーラーと Linux 版パッケージが Release に添付されることを確認する。
- [ ] 新規の Windows 環境 (Child 未導入) で、既定のフォルダへのインストールを実機で確認する。

## v2.1: 設定ファイル名の整理

- [x] 既定の設定ファイルを `config.yml`、secret の既定の保存先を `secrets.json` にする。旧名 (`config.v2.yml` / `secrets.v2.json`) は読まない。
- [x] v1 からの移行 (`kotoyose-cli migrate-config`) と v1 の設定見本を削除する。

## v2.1: 隔離実行の仕様

- [x] Linux Host の隔離 turn に、マウントに基づく実行環境節を注入する。
- [x] `skills_mode` の既定を `index` とし、alias ごとに `inline` を選べるようにする。
- [x] 隔離実行のサブスク認証では、provider ごとの Kotoyose 専用 `config_dir` で公式 CLI がログインする形を標準とし、既定値と警告で案内する。
- [x] v2.1 のネットワークは Host と共有し、宛先を制限しない。

隔離接続のログイン手順は [利用ガイド](usage-guide.md#隔離実行のサブスク認証) を参照。

### v2.2 以降

- [ ] 隔離実行のネットワークに、provider 宣言の許可リストによる宛先制限を導入する。

## v2.1: Child UI の改修

Console と同じ表示部品と作法に Child のローカル UI を揃える。Child は変更のたびに Windows での更新と実機確認が必要なため、v2.0 では v1 の名残の削除だけを行う。

- [x] Console の表示部品 (DOM ヘルパー、カード、一覧の行、状態チップ、空・エラー表示、フォーム、削除確認) を Child から配信して使う。API とセッションは Child 独自のまま。
- [x] Workspace / Settings の静的 HTML フォームを部品で組み立てる形に揃え、Providers の状態チップを Host と同じ見た目にする。
- [x] `window.confirm` (切断・終了・未保存ポリシーの破棄) をアプリ内の確認に置き換え、未保存の変更の確認を Console と共通化する。Host MCP と Local LLM の入力をキーと値・リストの編集欄にする。
- [x] `selectPage`、`renderDeclarationCard`、`renderProviderPage` などの大きい関数をページ・カード単位のモジュールに分ける。
- [x] `tests/child_web_ui.mjs` の偽 DOM を `tests/support/fake-dom.mjs` に寄せ、Child 画面のモックサーバーで実ブラウザの smoke テストを追加する。
- [x] Linux 版 Child のログイン案内を、公式 CLI の実際のログイン状態に応じて表示する。

2.2 以降の候補は、Host から配られた MCP の接続状態、skill の展開状況、承認待ちの宣言数の表示。

## v2.1: Host のビルド済みバイナリの配布

- [x] Linux x64 向け Host の `kotoyose-<版>-linux-x64.tar.gz` と `.sha256` を Release に添付する。アーカイブにはサーバー、CLI、設定見本、systemd unit の見本、本体と第三者のライセンスを収録する。
- [x] Linux 版の Host と Child を musl で静的リンクする。
- [x] 公開 workflow を分割し、apt によるインストールをジョブごとにまとめ、制限時間を延長する。
- [x] README のクイックスタートに配布バイナリの導入手順を追加し、ソースからのビルド手順を残す。

## v2.2: Chat を開発の道具にする

Console の Chat を、普段の開発で使える道具にする。すべてのモデルを同じ操作で扱い、オーケストレーターから別の alias に仕事を頼み、Host と Child をまたいで作業できるようにする。

2.2.0 として 2026-12-04 に main へマージした (T1〜T11)。

- [x] T1 チャット基盤: 道具の引数・結果・差分・thinking・usage の取得 (claude / codex / acp / openai)、ターンを接続から切り離して付け直せる形、並列チャット、Chat / Trajectory / Context の 3 タブと下のステータス、セッションの削除、承認待ちの通知。
- [x] T2 3 軸と部品: エンジン・ツールセット・場所を独立した部品にし、接続を provider と機械から自動で選ぶ。承認プリセット、プロジェクト、タグ、入力欄の選択の列、Child のフォルダ参照。既存の alias は今の書き方のまま動く。
- [x] T3 委譲: 委譲の MCP (同期・非同期・並列・取消) を v2 に作り直し、編成の枠の中での即席の組み合わせ、Child への委譲、cwd の受け渡しと書き込みの lock、Chat 内の入れ子表示を入れる。
- [x] T4 取り込み元の追跡: skill と plugin を GitHub・marketplace 形式・ローカル・npm から取り込み、版と更新の有無を表示する。plugin の MCP は下書きとして登録する。
- [x] T5 文書と受入: 利用ガイド、E2E、受入シナリオ。
- [x] T6〜T10 本番で触ったうえでの改修: Cursor 型の入力欄とピッカー、メニューの再編、ACP のモデル・effort の探索、マシン単位の Workspaces、モデルの並び (ファミリーの最新 → 値段順) と API 単価からの cost 1〜5、チャットでの接続 (subscription / API key) の選択、フォルダのパス入力と 1 ステップの追加、接続の Machine をプルダウンに。
- [x] T11 skill のサイズ上限を Settings > Limits に、skill のバイナリファイル対応、1 MiB を超える skill の Child へのキャッシュ転送。あわせて Context の上限表示 (Claude)、Child の会話の再開 (Chats の行が増える件)、ACP の agent への委譲 MCP の stdio 中継を直した。
- [x] オーナーのまとめテストと 2.2.0 のリリース。

## v2.3: Chat と委譲を本番で使える形に整える

v2.2 の Chat と委譲を本番で使いながら、引っかかった所を直した。2.3.0 として 2026-12-07 に main へマージした。

- [x] A 細かな残り: CI の Node 24 対応、たまに落ちるテスト、Windows の clippy、接続フォームの Browse… で Child のホーム配下を開く。
- [x] B 委譲の使いやすさ: `team.places` が空なら親の place を既定にする、`list_agents` の案内、Child で動く親からの委譲 (Child 接続で中継)、委譲時の worktree の自動作成 (`worktree: true`)。
- [x] C 生成指標と引き継ぎ: TTFT とツール時間を除いた tok/s をサーバーで記録する。Fork & Send の引き継ぎを「A → B」の区切りにして中身を折りたたむ。
- [x] D Rewind: 過去のメッセージの直前から会話を分岐し、編集して送り直す。
- [x] 本番での確認と修正: Child の画面からの CLI ログイン (Windows の Antigravity は ConPTY)、ログイン状態の確認の一元化、ログインの期限切れの表示、Full 専用の接続への分かりやすい拒否、委譲したターンを Executions・Usage・ダッシュボードに表示。

## v2.4

2.4.0 として 2026-12-09 に main へマージした。2.4.1 (2026-12-10) で、参照されている Library 項目と MCP の削除、Sources の階層の数え方、Update の選択の記憶を直した。 2.4.2 (2026-12-10) で、取り込んだ項目に取り込み元のタグを自動で付けるようにした。 2.4.3 (2026-12-11) で、client や委譲先から参照されている alias を削除できるようにした。 2.4.4 (2026-12-12) で、Console の一覧ページで項目を切り替えてもページ全体を描き直さないようにし、Sources の取り込み・更新の直後に確認結果を残すようにした。

- [x] 委譲の非同期実行を親のターンから切り離した。`start_agent` の子は会話単位で動き続け、終わると親のターンを自動で起こす。同時数・最長時間・自動起床の回数に上限があり、Host 再起動後も記録から復元する。`agent_status` に `wait_seconds` を足し、取り消し済みの task には理由を返す。 設計: [2026-12-07-delegation-detach-design.md](superpowers/specs/2026-12-07-delegation-detach-design.md)。
- [x] Child のローカル UI を見直した。画面を Overview / Providers / Settings に作り直し、要対応のカード、Provider の一覧と詳細、節分けした Settings、左下の Child メニューを置いた。画面を再読み込みしてもセッションを保つ。
- [x] Host の更新画面を作った。Settings › Updates で GitHub Releases を確認し、取得、sha256 の検証、差し替え、systemd 下での自動再起動までを行う (Linux x64 のみ)。
- [x] Host の Console の設定画面を見直した。Aliases・Toolsets・MCPs などを 2 ペインにし、左メニューを整理して Host 名のメニューから Settings (General / Updates / Endpoint / Secrets / Limits) を開くようにした。
- [x] grok の使用枠: 週の使用量が 0 でも、期間があれば 0% として表示する。
- [x] Secrets の「Server settings」(Anthropic auth token / base URL) を削除した。
- [x] 設定画面の統一と仕上げ: フォルダー選択を Host と Child で共通のダイアログにし、Child の MCP servers を Host と同じ画面にした。Alias のモデル選択を provider 見出し付きの 1 つの一覧に統一し、Models の Preferred connections・effort・Cost、Places の呼び名 (Starts in / Workspaces)、メニューやスクロールの不具合を直した。設計と計画: [2026-12-09-console-ui-unify-design.md](superpowers/specs/2026-12-09-console-ui-unify-design.md)、[2026-12-09-console-ui-unify.md](superpowers/plans/2026-12-09-console-ui-unify.md)。
- 実装計画: [2026-12-07-delegation-detach.md](superpowers/plans/2026-12-07-delegation-detach.md) (委譲の切り離し、grok の使用枠、Server settings の削除)。
- シェル・更新・Child UI の設計と計画: [2026-12-08-shell-updates-child-ui-design.md](superpowers/specs/2026-12-08-shell-updates-child-ui-design.md)、[2026-12-08-shell-updates-child-ui.md](superpowers/plans/2026-12-08-shell-updates-child-ui.md)。

### v2.4 以降の候補

- [ ] 途中でモデルを変えたときの引き継ぎを、会話としてではなく背景情報 (例: Claude の `--append-system-prompt`) として渡す方法を CLI ごとに検討する。
- [ ] 共有タスクボードと子同士のメッセージ (agent teams の拡張)。
- [ ] デスクトップ版は専用 Chat を共用し、OS 連携の需要を確認してから Tauri を評価する。
- [ ] `openai` driver に道具と自前のループを持たせる。
- [ ] ファイルの巻き戻し (Git または Claude のチェックポイント)。
- [ ] ACP のネイティブ分岐 (ターン位置の cursor に対応するエージェント)。
- [ ] MCP のツールを 1 つずつ止める (使う場面は少ない見込み)。方針は B: すべての MCP を Kotoyose の中継 (`mcp-bridge` を広げる) に通し、止めたツールを `tools/list` から消して `tools/call` も断る。CLI ごとの設定 (Claude `disallowedTools`、Codex `disabled_tools`、Gemini `excludeTools`) は ACP の CLI で置き場がなく、承認で断る方法は一覧に残るので採らない。着手前に中継の遅延、stdio 型、isolated、Child 上の MCP を確かめる。

### v2.4 からの継続候補（v2.5 の公開条件から分離）

- [ ] (v2.4 から持ち越し) Windows の Child の画面から、未ログインの状態で Antigravity にログインできるかを実機で確かめる (ConPTY で認証 URL を取る部分は実装済み。ログイン済みの環境でだけ確認した)。
- [ ] (v2.4 から持ち越し) 短い返事の tok/s: 出力が 1 回で届くと生成時間が 0.5 秒未満になり、tok/s を出さない。ターン全体の時間で割る値を別に出すかを決める。
- [x] API キー周りの改修: 無料・互換エンドポイントのプリセット、接続ごとの複数キーの切り替え、無料枠の残量表示。公式クライアントを装う中継は ADR-0002 により入れない。 ✅ 2026-12-15 (2.5.4)
- [x] Sources の GitHub トークンの既定値: 取り込み元にトークンの指定がないとき、全体で 1 つ設定した GitHub トークンを使う。トークンなしの GitHub API は IP ごとに 1 時間 60 回で、Check all と Update を何度か繰り返すと届く (2026-12-10 に本番で到達)。今はトークンを取り込み元ごとにしか指定できない。 ✅ 2026-12-15 (2.5.4)
- [x] Sources の確認の問い合わせを減らす: 同じカタログを持つ marketplace の取り込み元で、Check all のカタログ取得を 1 回にまとめる (今は marketplace 1 件で 5〜6 回、GitHub 1 件で 2〜3 回)。 ✅ 2026-12-15 (2.5.4)
- [ ] (2.5.5 から) Console に「Add Claude Code connection」のショートカットボタンを足す (変換先を選ぶだけで `kind: bridge` の接続ができる形)。
- [ ] (2.5.5 から) Child の機械で bridge を使えるようにする (今は `on: child:*` を設定の検証で断る)。
- [ ] (2.5.5 から) bridge で、変換先ごとに道具の定義 (スキーマ) を手直しする。
- [ ] (2.5.7 から、あとで) ACP の CLI (Cursor・Grok・Antigravity) には質問の道具の標準がないので、Kotoyose が委譲の道具と同じ MCP の経路で `ask_user` を渡し、2.5.7 の質問カードにつなぐ。
- [ ] (2.5.5 から、要検討) コマンド実行を拒否する turn で、Claude Code が自分で「読み取り」と判断したコマンド (`ls`・`cat`・`git diff` など) を Kotoyose に確認せず通している点の扱いを決める。Kotoyose はツール名だけで判定するため、Bash が Kotoyose に来れば必ず拒否するが、Claude Code が自分で許したものは来ない。学習されうる接続の制限された turn は Bash ごと外したので対象外。案: Bash を毎回 Kotoyose に確認させ、Kotoyose 側の読み取りコマンドの許可リストで判定する。ただしコマンドの解釈と監視を Kotoyose が持つと機能が膨らむので、入れるかどうかから慎重に決める (読み取り専用の turn では Bash を外すだけ、という小さな案もある)。

## リリース後の確認対象

旧 ACP エージェントコマンドと実行 API v1 の契約文書は、現行 Rust バイナリの提供範囲と区別します。
現行ルーターには `/v1/executions` と `/v1/capabilities` がありません。
再提供する場合は認可、永続化、取消、再開を公開契約と合わせて検証する必要があります。
時期や互換性の確約はありません。

## 検証

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
node --test tests/*.mjs 'assets/console/js/**/*.test.mjs'
```

Git が追跡しているファイルは `scripts/public-tree.sh` で書き出し、`scripts/check-public.py` で検査します。
起動と移行は [利用ガイド](usage-guide.md) を参照してください。
