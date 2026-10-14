# miel の現行設計

この文書は、miel の現在の挙動と実装が守る不変条件を記録する。
判断の理由は [ADR](adr/README.md)、利用者向けの操作説明は [README.md](../README.md) を参照する。

## 目的と範囲

miel は、コーディングエージェントが作った変更を人間が確認するための diff レビュー TUI である。
人間は差分へコメントを付け、Markdown event としてエージェントへ渡し、修正を確認してから現在の差分を明示的に Approve する。

同じリポジトリで同時に扱うエージェントは一つとする。

関連する判断は [ADR 0001](adr/0001-review-uncommitted-working-tree.md)、[ADR 0015](adr/0015-use-stage-toggle-without-diff-modes.md)、[ADR 0021](adr/0021-review-revision-ranges-and-pull-requests.md) を参照する。

## レビュー対象

レビュー対象は起動時の引数で決まり、TUI の起動中は変わらない。

| 引数 | old 側 | new 側 |
| --- | --- | --- |
| なし | HEAD | working tree (untracked を含む) |
| `<rev>` | `<rev>` と HEAD の merge-base | working tree (untracked を含む) |
| `<a>..<b>` | `<a>` | `<b>` の tree |
| `<a>...<b>` | `<a>` と `<b>` の merge-base | `<b>` の tree |
| `--pr <NUMBER>` | PR の base と head の merge-base | PR head を checkout 中なら working tree、それ以外は PR head の tree |

引数なしの場合を未コミット差分、それ以外を range 指定と呼ぶ。
range の片側を省略した場合は HEAD とする。
位置引数と `--pr` は同時に指定できない。
subcommand 名 (`review`、`wait`、`done`、`skill`) は位置引数より優先する。

rev は起動時と reload のたびに解決し直す。
したがって HEAD を含む指定は、エージェントの commit で HEAD が進むと新しい commit を差分に含める。
解決できない rev は起動時にエラーとする。

`--pr` は `gh pr view <NUMBER> --json baseRefOid,headRefOid` で base と head の commit を起動時に一度だけ取得する。
HEAD が PR head と同じか、その子孫であれば、PR head を checkout 中とみなす。
base または head の commit がローカルにない場合は、`git fetch` または `gh pr checkout <NUMBER>` を案内してエラーとする。
miel は fetch しない。

## git 操作と Approve

TUI は file status の色で git index の状態を表示する。
`a` はカーソルが属する file の stage 状態を切り替える。
unstaged と partially staged の file は working tree 全体を stage し、fully staged の file は file 全体を unstage する。
hunk 単位の部分 stage と commit は行わない。
レビュー対象は index の状態にかかわらず、old 側と new 側の全差分とする。

index の状態は new 側が working tree のときだけ表示する。
range 指定で HEAD と working tree の間に変更がない file は committed として扱い、`a` で stage しない。
new 側が commit の場合は、すべての file を committed として扱い、`a` を無効にする。

`A` は現在の差分を Approve する。
Approve は HEAD と index を変更せず、現在の正規化済み差分の SHA-256 hash を `approved_diff_hash` として保存する。
hash は差分の行に加えて new 側の file の実バイト列を含める。
new 側が working tree なら working tree の file、commit ならその tree の blob を使う。
差分の内容が変わると承認は失効するが、index の状態だけが変わっても失効しない。

未コミット差分のレビューでは、エージェントは review event への対応中に stage と commit を行わない。
range 指定のレビューでは、エージェントは review event への対応中に commit してよい。
Approve 後に人間から明示的な依頼があった場合は、エージェントが git 操作を実行してよい。

関連する判断は [ADR 0002](adr/0002-separate-approval-from-git-operations.md)、[ADR 0015](adr/0015-use-stage-toggle-without-diff-modes.md)、[ADR 0021](adr/0021-review-revision-ranges-and-pull-requests.md) を参照する。

## レビューのライフサイクル

セッションは、単一のエージェントと同じレビュー対象を確認する一連のループである。
最初の submit で開始し、Approve または未承認のまま scope が変わった時点で終了する。
コメントがなく submit しない場合は、セッションを作成しない。

