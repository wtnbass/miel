# mieru

コーディングエージェントと伴走するための diff レビュー TUI。

**design_doc.md が設計の唯一のソース。** 決定事項(決定 1〜17)に従うこと。設計を変える場合はコードより先に design_doc.md を更新し、決定事項に「決定 / 理由 / 却下した代替案」の形式で記録する。

## アーキテクチャ

- `src/main.rs` — 端末セットアップとイベントループ。kitty keyboard protocol の有効化(Ctrl+j と Enter の区別に必須)もここ
- `src/app.rs` — アプリ状態・キー処理・カーソル移動。表示行は `Row`(File / Hunk / Line)に平坦化。`@@` 行はカーソル対象外
- `src/ui.rs` — ratatui 描画。sticky ファイルヘッダ、承認バッジ、ステータスライン
- `src/git.rs` — git2 による diff 収集と stage 操作。**Repository は必ず引数で受け取る(関数内で discover しない)**。テストが並列実行されるため cwd 依存は禁止

## 規約

- UI 文言は英語、ドキュメント・コミットメッセージ・コードコメントは日本語(決定 16)
- コミットは意図の単位で分割し、prefix なしの日本語メッセージ(git-commit スキルの規約に従う)
- コミット前に `cargo fmt` / `cargo clippy --all-targets` / `cargo test` を通す

## 検証(TUI の end-to-end 確認)

TUI の実行には pty が必要。CI やエージェントからは:

```sh
(sleep 0.8; printf 'jq') | script -q /dev/null sh -c "stty rows 30 cols 100; exec ./target/debug/mieru"
```

- **実行前に必ず `cargo build`**。`cargo test` / `cargo clippy` は `target/debug/mieru` を更新しないので、古いバイナリで検証して「動かない」と誤診しやすい(既に 2 回踏んだ)
- `script` の pty はサイズ 0x0 で始まるため `stty rows/cols` が必須(ないと何も描画されない)
- ratatui は差分描画のため、キャプチャ上では文字列が断片化することがある。grep は緩めに書く
- git 操作の検証はキャプチャより `git status --short` の前後比較が確実
- テスト用リポジトリは scratchpad に作る。このリポジトリの working tree を汚さない
