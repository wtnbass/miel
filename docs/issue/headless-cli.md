# headless サブコマンド (`miel comment` / `miel submit` / `miel approve`)

- 状態: Open (構想段階。優先度は低め。完了条件は未確定で、着手時に個別 issue へ分割する)

## 目的

TUI のキー入力でしか到達できない操作 (コメント追加、submit、approve) を CLI から実行できるようにする。

当初は「エディタ plugin (Helix / Neovim) への組み込みの本命」として [browse-mode.md](browse-mode.md) と一体で構想していたが、検討の結果 v2 の中心は browse mode (diff 以外のコード閲覧と LSP ジャンプ) に移り、headless CLI の優先度は下がった。
とはいえ、エディタ plugin や将来の browse mode UI からも共通して呼べる基盤にはなり得るため、独立した issue として残す。

## 構想

- `miel comment <path> [--line N | --range N:M] <body>`: TUI の `c` / `C` に相当。
- `miel submit`: TUI の `S` に相当。draft を open へ昇格し review event を発行する。
- `miel approve`: TUI の `A` に相当。現在の差分 hash を承認する。

いずれも「TUI を開かなくてもエディタ plugin から呼べる」という動機は共通するが、エージェントからの利用については温度差がある。

`miel comment` をエージェントが使っても、人間が submit / approve するかどうかは別途判断できるため、レビューの gate は壊れない。
一方 `miel approve` をエージェントが直接呼べる状態にすることには懸念がある。
miel の存在意義は「エージェントが作った差分を人間が確認してから明示的に承認する」ことであり (`docs/design.md` 冒頭)、approve をエージェントが自律的に呼べると人間の確認という gate 自体が形骸化する。
少なくとも既定では、`miel approve` は人間の対話的な操作 (TUI か、人間がキーを押すエディタ plugin) に限定すべきだと考える。
`miel submit` も、エージェント自身が生成した diff に対してエージェント自身が submit すると、レビューの当事者性 (人間とエージェントが別主体であること) が崩れるため、慎重に扱う必要がある。

## 未決事項

- headless サブコマンドの出力形式。人間 / plugin 向けの plain text か、機械可読 (JSON) か。[diff と git のバックログ](backlog-diff-git.md) にある machine-readable な JSON 出力の項目と統合できる可能性がある。
- `miel approve` / `miel submit` をエージェントから呼べる対象にするか。呼べるとしてどの制約 (例: 自分が作った diff には submit できない) を課すか。
- browse mode が先に進んだ場合、browse mode 用のコメント操作もこのサブコマンド群に統合するか。

## 次のステップ

この文書は構想段階であり、完了条件は定めていない。
着手するときは、目的・完了条件・検証方法を決めてから実装する。
優先度は browse mode ([browse-mode.md](browse-mode.md)) の進捗次第で見直す。

最初の着手候補になりやすいのは `miel comment` / `miel submit` だと考える。
既存の TUI 操作 (`open_comment_input` / `submit`, `src/app.rs`) をなぞるだけで済むため。

## 関連

- [ADR 0001](../adr/0001-review-uncommitted-working-tree.md)
- [ADR 0003](../adr/0003-use-a-latest-wins-markdown-mailbox.md)
- [backlog: diff と git](backlog-diff-git.md)
- [browse-mode.md](browse-mode.md)
