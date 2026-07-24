# miel

コーディングエージェントと伴走するための diff レビュー TUI。

`docs/design.md` を現行設計の正とする。
重要な設計判断と理由は `docs/adr/`、実装候補と未解決事項は `docs/ISSUE.md` へ記録する。
利用者向けの説明、導入方法、コマンド、キーマップは `README.md` を正とする。
挙動を変える場合は `docs/design.md` を更新し、利用者向けの変更なら `README.md` も更新する。
既存の設計判断を変更する場合は、新しい ADR で以前の ADR を置き換える。

## 規約

- UI 文言は英語、ドキュメント、コミットメッセージ、コードコメントは日本語とする。
- git repository を扱う関数は `Repository` を引数で受け取り、関数内で repository discovery を行わない。
- テストが並列実行されるため、current working directory に依存しない。
- review event の対応中は stage と commit を行わない。
- approved event の後は、人間から明示的に依頼された場合だけ agent が git 操作を行える。
- コミットは意図の単位で分割し、prefix なしの日本語メッセージにする（git-commit スキルの規約に従う）。
- コミット前に `cargo fmt`、`cargo clippy --all-targets`、`cargo test` を通す。

## 検証(TUI の end-to-end 確認)

TUI の実行には pty が必要。CI やエージェントからは:

```sh
(sleep 0.8; printf 'jq') | script -q -c "stty rows 30 cols 100; exec ./target/debug/miel" /dev/null
```

- **実行前に必ず `cargo build`**。`cargo test` / `cargo clippy` は `target/debug/miel` を更新しないので、古いバイナリで検証して「動かない」と誤診しやすい(既に 2 回踏んだ)
- `script` の pty はサイズ 0x0 で始まるため `stty rows/cols` が必須(ないと何も描画されない)
- ratatui は差分描画のため、キャプチャ上では文字列が断片化することがある。grep は緩めに書く
- git 操作の検証はキャプチャより `git status --short` の前後比較が確実
- テスト用リポジトリは scratchpad に作る。このリポジトリの working tree を汚さない
- `A` は HEAD と index を変更せず、approved event と `approved_diff_hash` だけを更新する。
- `z` はファイル本文を折り畳むだけで、コメントや Approve 状態を変更しない。
- `h` と `l` は行番号の gutter を固定し、diff 本文だけを左右へスクロールする。
- `miel wait` の順序競合は、submit 前後の両方、active review 中の追加 submit、terminal event で確認する。
