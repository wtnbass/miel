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

### 巨大ファイルの syntax highlight 遅延

- 現状の highlight は hunk 直前までファイル本体を prefix parse するため、行数が多い file を開くと bg worker の完走に数秒かかり、色が付くまで plain 表示のままになる。UI は止まらないが、視覚的な待ち時間が発生する。
  - 「N ms 超えたら prefix parse を諦めて per-hunk isolated mode に落とす」時間ガードを入れるか、そもそも `MAX_LINES` を file の総行数側にも設けるか、判断する。
  - fancy-regex は pure Rust のぶん onig より遅く、TSX の tmLanguage が特に重い。engine を差し替えるか、対象言語を制限するかも合わせて検討する。
  - highlight 済みの `FileHighlight` を repo state にキャッシュして起動間で使い回す案も検討候補にする。

### 配布

- GitHub Releases に Linux と macOS の binary を添付し、crates.io への公開と Nix flake の package、app、overlay、development shell を公開環境で検証する。README の導入手順を実際の公開経路と一致させる。
- man help を追加する