scope はセッションを紐付ける識別子である。
未コミット差分では HEAD の commit hash、range 指定では指定文字列の SHA-256 hash の先頭 16 hex に `range-` を付けた値とする。
PR の指定文字列は `pr:<NUMBER>`、それ以外は `rev:<位置引数>` として hash する。
range 指定の scope は TUI の起動中に変わらないため、HEAD が動いてもセッションは終了しない。

ラウンドは、同じ scope のもとで submit するたびに増える通し番号である。
Approve ではリセットせず、scope が変わったときにリセットする。

Approve 後もコメント、ラウンド、レビュー履歴を残す。
同じ scope で差分が変わった場合は承認だけを失効し、次の submit で新しいセッションを開始する。

TUI は submit 後も終了しない。
ファイル変更を検知したときは通知だけを表示し、人間が `r` でリロードする。

## コメント

コメントは diff の追加行、削除行、文脈行、連続する範囲、またはファイル全体に付けられる。
レビュー全体への総評は独立したデータとして持たない。

コメントの状態は `draft`、`open`、`outdated`、`resolved` の四つである。
draft は submit で open になる。
リロード時に対象行が変化した open コメントは outdated になる。
outdated は自動で解決せず、人間が修正を確認して resolve する。
resolved は折りたたんで表示し、次の submit で active state から削除する。

行コメントは引用スニペットの内容で現在の diff へ再アタッチする。
コメント作成時の末尾行番号は、スニペット照合に失敗した場合の表示位置ヒントとしてのみ保存する。
ヒント行を含む hunk が残っていれば、その hunk 内で最も近い行の直後へ outdated コメントを表示し、review event でも同じ位置順に並べる。
既存 state のようにヒントがない場合や対象 hunk が消えた場合はファイル先頭へ置き、対象ファイルが diff から消えた場合はファイル順の末尾へまとめる。

コメント本文とインライン入力欄は、`  ┃ ` の表示幅を除いた端末幅で soft wrap する。
空白での分割を優先し、幅より長い単語や日本語の連続文字列は Unicode の端末表示幅に基づいて分割する。
端末幅が変わったときは表示行を再構築し、選択中の diff 行と入力末尾の実カーソル位置を維持する。
入力欄全体が画面高へ収まらない場合は末尾側を表示し、IME の preedit 位置を画面内に残す。

各 review event には、open と outdated の全コメントを含める。
各コメントには同じ scope の review lifecycle 内で単調増加し、削除後も再利用しない安定した ID を割り当てる。
scope 変更時の cleanup ではコメントを削除して次の ID を `1` へ戻す。
review 履歴上のコメントは session ID と comment ID の組で識別し、現在の state と TUI 内では comment ID だけで識別する。
review event のコメント見出しには `{#comment-N}` として ID を含め、エージェントの完了報告から指摘を参照できるようにする。
以前のラウンドから残るコメントには、持ち越し元のラウンドを記載する。
review event の見出し、状態表示、履歴注記、エージェント向け指示は英語で生成する。
人間が入力したコメント本文は翻訳せず、入力された言語のまま引用する。

## agent event protocol

TUI は `review`、`approved`、`cancelled` の Markdown event を発行する。
`miel wait` は未完了の event を stdout へ返し、event がなければ次の event まで待機する。
待機中は XDG state の repository directory を filesystem notification で監視し、通知が使えない場合と取りこぼし対策に限って一秒間隔で確認する。
`miel review` は skill を使わないエージェントや人間の確認用に最新の review を表示する。

range 指定の review event は frontmatter に `target: <指定文字列>` を持ち、本文の冒頭に比較対象を記載する。
review event の末尾には commit の扱いを記載する。
未コミット差分では stage と commit をしないこと、new 側が working tree の range 指定では commit してよいこと、new 側が commit の range 指定では修正を commit しないと差分に現れないことを伝える。

review event を受け取ったエージェントは、修正と検証を終えてから `miel done --message "<対応内容と検証結果>" --wait` を実行する。
`miel done` は active review の完了を記録し、`--message` があれば generation、session ID、round とともに完了報告へ保存する。
`miel done --wait` は完了を記録したまま次の event まで待機する。
approved と cancelled は terminal event であり、返した時点で完了する。

