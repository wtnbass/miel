# ADR 0014: file 単位の stage 操作を復活させる

- 状態: Superseded by [ADR 0015](0015-use-stage-toggle-without-diff-modes.md)
- 決定日: 2026-07-27

## 背景

ADR 0009 では、index をレビュー進行の状態として誤用しないため、TUI から stage と unstage を除いた。
その後 ADR 0011 で `Unstaged` と `Staged` の diff 表示を追加し、index はレビュー対象を見直すための明示的な情報になった。

表示だけを行い操作は外部へ委ねる構成では、確認した file をその場で index へ加える作業が分断される。
一方、stage を viewed や Approve の代わりに使わなければ、レビュー進行と commit 構成は引き続き分離できる。

## 決定

`a` でカーソルが属する file の working tree 全体を stage する。
操作は常に `git add` 相当の一方向とし、すでに staged の file では残っている worktree 変更も含めて index を更新する。
削除では path を index から除去し、rename では旧 path を除去して新 path を追加する。

unstage、hunk または行単位の部分 stage、commit は追加しない。
操作後は現在の `All`、`Unstaged`、`Staged` 表示を維持して diff を再読込する。

file status の文字は変更種別を表し、色は index 状態を表す。
赤を unstaged、黄を partially staged、緑を staged とする。
untracked file は赤い `?` とする。

Approve は stage を実行せず、index 状態だけが変わっても承認 hash を失効させない。
stage は viewed やファイル単位の承認を意味しない。

この決定は ADR 0009 の index 操作を除く決定と、ADR 0011 が維持した「TUI から index を変更しない」という決定を置き換える。
ファイルの viewed 状態と diff 表示モードに関する決定は維持する。

## 影響

`Unstaged` 表示で file を stage すると、残りの unstaged 変更がなければ表示から消える。
`Staged` 表示で file を stage すると、残っていた worktree 変更が staged diff に加わる。
partially staged file はどの表示モードでも黄色になり、file 全体の状態を一貫して示す。

index の変更はレビュー対象の内容を変えないため、コメント、viewed、Approve の状態を維持する。

## 却下した代替案

- `a` で stage と unstage を切り替える案は、同じキーの作用が現在状態によって逆転し、誤操作しやすいため採用しない。
- hunk または行単位で stage する案は、レビュー UI に index 編集の状態管理を持ち込むため採用しない。
- stage を viewed またはファイル単位の承認として扱う案は、commit 構成とレビュー進行を混在させるため採用しない。
