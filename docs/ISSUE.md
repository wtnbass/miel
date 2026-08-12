# Issue

実装候補や未解決事項を、設計判断へ進む前の種として記録する。
この一覧は実装を約束するものではなく、着手時に必要な設計判断を ADR にする。
解決済みの項目は残さず、現在の挙動は [design.md](design.md) に記録する。

### 配色

- ターミナルの背景色に応じて light と dark のパレットを自動で切り替える。
  - 背景色の検出手段（OSC 11 の応答、`COLORFGBG`、multiplexer 越しの挙動）と、検出できない端末での既定を定める。
  - 検出結果を上書きする手段（起動 option、環境変数、設定ファイル）の要否を定める。
  - `theme.rs` の `const` パレットと syntect theme を、実行時に選択できる構造へ変える。
  - light 用の diff 背景色と syntax highlight を用意し、dark と意味を対応させる。

### エージェント連携

- event が届いたときだけエージェントを再開する長時間待機を MCP tool として提供する案を検討する。

### 前回 submit との差分

- 前回 submit 時点との差分だけを表示する round-based last-turn scope を追加し、指摘後にエージェントが何を直したかを確認しやすくする。
  - snapshot の粒度（file blob、tree hash、working tree の full copy）と保存場所を定める。
  - snapshot を session と round のどちらに紐付けるか、HEAD 変更時と Approve 後の扱いを定める。
  - untracked file と削除された file の扱いを定める。
  - 現在の uncommitted scope との切り替え方法（キー、既定 scope、コメント表示との整合）を定める。

### 保存データのライフサイクル

- XDG state（既定では `~/.local/state/miel/`）に保存するデータの構造とライフサイクルを具体化する。
  - `state.json`、review 履歴、event、backup の責務と整合性を定める。
  - 各データを作成、更新、退避、削除する契機を定める。
  - format を変更するときの version 管理と migration 方針を定める。
  - 移動または削除された repository のデータを検出し、整理する方法を定める。
  - review 履歴と event の保存数または保存期間を定める。
  - 未承認の HEAD 変更時に作る backup を、保存数または保存期間に基づいて削除する。
  - system temporary directory に置く agent 用データとの境界と、異常終了後の回復方法を定める。

### 巨大ファイルの syntax highlight 遅延

- 現状の highlight は hunk 直前までファイル本体を prefix parse するため、行数が多い file を開くと bg worker の完走に数秒かかり、色が付くまで plain 表示のままになる。UI は止まらないが、視覚的な待ち時間が発生する。
  - 「N ms 超えたら prefix parse を諦めて per-hunk isolated mode に落とす」時間ガードを入れるか、そもそも `MAX_LINES` を file の総行数側にも設けるか、判断する。
  - fancy-regex は pure Rust のぶん onig より遅く、TSX の tmLanguage が特に重い。engine を差し替えるか、対象言語を制限するかも合わせて検討する。
  - highlight 済みの `FileHighlight` を repo state にキャッシュして起動間で使い回す案も検討候補にする。

### 配布

- GitHub Releases に Linux と macOS の binary を添付し、crates.io への公開と Nix flake の package、app、overlay、development shell を公開環境で検証する。README の導入手順を実際の公開経路と一致させる。
- man help を追加する
