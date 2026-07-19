# ADR 0003: latest-wins の Markdown mailbox を使う

- 状態: Accepted
- 決定日: 2026-07-22

## 背景

人間の submit とエージェントの `miel wait` は、どちらが先に実行されるか分からない。
さらに、前の review を処理する前に新しい review が submit される場合がある。
各 review は未解決コメントをすべて含む累積 snapshot なので、古い review から順に処理すると同じ指摘を重複して扱う。

## 決定

miel は独立した CLI とし、review、approved、cancelled の Markdown event を mailbox 経由で渡す。
event は単調増加する generation で識別し、review は session ID と round を持つ。

未処理の review が複数ある場合は、最新 generation だけを返す。
active な review は `miel done` まで再配信する。
active review の処理中に次の event が届いた場合は、done 後の wait で返す。
approved と cancelled は terminal event とし、配送した時点で完了する。

同じ repository で待機できる agent は一つとする。
submit なしの Approve は、すでに待機している agent にだけ session ID のない approved event を返す。
過去の terminal event は、新しく起動した agent へ配送しない。

## 影響

submit と wait の実行順にかかわらず、最新の review を取りこぼさない。
エージェントは `wait → review 対応 → done` を繰り返し、terminal event で終了できる。
複数エージェントによる並行レビューは扱えない。

## 却下した代替案

- FIFO queue は、累積 review の古い snapshot を重複処理するため却下した。
- MCP server は、常駐 process と追加の状態管理を必要とするため却下した。
- 固定 path を人間が毎回渡す案は、round ごとの受け渡し操作が必要になるため却下した。
- `miel done` だけで変更を検知する案は、エージェントの異常終了を拾えないため、filesystem watch と併用することにした。

