# ADR 0020: session を primary key として review 履歴を残す

- 状態: Accepted
- 決定日: 2026-08-15

range を指定したレビューの session を HEAD ではなく指定文字列から作る scope に紐付ける決定は [ADR 0021](0021-review-revision-ranges-and-pull-requests.md) が加えた。
未コミット差分のレビューでは、session を HEAD に紐付ける決定を維持する。

## 背景

現行の runtime state はリポジトリごとに最新セッション分だけを平置きし、HEAD 変更時に一括退避する (`backups/generation-N/`)。この構造は以下の要求を満たせない。

- 過去に何を指摘し、agent がどう返したかを人間が後日辿れる。
- ブランチをまたいで作業する際、片方のブランチで submit せず放置したコメントを元のブランチへ戻ったときに再開したい。
- Approve 後に diff が変わっただけで承認が巻き戻る現在の挙動は、「approve → 新しいプロンプトで agent に別作業をさせる」局面で意図と食い違う。

ADR 0004 は runtime state を XDG state 配下に置くこと、ADR 0005 は HEAD 変更時に active state を整理して backup へ退避することを決めた。両方とも「最新 1 セッションのみを表に置く」前提で、上記要求とは合わない。

## 決定

repository ごとの runtime directory を、wire レイヤと storage レイヤの 2 段構成にする。

```
~/.local/state/miel/<repo-key>/
  event.md                     # wire: 発火中 event 本文
  event.ready.json             # wire: 発火中 event manifest
  manifest.json                # repo-wide: { "version": 1, "generation": u64 }
  sessions/
    <head-hash>-<id>/          # 1 session = 1 directory
      state.json               # id, head_hash, started_at, round, next_id, comments, viewed_files
      round-01/
        review.md              # 発火した review event の本文 (atomic write)
        done.md                # agent 完了報告 (atomic write)
      round-02/…
      approved.md              # approve event 本文 + { approved_at, approved_diff_hash, head } (atomic write)
```

- **session** は「最初の submit から approve または HEAD 離脱までの 1 レビューループ」。id は `sha256(unix_ts + pid + prev_id)` の先頭 16 hex を使い、prefix は付けない。
- **directory 名を `<head-hash>-<id>` にする** ことで、`ls sessions/<HEAD>-*/` 一発で「その HEAD に紐付いた session 群」を絞れる。全 `state.json` を舐めなくてよい。
- **approve は真の終端**。`approved.md` が置かれたら二度と復帰しない。approve 後に diff が変わっても既存 session は approved のまま歴史として残り、新しい submit は同 HEAD 下に別 session を生む。
- **HEAD 変更で cancelled event を発火するが storage は温存する**。session directory は残り、`state.json` の `head_hash` が現 HEAD と一致し `approved.md` が無い限り auto-resume 対象になる。これにより「ブランチ跨ぎで元に戻ったらコメントが復活」する。
- **auto-resume の invariant**: 現 HEAD で常に auto-resume するため、1 HEAD あたり未承認 session は最大 1 個しか存在しない。曖昧性は生まれない。
- **round-NN/*.md は「wire で流れた本文の echo」** として TUI が atomic write する。miel wait が読むのは top-level の `event.md` のままで、session directory を直接 poll する必要はない。
- **`generation` は manifest.json で repo-wide に管理**する。event の単調増加は全 session を跨ぐ必要があり、session state には持たせない。
- **backup 概念は廃止**する。HEAD が変わっても session directory がその場所に残るため、退避処理そのものが不要になる。

`state.json` の `session_id` は不要 (directory 名に含まれる)、`next_session_id` は不要 (random id)、`approved_diff_hash` は不要 (approved.md の frontmatter に事実として刻む) となる。

comment ID の scope は「session 内で単調増加、削除しない」に変わる。ADR 0017 の「HEAD 単位」から「session 単位」への読み替えで整合する (session が実質 HEAD lifecycle と対応するため人間の見え方は変わらない)。

session storage への書き込みは single writer なので atomic write は入れるが、body hash による tear-detection は不要。tear-detection は同時 reader (`miel wait` の polling) がある wire レイヤに限る。

## 影響

- 過去の全 review が session directory に残るため、後日 `cat sessions/<head>-<id>/round-01/review.md` で辿れる。数十件・数百件規模ではテキストで数 MB 程度に収まる。
- ブランチ切替や `git reset` で HEAD が離れても、元の HEAD に戻れば直近の未承認 session がそのまま復帰する。手動 backup 掘り起こしは不要になる。
- Approve 済み session は不可侵の履歴として残り、意図せず巻き戻ることが無い。「approve → 別プロンプトで作業」の追加変更は次 session として別 directory に積まれる。
- `sessions/<HEAD>-*/` を glob するだけで active/approved 判定ができるため、performance も layout の複雑さも増えない。
- `~/.local/state/miel/` の使用領域は放置で増える。この trade-off は「履歴を消さない」を意識した選択であり、削除したくなったら人間が `rm -rf ~/.local/state/miel/<repo-key>/sessions/<hash>-<id>/` で対応する。miel 自身は gc / prune の subcommand を提供しない (Claude Code などの周辺ツールも session 履歴の自動整理を持たないため、揃えた方が驚きが少ない)。
- ADR 0005 (HEAD 変更時の backup / cleanup) は本 ADR で supersede する。ADR 0004 (state を XDG state に置く) と ADR 0017 (HEAD 単位 comment ID) は方針として維持する。
- 未リリースのため旧 flat layout からの migration は実装しない。既存 `.miel/` 配下のデータは開発者の手で捨ててもらう。

## 却下した代替案

- **HEAD hash でフォルダを切り、round を平置き** (`sessions/<head>/round-NN/`): 「同一 HEAD で複数 session (approve 後の追加 submit、reset で HEAD が戻るケース)」で round 番号が衝突する。session と round の階層関係を潰せない。
- **session id を primary key にし HEAD は state.json 内**: HEAD 検索が `sessions/*/state.json` 全なめになる。auto-resume は起動ごとに走るので走査コストを避けたい。
- **session を分けず event log を append**: 1 review = 複数 event、1 session = 複数 round、という多層の関係を event 一次元に押し込むと後の集計や UI 表示で復元コストが高い。
- **approve を巻き戻し可能なまま維持**: 「approve → 別プロンプトで agent に追加作業させる」局面で、diff 変化を境に既存 session が un-approve されてしまい意図と乖離する。approve は不可逆にし、diff 変化後の新規指摘は次 session とする方が lifecycle が明確になる。
- **backup directory を残す**: 「keep everything」で session directory がそのまま歴史になるため、退避先を別に用意する動機が無い。backup は最新 1 世代しか使われず、prune ポリシーの決定が別途必要になる負債でもあった。
- **wire (`event.md`) を廃止し agent が session dir を直読する**: tear-detection と layer 分離のリスクが増える。数 KB の重複は運用上問題にならないので現行 2 レイヤを維持する。
