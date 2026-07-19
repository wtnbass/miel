# ADR 0006: project agent skill をバイナリから生成する

- 状態: Accepted
- 決定日: 2026-07-22

## 背景

エージェントが miel の protocol を正しく扱うには、wait、review 対応、done、terminal event までの手順と、review 中の git 操作禁止を知る必要がある。
Claude Code と Codex は project skill の配置先が異なる。
外部 URL から自動導入すると、version と内容の対応が不明確になり、利用者の agent 設定を暗黙に変更する。

## 決定

共通の `SKILL.md` template を miel binary へ埋め込む。
`miel skill claude` は repository root の `.claude/skills/miel/SKILL.md` へ生成する。
同時に `.claude/settings.json` の permission allow-list へ、必要な miel command を既存設定を保ったまま merge する。
`miel skill codex` は `.codex/skills/miel/SKILL.md` へ生成する。

同一内容の再生成は成功とする。
異なる既存 file は変更せず、`--force` を指定した場合だけ置き換える。
利用者の global agent 設定へは自動インストールしない。

## 影響

実行中の miel と同じ protocol を記述した skill を repository 単位で生成できる。
Claude Code と Codex は同じ review loop を共有できる。
利用者が変更した skill は、明示的な `--force` なしに失われない。

## 却下した代替案

- README の手順を手作業でコピーする案は、version ごとの差分と配置ミスが生じるため却下した。
- 外部 URL から template を取得する案は、offline 利用と binary version との対応を損なうため却下した。
- global 設定へ自動導入する案は、作用範囲が広すぎるため却下した。

