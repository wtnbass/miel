# Issue

実装候補や未解決事項を、設計判断へ進む前の種として記録する。
この一覧は実装を約束するものではなく、着手時に必要な設計判断を ADR にする。
解決済みの項目は残さず、現在の挙動は [design.md](design.md) に記録する。

### Diff とコメント

- diff の side-by-side 表示を追加する。
- コメントへのエージェントの返答を miel 内に表示する。
- diff から消えたファイルに残る outdated コメントを TUI で確認できるようにする。
- 長いコメントを `$EDITOR` で入力できるようにする。
- コメント入力中のカーソル移動と、末尾以外の編集を改善する。

### エージェント連携

- `miel done --message` で対応内容と検証結果を受け取り、TUI から確認できるようにする。
- 既存の安定した comment ID を review event に含め、review round をまたいで指摘と応答を対応づけられるようにする。
- event が届いたときだけエージェントを再開する長時間待機を MCP tool として提供する案を検討する。

### File tree

- 変更ファイルを tree 形式のサイドバーに表示し、選択したファイルへ移動できるようにする。
  - directory の階層とファイルの path を表示する。
  - added、modified、deleted、renamed などの status を表示する。
  - viewed 状態とコメントの有無を表示する。
  - キーボードでサイドバーへ focus を移し、ファイルを選択できるようにする。
  - 幅の狭い端末ではサイドバーを開閉できるようにする。
  - 将来のコード閲覧でも同じ file tree を使える構造にする。

### コード閲覧

- diff 以外のファイルを閲覧してコメントできるモードを検討する。コメントを Approve の対象に含めるか、LSP による定義ジャンプ、参照検索、hover をどこまで持つか、複数の LSP server をどう管理するかを決める。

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
