# PTY 入力と TUI 描画の E2E テストを自動化する

- 状態: Closed (2026-07-23)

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

- [x] PTY test harness の実装方法を決める。既存の `libc` で `openpty` を扱うか、cross-platform な dev dependency を使うかを比較する。
- [x] `CARGO_BIN_EXE_miel` と一時的な `XDG_STATE_HOME` を使い、scratch repository でバイナリを起動する integration test を追加する。
- [x] 制御文字を直接送信し、保存された `state.json` のコメント本文を検証する。
- [x] 子プロセスの timeout、終了、PTY cleanup を必ず行い、失敗時にテストプロセスを残さないようにする。
- [x] ratatui のテスト backend を使った描画テストを追加する。
- [x] 30 列から 20 列へのリサイズと、折り返し後のカーソル座標を検証する。
- [x] kitty keyboard protocol が必要な `Ctrl+Enter` を E2E の対象にするか判断する。対象にする場合は protocol query への応答と CSI-u 入力を test harness で模擬する。
- [x] CI で複数回実行し、タイミング依存や platform 依存がないことを確認する。

## 実装方針

PTY test harness は、既存の `libc` dependency から `openpty` を直接呼ぶ。
テスト対象が Linux と macOS の TUI であり、両 OS が同じ POSIX PTY API を提供しているためである。
cross-platform な PTY crate は Windows まで含む抽象化と追加 dependency を持つが、現在の対象範囲ではその差を利用しない。

integration test は `openpty` が返した slave を子プロセスの標準入出力へ接続し、master から入力と描画結果を扱う。
子プロセスは `CARGO_BIN_EXE_miel` から起動し、repository と `XDG_STATE_HOME` にはそれぞれ一時 directory を使う。
描画に `a.txt` が現れるまで待ってから入力を始めるため、固定 sleep を起動完了の判定には使わない。
終了待ちには timeout を設け、失敗時と test drop 時のどちらでも子プロセスを終了して回収する。

PTY E2E では、legacy terminal から届く `Ctrl+h` (`0x08`)、`Ctrl+j` (`0x0a`)、`Enter` (`0x0d`) を対象にする。
一連の入力後に、削除と改行を反映した本文が `state.json` に保存されたことを検証する。

`Ctrl+Enter` は PTY E2E の対象に含めない。
この入力は kitty keyboard protocol の capability query と CSI-u 応答の模擬を必要とし、legacy terminal の制御文字を通す今回の test harness とは異なる境界になる。
`Ctrl+Enter` を改行として扱う application logic は既存の unit test で検証する。

保存済みコメントと入力中コメントの描画には ratatui の `TestBackend` を使う。
同じ `App` を30列から20列へリサイズし、再折り返し、選択中の diff row、入力末尾の端末カーソル座標を検証する。

PTY integration test は `cfg(unix)` とし、CI は `ubuntu-latest` と `macos-latest` の matrix で実行する。
Windows は現在の検証対象に含めない。

## 検証方法

- `cargo test`
- PTY 関連テストを繰り返し実行し、process leak や flaky failure がないことを確認する。
- Linux と macOS の CI 結果を確認する。

## 検証記録

2026-07-23 に Linux で次を確認した。

- `cargo fmt`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test` (unit test 109件と PTY integration test 1件)
- `cargo test --test pty --quiet` を5回連続実行

GitHub Actions には `ubuntu-latest` と `macos-latest` の test matrix を追加した。
`libc::openpty` の `termios` と `winsize` の pointer 型が Linux では const、macOS では mut である platform 差を test harness 内で分岐した。

GitHub Actions run `29994059718` では、初回実行と再実行の両方で Ubuntu と macOS の `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` が成功した。

## 関連

- [コメントの表示と入力を端末幅で折り返す](comment-line-wrap.md)
- `AGENT.md` の TUI end-to-end 確認手順
