# miel

miel は、コーディングエージェントと伴走するための diff レビュー TUI である。

作業を始める前に、変更対象のコードと関連文書を読む。
実装と文書のどちらかだけを先に正とせず、変更後に両者が同じ挙動を説明する状態へ揃える。

## 文書の扱い

文書ごとの役割は次のとおりである。

| 文書 | 記録する内容 |
| --- | --- |
| `README.md` | 人間の利用者に向けた説明、導入方法、利用者が打つコマンド、キーマップ |
| `docs/design.md` | 現在の実装が満たす設計と不変条件 |
| `docs/adr/` | 重要な設計判断、その背景、理由、影響、却下した代替案 |
| `docs/ISSUE.md` | ADR の種となる実装候補と未解決事項 |
| `docs/syntax-support.md` | `docs/design.md` を補足する syntax highlight の判定順序と対応表 |

`README.md` は人間だけに向けて書く。
簡潔さを優先し、内部仕様は書かない。
agent 向けの CLI (`miel review` / `miel wait` / `miel done`)、event の形式、状態ファイルの配置は `docs/design.md` を正とする。

変更内容に応じて、コードと同じ作業の中で文書を更新する。

- 挙動や不変条件を変える場合は `docs/design.md` を更新する。
- 利用者が認識する機能、操作、導入方法を変える場合は `README.md` も更新する。
- 後から見直す価値がある設計判断を加える場合は ADR を作成する。
- Accepted の ADR が示す判断を変更する場合は、既存 ADR を書き換えず、新しい ADR から置き換える。
- ADR の誤字、リンク、判断を変えない補足は既存ファイルを直接修正してよい。
- ADR を追加した場合は `docs/adr/README.md` の一覧も更新する。
- 実装候補や未解決事項は `docs/ISSUE.md` に簡潔な箇条書きで追加する。
- 設計判断が必要になった項目は ADR に起こし、解決済みの項目は `docs/ISSUE.md` から削除する。

`docs/ISSUE.md` に書かれた予定を、実装済みの仕様として扱わない。
現在の挙動について `docs/design.md`、ADR、`docs/ISSUE.md` の記述が食い違う場合は、実装を確認したうえで役割に沿って文書を直す。
同じ説明を複数の文書へ複製せず、別の文書に属する詳細はリンクで参照する。

文書は日本語で書き、ファイル名、コマンド、識別子はコード表記にする。
リンク切れ、索引への追加漏れ、古いコマンド例を残さない。

## 実装規約

- UI 文言は英語にする。文書、コミットメッセージ、コードコメントは日本語にする。
- git repository を扱う関数は `Repository` を引数で受け取り、関数内で repository discovery を行わない。
- テストが並列実行されるため、current working directory に依存しない。
- review event への対応中は stage と commit を行わない。
- approved event の後も、人間から明示的に依頼された場合に限って git 操作を行う。
- 既存の未コミット変更は利用者の作業として扱い、依頼と無関係な差分を変更しない。
- コミットは意図の単位に分け、prefix のない日本語メッセージを使う (git-commit スキルの規約に従う)。

## 検証

変更範囲に応じたテストを行う。
コミット前には次をすべて通す。

```sh
cargo fmt
cargo clippy --all-targets
cargo test
```

### TUI の end-to-end 確認

TUI の実行には pty が必要なので、CI やエージェントからは `script` を経由する。

```sh
cargo build
(sleep 0.8; printf 'jq') | script -q -c "stty rows 30 cols 100; exec ./target/debug/miel" /dev/null
```

- **実行前に必ず `cargo build`** する。`cargo test` と `cargo clippy` は `target/debug/miel` を更新しないため、古いバイナリを検証して「動かない」と誤診しやすい (既に 2 回踏んだ)。
- `script` の pty はサイズ 0x0 で始まる。`stty rows/cols` を与えないと何も描画されない。
- ratatui は差分描画のため、キャプチャ上では文字列が断片化する。検索条件は緩めに書く。
- git 操作はキャプチャで判断せず、`git status --short` の前後を比較する。
- テスト用 repository は scratchpad に作り、この repository の working tree を検証用データで汚さない。
- `A` が HEAD と index を変更せず、approved event と `approved_diff_hash` だけを更新することを確認する。
- `z` がファイル本文を折り畳むだけで、コメントと Approve 状態を変更しないことを確認する。
- `h` と `l` が行番号の gutter を固定し、diff 本文だけを左右へスクロールすることを確認する。
- `miel wait` の順序競合は、submit の前後、active review 中の追加 submit、terminal event の各場合で確認する。
