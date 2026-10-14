# Architecture Decision Records

ADR は、後から見直す価値がある重要な設計判断について、背景、決定、影響、却下した代替案を残す。
現在の挙動そのものは [design.md](../design.md) を正とする。

## 一覧

- [ADR 0001: 未コミットの working tree 全体をレビューする](0001-review-uncommitted-working-tree.md)
- [ADR 0002: Approve と git 操作を分離する](0002-separate-approval-from-git-operations.md)
- [ADR 0003: latest-wins の Markdown mailbox を使う](0003-use-a-latest-wins-markdown-mailbox.md)
- [ADR 0004: runtime state をリポジトリ外へ保存する](0004-store-runtime-state-outside-the-repository.md)
- [ADR 0005: HEAD 変更時に review state を整理する](0005-clean-up-review-state-when-head-changes.md)
- [ADR 0006: project agent skill をバイナリから生成する](0006-generate-project-agent-skills.md)
- [ADR 0007: Releases、Cargo、Nix で配布する](0007-distribute-through-releases-cargo-and-nix.md)
- [ADR 0008: 明示フラグによる user-level skill install を許可する](0008-support-opt-in-user-level-skill-install.md)
- [ADR 0009: index 操作を除き、ファイルを折り畳めるようにする](0009-remove-index-controls-and-add-file-folding.md)
- [ADR 0010: ステータスメッセージの寿命を状態と入力で決める](0010-clear-status-messages-on-next-input.md)
- [ADR 0011: index 状態で diff の表示を切り替える](0011-filter-diff-display-by-index-state.md)
- [ADR 0012: file diff hash で viewed 状態を永続化する](0012-persist-viewed-files-by-diff-hash.md)
- [ADR 0013: file tree sidebar から diff を移動する](0013-navigate-diff-with-file-tree-sidebar.md)
- [ADR 0014: file 単位の stage 操作を復活させる](0014-restore-file-staging.md)
- [ADR 0015: diff mode を廃止して stage toggle と viewed を使う](0015-use-stage-toggle-without-diff-modes.md)
- [ADR 0016: comment ID と完了報告でレビュー対応を結び付ける](0016-link-comments-and-agent-completion-reports.md)
- [ADR 0017: comment inbox と HEAD 単位の comment ID を使う](0017-add-comment-inbox-and-head-scoped-comment-ids.md)
- [ADR 0018: two-face で syntax highlight を拡張する](0018-extend-syntax-highlighting-with-two-face.md)
- [ADR 0019: comment入力をTUIと外部editorで継続する](0019-edit-comments-in-tui-and-external-editor.md)
- [ADR 0020: session を primary key として review 履歴を残す](0020-session-primary-review-history-layout.md)
- [ADR 0021: revision range と pull request をレビュー対象にする](0021-review-revision-ranges-and-pull-requests.md)

## 状態

- Proposed は提案中であり、実装の根拠にはしない。
- Accepted は現在採用している判断である。
- Superseded は別の ADR に置き換えられた判断である。
- Deprecated は置き換えを定めずに廃止した判断である。

既存の Accepted ADR を変更する場合は、本文を遡及的に書き換えず、新しい ADR から置き換える。
誤字、リンク、判断を変えない補足は既存 ADR を直接修正してよい。

## 旧 design doc との対応

旧 `design_doc.md` の決定 1 から 21 は、次のように再編した。

| 旧決定 | 移行先 |
| --- | --- |
| 1、9、10、11、19 | ADR 0003、ADR 0004 |
| 2、4、5 | ADR 0002、ADR 0005 |
| 3、17 | ADR 0001 |
| 6、7、8、12 から 16 | `docs/design.md` の lifecycle、comment、TUI |
| 18 | ADR 0007 |
| 20、21 | ADR 0006 |
