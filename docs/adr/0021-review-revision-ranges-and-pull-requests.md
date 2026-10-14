# ADR 0021: revision range と pull request をレビュー対象にする

- 状態: Accepted
- 決定日: 2026-10-14

## 背景

[ADR 0001](0001-review-uncommitted-working-tree.md) は、未コミットの working tree 全体だけをレビュー対象とし、revision range の指定を設けないと決めた。
この境界は、エージェントが review event への対応中に commit しないという [ADR 0002](0002-separate-approval-from-git-operations.md) の規約を前提にしている。

実際のエージェントは、指示しても作業の区切りで commit することが多い。
commit されると未コミット差分から変更が消え、HEAD の移動によってレビューループも cancelled になる。
規約でエージェントの commit を防ぎ続けることは現実的ではない。

## 決定

引数なしの `miel` は従来どおり未コミット差分をレビューする。
加えて、位置引数の rev または range と、`--pr <NUMBER>` でレビュー対象を指定できるようにする。

- `miel <rev>` は、`<rev>` と HEAD の merge-base から working tree までを比べる。untracked file も含める。
- `miel <a>..<b>` は、commit `<a>` と `<b>` の tree を比べる。
- `miel <a>...<b>` は、`<a>` と `<b>` の merge-base と `<b>` の tree を比べる。
- range の片側を省略した場合は HEAD とする。
- `miel --pr <NUMBER>` は、`gh pr view` で PR の base と head の commit を取得する。HEAD が PR head と同じか、その子孫であれば `miel <base>` と同じく working tree まで比べ、そうでなければ `<base>...<head>` と同じく比べる。

rev は reload のたびに解決し直し、エージェントの commit によって動いた HEAD に追従する。
PR の base と head は起動時に一度だけ取得する。

range を指定した review session は、HEAD ではなく指定文字列の hash から作る scope に紐付ける。
HEAD が動いても session を cancelled にせず、差分の更新として扱う。
同じ指定で起動し直すと、未承認の session を auto-resume する。

range を指定したレビューでは、エージェントの commit を許可する。
new 側が working tree のときは、review event で commit してよいことを伝える。
new 側が commit のときは、修正を reviewed range に入れるには commit が必要であることを伝える。
未コミット差分のレビューでは、引き続き stage と commit を禁止する。

PR head や base の commit がローカルにない場合は、`gh pr checkout` または `git fetch` を案内してエラーにする。
miel 自身は fetch しない。

## 影響

エージェントが commit しても、人間はコメントと round を引き継いだまま累積の差分をレビューできる。
`miel main` のように branch の分岐点を指定すれば、commit 済みと未コミットの変更を一つの画面で確認できる。

Approve は指定した範囲の差分 hash を記録し、HEAD と index を変更しない。
new 側が commit の比較では、file の stage 状態が意味を持たないため `a` を無効にする。
new 側が working tree の比較では、HEAD と working tree の間に変更がある file だけを stage の対象にする。

`.git` 配下の `HEAD`、`packed-refs`、`refs/` の変更も working tree の変更通知に含める。
これにより、commit だけが行われた場合も reload を促せる。

`--pr` は GitHub CLI に依存する。
PR の解決は外部 process の JSON 出力を使うが、diff の収集は引き続き git2 で行う。

## 却下した代替案

- `miel <rev>` を `git diff <rev>` と同じく `<rev>` の tree と working tree の比較にする案は、`<rev>` が先へ進んだときに逆向きの差分が混ざるため却下した。
- range 指定のレビューでも HEAD の移動で cancelled にする案は、commit のたびにレビューループが終わり、この変更の目的を果たせないため却下した。
- range 指定のレビューでもエージェントの commit を禁止する案は、commit を防げないという前提に反するため却下した。
- 数字だけの位置引数を PR 番号として扱う案は、数字だけの rev 名と区別できないため、`--pr` で明示する形にした。
- PR head がローカルにないときに miel が fetch する案は、miel が refs を書き換える git 操作と network 認証を持つことになるため却下した。
