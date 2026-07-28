# ADR 0016: comment ID と完了報告でレビュー対応を結び付ける

- 状態: Superseded by [ADR 0017](0017-add-comment-inbox-and-head-scoped-comment-ids.md)
- 決定日: 2026-07-28

## 背景

review event は指摘本文と対象位置を伝えるが、コメントの内部 ID を含めていなかった。
行の変更や review round の進行で表示位置が変わると、エージェントの対応がどの指摘に対するものか安定して示せない。

また `miel done` は active review の完了と generation だけを通知し、対応内容や検証結果を人間へ返せなかった。
TUI では working tree の変更と完了を検知できても、reload 前にエージェントの説明を確認できなかった。

## 決定

コメント作成時に割り当てる既存の数値 ID を、repository 内で単調増加する安定した ID とする。
HEAD の変更、review round、コメントの解決や削除では採番を戻さず、削除した ID を再利用しない。
review event の各コメント見出しへ `{#comment-N}` を付ける。

`miel done` は任意の `--message MESSAGE` を受け取る。
完了時は active review の generation、session ID、round、message を JSON の `agent.done` へ atomic rename で保存する。
message には対応内容と検証結果を記載し、必要に応じて `comment-N` を参照する。
message を省略する既存の `miel done` も引き続き許可し、generation だけを保存した旧 `agent.done` も読み取る。

完了報告は system temporary directory に置く通知データとし、review 履歴には加えない。
ファイルは reload または次の event 公開時に削除するが、起動中の TUI は最後に読み取った報告をメモリへ保持する。
TUI は完了通知に `m` の案内を出し、`m` で generation、session、round、message をモーダル表示する。

## 影響

エージェントは round をまたいで残る指摘を安定した ID で参照し、変更内容と検証結果を人間へ返せる。
人間は diff を reload する前後で、最新の完了報告を TUI から確認できる。

完了報告は一時データなので、TUI 終了後まで保持される監査履歴にはならない。
個々のコメントへ構造化した返答を保存するのではなく、message 内の comment ID 参照で対応関係を表す。

## 却下した代替案

- path と行番号だけで対応付ける案は、差分の変更で位置が変わるため採用しない。
- round ごとに comment ID を採番し直す案は、持ち越した指摘の参照が変わるため採用しない。
- 完了報告を XDG state の review 履歴へ永続保存する案は、保存数と削除方針が未決定のため採用しない。
- comment ごとの reply を別データとして必須にする案は、単純な対応や全体検証の報告が冗長になるため採用しない。
