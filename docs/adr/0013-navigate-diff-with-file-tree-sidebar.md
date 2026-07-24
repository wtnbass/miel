# ADR 0013: file tree sidebar から diff を移動する

- 状態: Accepted
- 決定日: 2026-07-24

## 背景

変更ファイルが多い review では、diff を上から順にスクロールするか、次または前の file header へ移動するだけでは、全体の directory 構造と現在位置を把握しにくい。
viewed 状態と未解決 comment は file header に表示されるが、離れた file の状態を一覧できない。

将来 diff 以外のコードを閲覧する場合にも、repository 内の path を階層表示して file を選ぶ操作が必要になる。
diff の行構造へ直接 file tree を組み込むと、その用途へ再利用できない。

## 決定

現在の diff mode に含まれる変更 file を、directory 階層を持つ file tree sidebar に表示する。
tree は directory-first の辞書順とし、repository root の synthetic node は表示しない。
diff pane の file も同じ順序へ並べ、tree と file navigation の順序を一致させる。
renamed file は新しい path 側だけに置く。

file node には `A`、`M`、`D`、`R`、`?` の status、viewed の `✓`、draft、open、outdated comment の合計 `●N` を表示する。
resolved comment は数えない。
directory node には配下の状態を集約しない。
現在 diff pane で選択している file は太字、tree focus 中の cursor は反転表示とする。

sidebar は 32 columns の左右分割とし、端末幅にかかわらず初期状態では非表示にする。
`Ctrl+b` は sidebar の表示を切り替え、表示時は tree、非表示時は diff へ focus する。
表示中の pane 移動には `Ctrl+w h` と `Ctrl+w l` を使う。
`Ctrl+h` は legacy terminal で Backspace と区別できないため使わない。

tree の `j` と `k` は cursor だけを動かす。
directory は `h`、`l`、`Enter` で移動、展開、折り畳みを行う。
file は `l` または `Enter` で diff の file header へ移動し、diff pane へ focus する。
viewed の変更は tree では行わず、diff pane の `z` に限定する。
tree focus 中の `Tab` も diff mode を切り替える。

directory は初めて現れたときに展開し、展開状態は TUI セッション内で reload と diff mode 切り替えをまたいで保持する。
sidebar の表示、focus、展開状態は repository state へ永続化しない。

mouse は directory の展開と折り畳み、file の選択、tree cursor の scroll を行える。
file をクリックした場合も diff pane へ focus する。

directory 階層、展開状態、可視 node、tree cursor の管理は、diff の行 model と分離した file tree module が担う。
tree の入力は path と呼び出し側の file identifier とし、Git status、viewed、comment 数は diff 側の metadata として描画する。

## 影響

利用者は変更 file の directory 構造と review の進捗を一覧し、離れた file へ直接移動できる。
sidebar を開くと diff の表示幅が狭くなり、comment の wrap と水平表示範囲が変わる。
狭い端末でも overlay や popup へ切り替えず左右分割するため、使いにくい場合は後から代替 layout を検討する。

diff mode の切り替えで tree の file 集合も変わる。
tree cursor の path が次の集合にもあれば維持し、なければ現在の diff file または先頭 node へ移す。

file tree module は、将来 repository file 一覧を入力することでコード閲覧にも再利用できる。
ただしコード閲覧の対象範囲、comment と Approve の関係、LSP 連携はこの ADR では決めない。

## 却下した代替案

- 常に `All` の file を表示する案は、現在の mode の diff に存在せず選択できない node を生むため却下した。
- 端末幅から sidebar の初期表示を自動判定する案は、resize と利用者の明示操作の優先関係を複雑にするため却下した。
- 狭い端末だけ overlay または popup にする案は、まず固定した左右分割を dogfood してから必要性を判断するため見送った。
- directory を選択または折り畳みできない案は、将来 repository 全体を表示したときに tree が大きくなりすぎるため却下した。
- directory に viewed 進捗や comment 数を集約する案は、表示を簡潔に保つため採用しなかった。
- tree cursor の移動だけで diff を切り替える案は、file を通過するたびに本文が動くため却下した。
- tree 上でも viewed を変更する案は、navigation と review 進捗の変更を分離するため却下した。