event は単調増加する generation で識別する。
セッション内の review event は session ID と round を持つ。
payload を先に保存し、hash を含む ready manifest を atomic rename で公開する。

mailbox は latest-wins とする。
未処理の review が複数あれば、累積内容を持つ最新世代だけを返す。
処理中の review は `miel done` または `miel done --wait` まで再配信し、その間に届いた次の review または terminal event は完了後に返す。
同一リポジトリで二つ目の waiter はエラーにする。

関連する判断は [ADR 0003](adr/0003-use-a-latest-wins-markdown-mailbox.md) を参照する。

## 保存場所と寿命

レビュー状態は、canonical worktree path から作る repository key ごとに XDG state へ保存する。
repository key はリポジトリ名と path hash を組み合わせ、同名リポジトリの衝突を避ける。

主な XDG state は次のとおりである。

```text
<repository-key>/
  event.md                 # wire: 発火中 event 本文 (最新のみ、上書き)
  event.ready.json         # wire: 発火中 event manifest (body hash 付き)
  manifest.json            # repo-wide: { "version": 1, "generation": u64 }
  sessions/
    <head-hash>-<id>/      # 1 session = 1 directory (id は 16 hex random)
      state.json           # id, scope, started_at, round, next_id, comments, viewed_files
      round-01/
        review.md          # 発火した review event の本文 (atomic write)
        done.md            # agent の完了報告 (atomic write)
      round-02/…
      approved.md          # approve event 本文 + audit frontmatter (approved_at, approved_diff_hash, head、range 指定では target と base も)
```

`event.md` と `event.ready.json` は `miel wait` と TUI の間の wire レイヤで、常に最新 1 event のみを保持する。
書き込みは `atomic_write` (tmp + rename) と body hash による tear-detection の 2 段で守る。
`sessions/<head>-<id>/` 配下は履歴レイヤで、TUI が single writer なので atomic write のみで tear-detection は不要とする。

`<head-hash>` は session の scope である。
未コミット差分では HEAD hash、range 指定では `range-<16 hex>` が入る。
session directory 名は「scope + id」の連結で、`ls sessions/<scope>-*/` 一発で「その scope に紐付いた session 群」を絞れる。
head hash は full 40 文字を使い、unborn HEAD は `unborn` に置き換える。
`state.json` の `scope` は旧形式の `head_hash` も読み取る。
approved.md の `head` は、未コミット差分では session の HEAD、range 指定では new 側の commit を記録する。
new 側が working tree の range 指定では、Approve 時点の HEAD を記録する。
id は `sha256(unix_nanos + pid)` の先頭 16 hex を使い、`session-` の prefix は付けない。

エージェントが書き込む cursor、waiter lock、完了報告は system temporary directory の `miel/<repository-key>/` に置く。
`agent.done` は generation、session ID、round、任意の message を持つ JSON とし、旧形式の generation だけの内容も読み取る。
完了報告は永続的な review 履歴ではなく、reload または次の event 公開時に削除する。
起動中の TUI は読み取った最新報告をメモリへ保持し、`m` で reload 後も確認できる。
これにより、sandbox 内のエージェントが XDG state を直接編集せずに済む。

関連する判断は [ADR 0004](adr/0004-store-runtime-state-outside-the-repository.md) と [ADR 0020](adr/0020-session-primary-review-history-layout.md) を参照する。

## セッションのライフサイクル

session は「最初の submit または最初の draft コメント発生から、approve または scope 離脱まで」の 1 レビューループを指す。
range 指定では scope が変わらないため、session は approve まで続く。
以下の HEAD 変更に関する記述は未コミット差分に適用する。

- 最初の書き込み時点で `sessions/<scope>-<id>/state.json` を生成 (materialize)、id を発番する
- `submit` 時に round を進め、`round-NN/review.md` へ review event 本文を echo する
- `agent.done` を消費する際、TUI が同じ session/round と判定できれば `round-NN/done.md` を echo する
- **approve は真の終端**。`approved.md` に event 本文と audit frontmatter を書き、Store は unmaterialized に戻る。以降の submit は新しい session directory を切る
- **HEAD 変更で cancelled event を発火するが storage は温存する**。session directory はそのまま残るため、同じ HEAD へ戻ってきたときに auto-resume 対象になる

