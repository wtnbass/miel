# outdated コメントを元の位置付近へ表示する

- 状態: Closed
- 完了日: 2026-07-23

## 目的

スニペット照合に失敗した (outdated になった) コメントを、可能な限り元の位置に近い場所へ表示する。
現状は無条件でファイル先頭 (`after_header`) に積まれるため、diff の規模が大きいと何を指摘したコメントか分かりにくい。

## 完了条件

- outdated コメントが、対象行が消える前の位置に近い hunk/行の付近に表示される。
- 対象範囲を含む hunk 自体が diff から消えた場合 (大規模な書き換えなど) は、現状どおりファイル先頭へフォールバックする。
- `src/app.rs` の TUI 表示 (`build_rows`) と review event 生成 (`build_review_entries` 相当) の両方で同じ配置規則を使う。
- 対象ファイルごと diff から消えた場合の扱い (末尾へまとめる挙動) は変更しない。

## 作業項目

- [x] `Anchor::Lines` に、スニペット取得時点の行番号を表示位置のフォールバック用ヒントとして追加する (再アタッチの照合基準はスニペット内容のまま変えない)。既存 `state.json` との後方互換を `#[serde(default)]` で確保する。
- [x] `find_snippet` が失敗したとき、ヒント行番号をもとに現在の diff 中で最も近い hunk/行の直後へ挿入位置を決めるヘルパーを実装する。
- [x] `build_rows` の配置を新しい共通ロジックへ置き換える。
- [x] review event の entries も同じ配置ロジックに揃える。
- [x] 該当 hunk が完全に無くなった場合はファイル先頭へフォールバックする。
- [x] 近傍配置、hunk 消失時のフォールバック、review event の並び、既存 state の後方互換を単体テストで確認する。

## 実装結果

- 行コメントの作成時に、選択範囲の末尾行番号を `Anchor::Lines.line` へ保存する。
- スニペット照合に失敗した場合、ヒント行を行番号範囲に含む hunk を元の hunk とみなし、その中で最も近い行の直後へコメントを配置する。
- 遠くの別 hunk しか残っていない場合は誤って付け直さず、ファイル先頭へ配置する。
- TUI の行構築と review event の並び順は `anchor_placement` を共有する。
- `line` が存在しない旧形式の `state.json` は `None` として読み込む。

## 検証方法

- `cargo fmt`
- `cargo clippy --all-targets`
- `cargo test` (95 tests passed)

## 関連

`docs/design.md` の「コメント」節へ、outdated コメントの配置規則を追記した。
