# M10 agent review loop

- 状態: Closed
- 完了日: 2026-07-22

## 目的

submit と `miel wait` の実行順に依存せず、単一のエージェントが `wait → review → done` を繰り返し、Approve または HEAD 変更で確実に終了できるようにする。

## 実装結果

- generation、session ID、round、event kind、payload hash を持つ event model を導入した。
- review、approved、cancelled の Markdown event と atomic な ready manifest を導入した。
- agent cursor と単一 waiter lock を temporary directory へ分離した。
- 未処理 review を最新世代へまとめる latest-wins mailbox を実装した。
- Approve を commit と分離し、現在の差分 hash に対する承認として実装した。
- HEAD 変更時に、承認済み state の削除と未承認 state の backup を分けた。
- `a` を stage または unstage、`A` を Approve とする TUI 操作へ変更した。
- Claude Code と Codex 向けの project skill 生成を追加した。
- Claude Code では必要な permission allow-list も生成時に merge するようにした。

## 検証結果

- `cargo fmt`、`cargo clippy --all-targets`、`cargo test` を通した。
- submit 前後の wait、review の再配信、active review 中の追加 submit を確認した。
- approved と cancelled の terminal event が古い agent へ誤配信されないことを確認した。
- TUI の `a` が git index だけを変更し、`A` が HEAD と index を変更しないことを pty で確認した。
- Approve 前後の HEAD 変更で backup の有無が設計どおり分かれることを確認した。
- 生成した Codex skill を使い、複数ラウンドの実際のレビューループを完了した。

## 後続

backup の prune は [将来候補](../backlog-runtime.md) として追跡する。
配布作業は [distribution issue](../distribution.md) で追跡する。

