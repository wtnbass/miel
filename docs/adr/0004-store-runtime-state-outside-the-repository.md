# ADR 0004: runtime state をリポジトリ外へ保存する

- 状態: Accepted
- 決定日: 2026-07-20

## 背景

コメント、review 履歴、event、agent cursor は、git 管理する source ではなく miel の runtime data である。
これらを repository 内へ置くと、レビュー対象へ混ざり、誤って stage または commit する可能性がある。
一方で、sandbox 内のエージェントは XDG state へ書き込めない場合がある。

## 決定

canonical worktree path から repository key を作り、人間側の状態を XDG state の repository ごとの directory へ保存する。
コメントと lifecycle は JSON、エージェントへ渡す payload は Markdown とする。
最新 review は `review.md`、過去の review は番号付き file として rotation する。

agent cursor、waiter lock、done marker は system temporary directory へ分離する。
event payload を先に書き、payload hash を含む manifest を temporary file と atomic rename で公開する。
旧 `.miel/` は最初の TUI 起動時に XDG state へ移行する。

## 影響

runtime file は通常の git 操作とレビュー対象へ混ざらない。
同名 repository も canonical path の hash で分離できる。
エージェントは XDG path を知らず、CLI の stdout だけで event を受け取れる。
temporary state が失われた場合は、未完了の review event を再配信する。

## 却下した代替案

- repository 内の固定 directory は、git 操作と sandbox の対象へ混ざるため却下した。
- 全状態を JSON にする案は、人間と LLM が読む payload として Markdown に劣るため却下した。
- SQLite は、規模に対して過剰であり、直接確認しにくいため却下した。
- agent cursor も XDG state へ置く案は、sandbox から更新できない場合があるため却下した。

