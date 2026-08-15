# ADR 0005: HEAD 変更時に review state を整理する

- 状態: Superseded by [ADR 0020](0020-session-primary-review-history-layout.md)
- 決定日: 2026-07-22

## 背景

コメントの位置、ラウンド、承認 hash は特定の HEAD を基準にしている。
commit や checkout で HEAD が変わった後も同じ active state を使うと、コメントの対象と実際の差分が一致しない。
ただし、Approve 前に HEAD が変わった場合は、未完了のレビュー情報を調査できる形で残したい。

## 決定

保存した HEAD と現在の HEAD が異なる場合は、active なコメント、ラウンド、セッション、承認 hash、review 履歴を整理する。

Approve 済みの場合は backup を作らず削除する。
Approve 前の場合は state と review 履歴を generation ごとの backup へ退避し、対象のエージェントへ cancelled event を発行してから active state を初期化する。
event generation の単調増加値は保持する。

## 影響

新しい HEAD のレビューは、古い位置情報やラウンドを引き継がずに始まる。
未承認のレビューは調査用に回収できる。
backup は放置すると増え続けるため、保存数または保存期間に基づく prune が必要になる。

## 却下した代替案

- HEAD が変わっても active state を残す案は、コメントの基準が壊れるため却下した。
- すべての HEAD 変更で backup を作る案は、Approve 済みの不要な data が増えるため却下した。
- 未承認 state も即時削除する案は、意図しない HEAD 変更の調査情報を失うため却下した。

