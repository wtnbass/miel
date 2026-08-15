# Issue

実装候補や未解決事項を、設計判断へ進む前の種として記録する。
この一覧は実装を約束するものではなく、着手時に必要な設計判断を ADR にする。
解決済みの項目は残さず、現在の挙動は [design.md](design.md) に記録する。

### エージェント連携

- event が届いたときだけエージェントを再開する長時間待機を MCP tool として提供する案を検討する。

### 前回 submit との差分

- 前回 submit 時点との差分だけを表示する round-based last-turn scope を追加し、指摘後にエージェントが何を直したかを確認しやすくする。
  - snapshot の粒度（file blob、tree hash、working tree の full copy）と保存場所を定める。
  - snapshot を session と round のどちらに紐付けるか、HEAD 変更時と Approve 後の扱いを定める。
  - untracked file と削除された file の扱いを定める。
  - 現在の uncommitted scope との切り替え方法（キー、既定 scope、コメント表示との整合）を定める。

### app.rs の肥大化

- `src/app.rs` が 3000 行超に膨らみ、input handling / rendering の中間ロジック / comment CRUD / session lifecycle / navigation / tests が同居している。責務単位で分割する。
  - まず候補: session lifecycle (submit / approve / cancel / auto-resume の App 側処理) と comment CRUD をそれぞれ別 module へ切り出す。
  - `App` 構造体は 1 個のままで、`impl App` を module 間に分ける方針。フィールドを 3 分割する構造リファクタは今のところ想定しない。

### 巨大ファイルの syntax highlight 遅延

- 現状の highlight は hunk 直前までファイル本体を prefix parse するため、行数が多い file を開くと bg worker の完走に数秒かかり、色が付くまで plain 表示のままになる。UI は止まらないが、視覚的な待ち時間が発生する。
  - 「N ms 超えたら prefix parse を諦めて per-hunk isolated mode に落とす」時間ガードを入れるか、そもそも `MAX_LINES` を file の総行数側にも設けるか、判断する。
  - fancy-regex は pure Rust のぶん onig より遅く、TSX の tmLanguage が特に重い。engine を差し替えるか、対象言語を制限するかも合わせて検討する。
  - highlight 済みの `FileHighlight` を repo state にキャッシュして起動間で使い回す案も検討候補にする。

### 配布

- GitHub Releases に Linux と macOS の binary を添付し、crates.io への公開と Nix flake の package、app、overlay、development shell を公開環境で検証する。README の導入手順を実際の公開経路と一致させる。
- man help を追加する
