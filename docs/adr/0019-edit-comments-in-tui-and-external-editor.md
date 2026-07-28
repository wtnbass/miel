# ADR 0019: comment入力をTUIと外部editorで継続する

- 状態: Accepted
- 決定日: 2026-07-28

## 背景

コメント入力は末尾への追加と末尾文字の削除だけを提供しており、誤字の修正や複数行コメントの編集に本文を作り直す必要がある。
長いコメントには通常のeditorが適しているが、外部editorからreview stateを直接更新すると、TUI内の未保存入力との所有関係が曖昧になる。

## 決定

TUIのcomment inputはUTF-8のchar境界を指すbyte offsetをcursorとして保持する。
左右、論理行の上下、行頭、行末へ移動し、cursor位置への挿入と前後の削除を行えるようにする。
soft wrapは表示だけの性質とし、上下移動は本文中の明示改行を単位にする。

入力中の`Alt+e`で`$VISUAL`を優先し、未設定なら`$EDITOR`を起動する。
現在の本文をsystem temporary directoryのMarkdown fileへ書き、TUIを一時停止してeditorへ渡す。
editorが正常終了した場合だけfileを読み戻し、TUIの未保存inputを置き換える。
comment stateへの保存は行わず、利用者がTUIで`Enter`を押したときに既存の保存経路を使う。
一時fileはprocess内で所有し、editor終了後またはTUI終了時に削除する。

## 影響

短い修正はTUI内で完結し、長文は使い慣れたeditorで編集できる。
外部editorから戻った後も保存前にTUIで確認または修正できる。
editorの起動失敗または異常終了では外部の内容を採用せず、TUI内の本文を維持する。

上下移動はsoft wrap後の表示行ではなく明示改行された論理行を使う。
`$VISUAL`または`$EDITOR`に引数を含める場合は空白区切りで解釈し、shell固有のquoteや展開は行わない。

## 却下した代替案

- comment inputを外部editorだけにする案は、短い指摘を素早く入力できなくなるため採用しない。
- editor終了時にcommentを即時保存する案は、既存の`Enter`による明示的な保存と異なるため採用しない。
- repository内に一時fileを置く案は、working treeのdiffとfile watcherへ不要な変更を発生させるため採用しない。
- editorからstate fileを直接更新する案は、TUIと永続stateの更新経路が競合するため採用しない。
