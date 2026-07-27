# ADR 0015: diff mode を廃止して stage toggle と viewed を使う

- 状態: Accepted
- 決定日: 2026-07-27

## 背景

`All`、`Unstaged`、`Staged` の表示 mode は index の比較境界を確認できる一方、レビュー対象を複数の画面へ分断する。
file status の色で index 状態を判別でき、viewed file を折り畳めるようになったため、mode を維持する必要性は低くなった。

また file 単位の stage 操作を一方向に限定すると、fully staged file を同じ画面から unstage できず、外部の Git 操作が必要になる。

## 決定

diff は常に HEAD と working tree の全差分および untracked file を表示する。
`All`、`Unstaged`、`Staged` の表示 mode と `Tab` による切り替えを廃止する。

`a` はカーソルが属する file の stage 状態を切り替える。

- unstaged file は file 全体を stage する。
- partially staged file は残りの working tree 変更も stage し、fully staged にする。
- fully staged file は HEAD の内容へ index entry を戻し、file 全体を unstage する。

`Z` は fully staged かつ unviewed の全 file を一括で viewed にする。
partially staged file と unstaged file は対象にしない。
この操作は一方向であり、unviewed へ戻す場合は各 file で `z` を使う。

stage と viewed は独立した状態とする。
`a` は viewed を変更せず、`Z` は index を変更しない。

この決定は ADR 0011 と ADR 0014 を置き換える。
ADR 0012 の viewed 永続化、および ADR 0013 の sidebar navigation は、diff mode に関する箇所を除いて維持する。

## 影響

レビュー対象は常に一つの画面に揃い、status の文字が変更種別、色が index 状態、viewed が確認進捗を示す。
fully staged file をまとめて折り畳むことで、unstaged または partially staged の file に注目できる。

partially staged file の staged 側と unstaged 側だけを分離して読む機能はなくなる。
stage toggle は file 単位であり、hunk または行単位の index 編集は行わない。

## 却下した代替案

- diff mode を残す案は、status 色と viewed による情報整理と役割が重複するため採用しない。
- partially staged file を unstage 側へ切り替える案は、`a` の一回目で working tree の現在内容を確定する操作に統一するため採用しない。
- stage 時に自動で viewed にする案は、commit 構成とレビュー進捗を暗黙に結び付けるため採用しない。
- `Z` で partially staged file も viewed にする案は、残っている unstaged 変更を隠すため採用しない。