auto-resume は「HEAD が変わったとき」および「起動時」に `sessions/<現在の scope>-*/` を glob し、`approved.md` の付いていない session directory を探す。
range 指定では、同じ指定文字列で起動し直したときに未承認の session へ復帰する。
存在すれば current session として復帰させ、コメントも viewed も round も引き継ぐ。
複数見つかった場合 (invariant 破綻) は諦めて fresh start に倒す。
「常に auto-resume する」ポリシーによって、1 scope あたり未承認 session は最大 1 個に保たれる。

approve 済み session は復帰しない。approve 後に diff が変わったり、agent が続けて別作業をしても既存 session は approved のまま歴史として残り、次の submit は同 HEAD 下に新しい session を作る。
履歴は自動削除せず、破棄したい場合は `rm -rf ~/.local/state/miel/<repo-key>/sessions/<hash>-<id>/` で人間が削除する。gc / prune の subcommand は用意しない。

このセクションの決定は [ADR 0020](adr/0020-session-primary-review-history-layout.md) が supersede した [ADR 0005](adr/0005-clean-up-review-state-when-head-changes.md) を置き換える。

## TUI

実装は Rust、clap、ratatui、git2、syntect、two-face を使用する。
diff は unified 形式で表示し、syntax highlight と行内差分を強調する。
syntax highlight は syntect の既定Syntaxとtwo-faceの追加Syntaxを使用し、拡張子に加えて`Dockerfile`や`Makefile`などのファイル名全体でもSyntaxを選択する。
正規表現engineはpure Rustのfancy-regexを維持し、この構成で利用できない一部の追加Syntaxは対象外とする。
判定順序と対応言語一覧、および `.jsonc` / `.json5` などの alias は [syntax-support.md](syntax-support.md) を参照する。
hunk 単位ではなくファイル本体を hunk 直前まで parse することで parser state を継承し、block comment や template literal の途中で始まる hunk でも正しく色付ける。old 側は old 側 commit の blob、new 側は working tree のファイルまたは new 側 commit の blob を line number で lookup する。両側が揃わない hunk (追加/削除、file 読み取り失敗) は per-hunk 独立の isolated stream にフォールバックし、少なくとも `-`/`+` 行の syntax state 相互汚染を起こさないようにする。
改行の検出には CRLF / CR / LF を等価に扱う正規表現 (`\r\n|\r|\n`) を使い、diff line の末尾に生の改行文字が残らないようにする。
highlight は専用の background thread で実行し、`ensure_highlight` はリクエストの投函だけを行う。UI は結果が届くまで plain diff で描画し、`poll_highlights` が届いたぶんを `highlights` に流し込んだ次の tick から色付き表示に切り替わる。reload 時は generation counter を上げ、飛び古い結果を破棄する。
UI 文言は英語とし、キーバインドは vim 風の固定とする。
詳細なキーマップと端末要件は [README.md](../README.md) を参照する。

配色は GitHub Primer の semantic color を土台にした Dark と Light の 2 パレットを持ち、起動時に 1 度だけ決める。走行中の切り替えは行わない。
選択は `--theme <auto|light|dark>` および環境変数 `MIEL_THEME` で行い、CLI が env より優先される。
`auto` の場合は `terminal-colorsaurus` 経由で OSC 11 と `COLORFGBG` を試し、応答しない端末では Dark に fall back する (誤検出時のコントラスト崩壊が Dark 側の方が小さいため)。
palette は `OnceLock` に格納し、`theme::accent()` などの薄い関数越しに参照する。syntax theme も同じ mode で GitHub Dark / GitHub Light を出し分ける。

diff は常にレビュー対象の全差分を表示し、new 側が working tree なら untracked file も含める。

