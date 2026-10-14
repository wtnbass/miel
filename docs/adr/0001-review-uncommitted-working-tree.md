# ADR 0001: 未コミットの working tree 全体をレビューする

- 状態: Accepted
- 決定日: 2026-07-19

index 状態を補助情報として表示する決定は [ADR 0009](0009-remove-index-controls-and-add-file-folding.md) が置き換えた。
未コミットの working tree 全体をレビューする境界は引き続き有効である。
revision range を指定する閲覧 mode を設けない決定は [ADR 0021](0021-review-revision-ranges-and-pull-requests.md) が置き換えた。
引数なしで起動したときのレビュー対象は引き続き未コミットの全変更である。

## 背景

miel には、エージェントが作った変更のうち、人間がこれから commit する内容を一つの画面で確認できる境界が必要である。
unstaged だけを表示すると、stage 済みの変更や部分 stage 後の再編集を見落とす。
commit 済みの branch range まで含めると、現在 Approve する対象が曖昧になる。

## 決定

HEAD と working tree の差分に untracked ファイルを加えた、未コミットの全変更をレビュー対象とする。
staged、unstaged、partially staged はすべて表示し、index の状態はファイルごとの補助情報として示す。
revision range や branch range を指定する閲覧 mode は設けない。
git 操作には git2 crate を使い、外部の `git` command の出力 parse に依存しない。

## 影響

Approve する差分の境界は常に一意になる。
部分 stage されたファイルも、working tree の最終内容として確認できる。
コミット済み変更のレビューや branch 比較には別のツールが必要になる。

## 却下した代替案

- unstaged のみを表示する案は、stage した変更が画面から消えるため却下した。
- 全表示と staged 省略を切り替える案は、初期の操作 model を複雑にするため却下した。
- branch 全体を表示する案は、未コミット差分の承認境界を失うため却下した。
- git CLI の出力を parse する案は、process 起動と version 差への依存を増やすため却下した。
