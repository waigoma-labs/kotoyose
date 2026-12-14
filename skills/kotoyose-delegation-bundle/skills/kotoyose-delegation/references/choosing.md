# 頼む相手の選び方

`list_agents` のカードの `strengths`・`cost`・`model_description` を読んで、仕事に合う相手を選ぶ手順です。
`team.models[]` にも `strengths`・`cost`・`description` があり、組み立てるときも同じ手順で選べます。

## カードの読み方

- `strengths.scores`: 仕事の種類ごとの 1〜5 の点です。5 が最も得意です。標準の種類は `implementation`・`review`・`research`・`ui` ですが、設定した人が決めたほかの名前も出ます。
- `strengths.measured_at`・`measured_by`・`samples`: 点の出どころです。測った日時、測り方、元にした問題の数で、どれも無いことがあります。
- `cost`: 1〜5 の相対的な目安です (1 が最も安く、5 が最も高い)。金額ではありません。
- `model_description`: そのモデル自身の説明です。`description` は alias の説明で、別のものです。
- `tags`: alias の分類です。点のない相手を選ぶときの手がかりになります。

## 選ぶ手順

1. 頼む仕事の種類を決めます (実装、レビュー、調べもの、画面づくりなど)。
2. その種類の点が、仕事に足りる相手に絞ります。
3. 残った相手の中から、`cost` の低い順に選びます。
4. 点のない相手 (`strengths` がない、または、その種類の点がない) は、`description`・`model_description`・`tags` で判断します。点がないことは、苦手という意味ではありません。

## 点を読むときの注意

- 点は、少ない問題で測った参考値です。`samples` が小さい、または `measured_at` が約 90 日より古いときは、弱い根拠として扱います。90 日は読み手の目安で、サーバーが古い点を捨てるわけではありません。
- `measured_by` は自由な文字列です。`manual` は人が書いた値です。`suite:<名前>` は、その名前の評価の組で測った値という慣例です。
- 点は、その仕事の結果を保証しません。大事な結果は、自分で確かめてから使います。
- combo を指す alias と、`team.models[]` の combo には、`strengths` も `model_description` も付きません。どの候補が動くかは頼んだときに決まるため、点では選べません。`description` と `tags` で判断します。
