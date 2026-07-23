# PTY 入力と TUI 描画の E2E テストを自動化する

- 状態: Open

## 目的

現在は、scratch repository で `miel` を起動し、tmux の実 PTY からキーを送り、`capture-pane` で画面を確認している。
この方法はバイナリ起動、raw mode のキー変換、状態保存、ratatui の描画を通す手動 E2E テストとして有効だが、tmux と目視確認に依存しており、回帰テストとして継続実行できない。

PTY 入力と画面描画を自動検証し、コメント入力、折り返し、リサイズ、IME 用カーソル位置の退行を CI で検出できるようにする。

## 完了条件

- scratch repository でビルド済みの `miel` を PTY 上に起動する integration test がある。
- raw mode の `Ctrl+h` (`0x08`)、`Ctrl+j` (`0x0a`)、`Enter` (`0x0d`) を送信し、入力、削除、改行、保存の結果を永続 state で検証できる。
- ratatui のテスト backend で、幅 30 列と 20 列における保存済みコメントと入力中コメントの折り返しを検証できる。
- リサイズ後の再折り返し、選択中の diff row、入力末尾の実カーソル座標を検証できる。
- テストは tmux、実 terminal emulator、目視確認へ依存せず、`cargo test` から実行できる。
- Linux と macOS の CI で安定して実行できるかを確認し、platform 差がある場合はテスト境界と理由を文書化する。

## 作業項目

- [ ] PTY test harness の実装方法を決める。既存の `libc` で `openpty` を扱うか、cross-platform な dev dependency を使うかを比較する。
- [ ] `CARGO_BIN_EXE_miel` と一時的な `XDG_STATE_HOME` を使い、scratch repository でバイナリを起動する integration test を追加する。
- [ ] 制御文字を直接送信し、保存された `state.json` のコメント本文を検証する。
- [ ] 子プロセスの timeout、終了、PTY cleanup を必ず行い、失敗時にテストプロセスを残さないようにする。
- [ ] ratatui のテスト backend を使った描画テストを追加する。
- [ ] 30 列から 20 列へのリサイズと、折り返し後のカーソル座標を検証する。
- [ ] kitty keyboard protocol が必要な `Ctrl+Enter` を E2E の対象にするか判断する。対象にする場合は protocol query への応答と CSI-u 入力を test harness で模擬する。
- [ ] CI で複数回実行し、タイミング依存や platform 依存がないことを確認する。

## 検証方法

- `cargo test`
- PTY 関連テストを繰り返し実行し、process leak や flaky failure がないことを確認する。
- Linux と macOS の CI 結果を確認する。

## 関連

- [コメントの表示と入力を端末幅で折り返す](closed/comment-line-wrap.md)
- `AGENT.md` の TUI end-to-end 確認手順