コメント入力はUTF-8のchar境界を保つbyte offsetでcursorを管理し、途中への挿入、削除、左右移動、論理行の上下および先頭・末尾移動を行う。
入力中の`Alt+e`は現在の本文をsystem temporary directoryのMarkdown fileへ書き、`$VISUAL`または`$EDITOR`で編集する。
editorが正常終了したときだけ一時fileの内容をTUI入力へ戻し、コメントの永続化は通常どおり`Enter`で行う。
一時fileはeditor終了後に削除し、editorの起動失敗または異常終了時はTUI内の未保存本文を維持する。

`h` と `l` は行番号の gutter を固定したまま、diff 本文を一列ずつ左右へスクロールする。
`z` はファイルを viewed または unviewed にする。
viewed file はヘッダを残して本文とコメントを折り畳み、repository state に `path -> All file diff hash` として保存する。
リロードと TUI の再起動では hash が同じ file の viewed 状態を維持し、内容、status、path が変わった file は unviewed に戻す。
viewed は確認範囲を示す表示状態であり、ファイル単位の Approve ではない。
`Z` は fully staged かつ unviewed の全 file を一括で viewed にする。
partially staged と unstaged の file は対象にせず、stage 操作と viewed 状態は独立させる。

file tree sidebar は初期状態では非表示とし、`Ctrl+b` で表示または非表示にする。
表示時は tree、非表示時は diff へ focus し、表示中は `Ctrl+w h` と `Ctrl+w l` で pane 間を移動する。
sidebar は 32 columns の左右分割で、変更 file を directory-first の辞書順で表示する。
diff pane の file も同じ順序で表示する。

tree の file node は status、viewed、未解決 comment 数を表示し、現在 diff で選択している file を太字にする。
status の文字は `A`、`M`、`D`、`R` で変更種別を示し、untracked file は `?` で表示する。
status の色は赤を unstaged、黄を partially staged、緑を staged、accent 色を committed に対応させる。
補足 suffix は付けない。
directory node は配下の状態を集約しない。
tree cursor の移動は diff の位置を変えず、file node で `Enter` または `l` を押すと file header へ移動して diff に focus する。
directory は `h`、`l`、`Enter` で移動、展開、折り畳みを行う。
directory の展開状態は reload をまたいで TUI セッション内だけで保持する。
viewed の個別変更は diff pane の `z`、fully staged file の一括変更はどちらの pane でも `Z` で行う。

コメント入力は TUI 内にインラインで展開する。
確定は `Enter`、改行は常に `Ctrl+j`、キャンセルは `Esc` とする。
kitty keyboard protocol を検出できた端末経路では `Ctrl+Enter` も改行として扱い、入力中の案内へ表示する。
検出できない場合は `Ctrl+Enter` と `Enter` を識別できないため、案内には `Ctrl+j` だけを表示する。
`Shift+Enter` と `Alt+Enter` は改行操作として扱わない。
文字削除は `Backspace` または `Ctrl+h` とする。
入力中は端末の実カーソルを入力位置へ置き、IME の preedit 表示を支える。

マウスはスクロール、行選択、範囲選択、コメント開始の補助入力として扱う。
file header は行全体をクリック領域とし、その file の viewed 状態を切り替える。
sidebar では directory click、file click、scroll を扱う。
file click は対象 file の header へ移動して diff に focus する。

`O` は active なコメントだけを一覧する comment inbox を開く。
inbox は `draft`、`open`、`outdated` を diff の file 順にまとめ、diff に存在しない file のコメントを末尾の独立した group へ original snippet とともに表示する。
cursor は配列位置ではなく comment ID で保持し、resolve または delete 後は次、なければ前のコメントへ移動する。
`j` と `k` はコメント間を移動し、`Enter` は現在の diff に表示できるコメントへジャンプする。
`c` はコメントを編集し、`x` は resolve、`d` は削除、`O` と `Esc` は diff へ戻る。
diff に存在しないコメントは inbox 内で編集、resolve、削除できるが、`Enter` では移動しない。
入力中と確認 dialog の表示中はマウス操作を無視する。

