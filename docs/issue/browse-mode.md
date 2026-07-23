# browse mode: diff 以外のコード閲覧 (v2 本命候補)

- 状態: Open (構想段階。完了条件は未確定で、着手時に個別 issue へ分割する)

## 目的

miel は今、diff の hunk に紐付いたコメントしか付けられない。
dogfooding を通じて、diff に閉じずに通常のファイルを読んでコメントを付けたい場面が出てきた。
検討の過程で、これは単なる機能追加ではなく、miel を「diff review tool」から「code reading with asking agent (コードを読みながらエージェントに問える道具)」へ広げる、v2 の中心構想になり得ると考えている。
[headless-cli.md](headless-cli.md) (headless サブコマンド) は当初この構想と一体で語っていたが、優先度が下がったため別 issue に分離した。

## 構想の要素

### 1. ファイル閲覧

diff hunk に紐付かない、通常のファイル表示。
git2 による diff 収集と syntect によるハイライトは既存資産をそのまま流用できるため、yazi 相当のファイラ体験を作ること自体のコストは高くない。

### 2. コメント照合の拡張

現状のコメントは `Anchor::Lines { snippet }` を `FileDiff` の hunk 内容に対して照合しており (`find_snippet`, `src/app.rs`)、diff の外側にあるコードへは付けられない。
browse mode では、照合対象を working tree 上の実ファイル内容へ広げる必要がある。
これは [ADR 0001](../adr/0001-review-uncommitted-working-tree.md) の「コミット済みの範囲を指定してレビューする機能は持たない」という決定と重なる範囲がある。
diff の approve 対象を browse mode まで広げるのか、approve とは無関係な注釈機能として切り離すのかは決めていない。

### 3. LSP によるコードジャンプ

コードリーディングにおいて、定義ジャンプ・参照検索は必須級と判断した。
tree-sitter では解決できない (構文解析であり、ファイルをまたぐ定義解決にはセマンティック解析が要る) ため、LSP が必要になる。

Helix 方式 (利用者が言語ごとの LSP server コマンドを設定し、miel 側は言語非依存の client だけを持つ) を採る方向で検討している。
参考として `helix-lsp` (helix-editor/helix) の実装規模を調べた。

- `client.rs` (69KB) / `file_event.rs` (6.8KB) / `file_operations.rs` (3.8KB) / `jsonrpc.rs` (12.5KB) / `lib.rs` (42KB) / `transport.rs` (18.8KB) の6ファイル、合計約150KB。
- ただしこれは編集同期 (`textDocument/didChange`)・補完・diagnostics・semantic tokens まで含む、エディタとしてのフル機能版。

miel は読み取り専用なので編集同期が不要で、`initialize` と `textDocument/definition` / `references` / `hover` 程度に絞れば、必要なのは transport (プロセス起動・stdio) と JSON-RPC framing (helix 実装で `jsonrpc.rs` + `transport.rs` 相当、約31KB) + 薄いリクエスト層で済む見込みである。
プロトコル型は `lsp-types` crate (型定義のみで通信ロジックを含まない) で賄える。
残るリスクはサーバごとの挙動差だが、definition/references/hover は LSP の中でも実装差が少ない部類であり、許容範囲だと考えている。

### 4. 「code reading with asking agent」への進化

LSP は「どこ」(jump/references) を機械的に解決する役割に絞り、「なぜ」「何をしているか」はエージェントに問う前提にすれば、miel が LSP に求める範囲をさらに絞れる。

## 未決事項

- コメント照合先を diff hunk から実ファイル内容へどう拡張するか。ADR 0001 を supersede するか、別機能として切り出すか。
- LSP をどこまで miel 本体に持つか (definition/references/hover のみか、documentSymbol なども含めるか)。
- ファイル閲覧 UI の設計。yazi 的なツリー + プレビューを、既存の diff Row モデル (`src/app.rs`) とどう共存させるか。
- workspace root 検出、複数言語混在リポジトリでの server 管理。

## 次のステップ

この文書は構想段階であり、完了条件は定めていない。

まず feasibility spike として、rust-analyzer 相手に `textDocument/definition` を1本通すところから始める。見積もりでなく実測で本格投資を判断する。
spike の結果を踏まえて着手する場合は、上記の要素ごとに個別 issue へさらに分割し、目的・完了条件・検証方法を決めてから実装する。

## 関連

- [ADR 0001](../adr/0001-review-uncommitted-working-tree.md)
- [headless-cli.md](headless-cli.md)
