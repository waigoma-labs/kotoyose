---
name: kotoyose-skills
description: Kotoyose で skill を登録する・toolset や alias に付ける・Sources から取り込む・plugin として配る束を作るときに使う。skills の登録と path の指し方、skills と skills_mode の配線、data_policy による制限、取り込み元の種類と更新確認、束の構造と版の付け方を扱う。
---

# kotoyose-skills

Kotoyose で skill を使うまでの手順です。
skill は `SKILL.md` と、それに付く資料のフォルダーです。
実行のたびに、alias や toolset の `skills` に並べた名前の skill が、エージェントの system prompt に加わります。

## 何をしたいか

| やりたいこと | 読むもの |
| --- | --- |
| 手元のフォルダーを skill として登録し、alias や toolset に付ける | [references/wiring.md](references/wiring.md) |
| `index` と `inline` の違い、制限、上限を知る | [references/wiring.md](references/wiring.md) |
| GitHub・marketplace・npm・サーバー上のフォルダーから取り込む | [references/sources.md](references/sources.md) |
| 取り込んだ skill の更新を確かめる | [references/sources.md](references/sources.md) |
| 自分の skill を束 (plugin) にして配る | [references/authoring.md](references/authoring.md) |

`config.yml` のほかのキーは、`kotoyose-config` skill の仕様表を参照します。

## 登録から反映までの最短の手順

1. skill のフォルダーを用意します。`SKILL.md` に frontmatter で `name` と `description` を書きます。
2. 登録します。`config.yml` の `skills.<name>.path` にフォルダーを指す絶対パスを書くか、Console の Sources から取り込みます。
3. 使う alias か toolset の `skills` に、その名前を足します。
4. 検証します。

   ```sh
   kotoyose-cli validate --config config.yml
   ```

5. 反映します。`POST /admin/reload` を呼ぶか、サーバーを再起動します。
6. 使う alias の接続の `data_policy` が `no_training` であることを確かめます。そうでない接続の Host の実行では、skill は適用されません。

検証は `path` の実在を確認しません。読めないと、その実行が失敗します。