ステータスラインの操作結果は、次のキー入力、クリック、ドラッグ、またはマウススクロールで消す。
working tree の変更検知と agent の作業完了は、reload が成功するまで表示する。
agent の作業完了通知では `m` から generation、session、round、対応内容と検証結果をモーダル表示する。
filesystem watcher の access event は非破壊の読み取りを表すため、working tree の変更として扱わない。
`.git` 配下は `HEAD`、`packed-refs`、`refs/` の変更だけを変更として扱い、commit や checkout による比較の端の移動を通知する。
コメント入力、範囲選択、Approve の確認は、対応するモードの間だけ案内を表示する。
表示優先順位は、確認、外部通知、操作結果、モードの案内、通常時のヒントとする。
右側には range 指定の指定文字列、ファイル位置、Approve 状態を表示する。
メッセージを時間で自動消去しない。

関連する判断は [ADR 0010](adr/0010-clear-status-messages-on-next-input.md)、[ADR 0012](adr/0012-persist-viewed-files-by-diff-hash.md)、[ADR 0013](adr/0013-navigate-diff-with-file-tree-sidebar.md)、[ADR 0015](adr/0015-use-stage-toggle-without-diff-modes.md)、[ADR 0017](adr/0017-add-comment-inbox-and-head-scoped-comment-ids.md) を参照する。

## project skill

`miel skill claude` は `.claude/skills/miel/SKILL.md` を生成し、`.claude/settings.json` の permission allow-list に必要な miel コマンドを追加する。
`miel skill codex` は `.codex/skills/miel/SKILL.md` を生成する。

生成する skill は、`wait`、review 対応、`done --wait`、terminal event までの共通ループを記載する。
同じ内容の再生成は成功し、異なる既存ファイルは `--force` がない限り保護する。
skill はバイナリへ埋め込み、既定では利用者の agent 設定へ自動インストールしない。

`--user` を指定すると、生成先を repository workdir ではなく `$HOME` にする。
`miel skill claude --user` は `~/.claude/skills/miel/SKILL.md` と `~/.claude/settings.json` を、`miel skill codex --user` は `~/.codex/skills/miel/SKILL.md` を生成する。
これにより、リポジトリごとに `miel skill` を打たずに全リポジトリで review loop を使える。

関連する判断は [ADR 0006](adr/0006-generate-project-agent-skills.md)、[ADR 0008](adr/0008-support-opt-in-user-level-skill-install.md) を参照する。

## 配布

配布経路は GitHub Releases、`cargo install`、Nix flake とする。
Linux と macOS の release binary を GitHub Releases へ添付する。
Nix flake は package、app、overlay、development shell を提供する。

配布作業の残項目は [Issue](ISSUE.md) を参照する。
関連する判断は [ADR 0007](adr/0007-distribute-through-releases-cargo-and-nix.md) を参照する。

## モジュール境界

- `src/main.rs` は端末 setup、TUI event loop、agent 向け subcommand の入口を担う。
- `src/app.rs` は `App` 構造体、キー / マウスの dispatch、cursor 移動、tree 連動、highlight 連携などの中核を担う。session と comment CRUD の詳細実装は同じ `App` の `impl` を `src/app/session.rs` と `src/app/comment.rs` に分けて置く。
- `src/app/session.rs` は session lifecycle (submit、approve、cancel、auto-resume、reload) と viewed / staging を担う。
- `src/app/comment.rs` は comment CRUD、コメント入力 (`InputState`) と外部 editor 連携、comment inbox、行アンカーの解決と soft wrap を担う。
- `src/event.rs` は event metadata、hash、terminal event の Markdown 生成を担う。
- `src/file_tree.rs` は path の directory 階層、展開状態、可視 node、tree cursor を扱う。
- `src/runtime.rs` は XDG state、event payload と manifest、agent cursor、waiter、backup を扱う。
- `src/state.rs` はコメント、round、session、generation、承認 hash を永続化する。
- `src/review.rs` は review event の Markdown 生成と履歴の rotation を担う。
- `src/skill.rs` は Claude Code と Codex 用の project skill を生成する。
- `src/ui.rs` は ratatui による描画を担う。
- `src/git.rs` はレビュー対象の解決、git2 による diff 収集と diff hash を担う。
- `src/target.rs` は CLI のレビュー対象の解釈、`gh` による PR の解決、session scope の生成を担う。
