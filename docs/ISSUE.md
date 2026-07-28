# Issue

実装候補や未解決事項を、設計判断へ進む前の種として記録する。
この一覧は実装を約束するものではなく、着手時に必要な設計判断を ADR にする。
解決済みの項目は残さず、現在の挙動は [design.md](design.md) に記録する。

### Diff とコメント

- diff の side-by-side 表示を追加する。
- diff から消えたファイルに残る outdated コメントを TUI で確認できるようにする。
- 長いコメントを `$EDITOR` で入力できるようにする。
- コメント入力中のカーソル移動と、末尾以外の編集を改善する。

### エージェント連携

- event が届いたときだけエージェントを再開する長時間待機を MCP tool として提供する案を検討する。

### 保存データのライフサイクル

- XDG state（既定では `~/.local/state/miel/`）に保存するデータの構造とライフサイクルを具体化する。
  - `state.json`、review 履歴、event、backup の責務と整合性を定める。
  - 各データを作成、更新、退避、削除する契機を定める。
  - format を変更するときの version 管理と migration 方針を定める。
  - 移動または削除された repository のデータを検出し、整理する方法を定める。
  - review 履歴と event の保存数または保存期間を定める。
  - 未承認の HEAD 変更時に作る backup を、保存数または保存期間に基づいて削除する。
  - system temporary directory に置く agent 用データとの境界と、異常終了後の回復方法を定める。

### 配布

- GitHub Releases に Linux と macOS の binary を添付し、crates.io への公開と Nix flake の package、app、overlay、development shell を公開環境で検証する。README の導入手順を実際の公開経路と一致させる。
- man help を追加する
