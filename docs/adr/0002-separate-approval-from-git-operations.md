# ADR 0002: Approve と git 操作を分離する

- 状態: Accepted
- 決定日: 2026-07-22

TUI 内の index 操作は [ADR 0009](0009-remove-index-controls-and-add-file-folding.md) で一度削除し、[ADR 0014](0014-restore-file-staging.md) で file 単位の stage だけを復活させた。
Approve と git 操作を分離する決定は引き続き有効である。
range を指定したレビューでエージェントの commit を許可する決定は [ADR 0021](0021-review-revision-ranges-and-pull-requests.md) が加えた。
未コミット差分のレビューでは、review event への対応中に stage と commit を行わない決定を維持する。

## 背景

stage や commit をレビュー完了の条件にすると、人間はレビューと git 履歴の確定を同時に判断しなければならない。
しかし、レビュー済みの内容をどの単位で commit するかと、現在の差分に問題がないかは別の判断である。

## 決定

Approve は現在の未コミット差分に対するレビュー完了として扱い、stage と commit を行わない。
正規化した差分の SHA-256 hash を保存し、内容が変わったときだけ承認を失効する。
stage と unstage は hash を変えず、承認状態にも影響しない。
ファイル単位の承認状態は持たない。

エージェントは review event への対応中に stage と commit を行わない。
approved event の後は、人間が明示的に依頼した場合に限り、エージェントが git 操作を行ってよい。

## 影響

人間は stage せずにレビューループを完了できる。
Approve 後の commit は、人間が行うことも、改めてエージェントへ依頼することもできる。
差分が変わると承認は失効するが、コメントと履歴は同じ HEAD の間は残る。

## 却下した代替案

- Approve と commit を同じ操作にする案は、レビュー完了と履歴確定を結合するため却下した。
- stage をファイル単位の承認とみなす案は、index の用途とレビュー状態が混ざるため却下した。
- ファイルごとの承認を永続化する案は、個別 hash と失効処理が必要になるため却下した。
- commit の検知だけで approved event を発行する案は、commit 前にレビューを終える運用を表せないため却下した。
