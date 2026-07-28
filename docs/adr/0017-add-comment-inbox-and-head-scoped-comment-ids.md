# ADR 0017: comment inbox と HEAD 単位の comment ID を使う

- 状態: Accepted
- 決定日: 2026-07-28

## 背景

diff から file が消えると、その file に残る outdated comment は active state と review event に存在していても通常の diff rows へ配置できない。
仮想 file や comment rows を diff 末尾へ混ぜると、file index を前提とする sticky header、syntax highlight、sidebar 同期へ例外が広がる。

ADR 0016 は comment ID を repository 内で再利用しないとした。
しかし ID の役割は同じ HEAD の review lifecycle 内で指摘と応答を結ぶことであり、HEAD cleanup 後の無関係なコメントまで通し番号にする必要はない。

## 決定

diff view と独立した comment inbox を設ける。
inbox は `draft`、`open`、`outdated` の全コメントをfileごとに表示し、diff に存在しないfileを末尾の独立したgroupへoriginal snippetとともに表示する。
inboxのcursorはcomment IDで保持する。
通常のdiff rowsへ仮想fileを追加しない。

inboxではコメント間の移動、diff上のコメントへのジャンプ、編集、resolve、削除を行える。
diffに存在しないコメントはジャンプできないが、その他の操作は同じように行える。
resolved commentは既定のinboxに表示しない。

comment IDは同じHEADのreview lifecycle内で単調増加させ、削除したIDを再利用しない。
HEAD変更時の`clear_for_head`でコメントを削除し、次のIDを`1`へ戻す。
現在のstateとTUIではcomment IDだけを使い、review履歴ではsession IDとcomment IDの組で識別する。

この決定はADR 0016を置き換える。
ADR 0016で定めたreview eventへのID掲載と、`miel done --message`による完了報告は維持する。

## 影響

人間はdiffから消えたfileの指摘を見失わず、同じinboxからresolveまたは編集できる。
comment一覧はdiffのrow modelから分離され、fileが存在しない場合の例外をdiff描画へ持ち込まない。

HEAD変更後は過去と同じ数値IDが再登場する。
単独の`comment-N`はrepository全履歴で一意ではなく、履歴を参照するときはsession IDも必要になる。

複数のTUI processが同じstateを同時更新する競合は、このID lifecycleでは解決しない。
厳密なsingle writer制御が必要になった場合は、repository stateのwriter lockを別途設計する。

## 却下した代替案

- diff末尾へ仮想fileを追加する案は、既存のfile index前提を崩すため採用しない。
- diffから消えたコメント専用modalは、通常コメントの俯瞰と操作に再利用できないため採用しない。
- comment IDをrepository全体で増加し続ける案は、HEAD cleanup後のIDを人間が読みやすい小さな番号へ戻すため採用しない。
- resolved commentも常にinboxへ表示する案は、activeな指摘の確認を妨げるため採用しない。
