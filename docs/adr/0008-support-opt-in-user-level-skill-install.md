# ADR 0008: 明示フラグによる user-level skill install を許可する

- 状態: Accepted
- 決定日: 2026-07-23

## 背景

[ADR 0006](0006-generate-project-agent-skills.md) は project skill の生成方式を決め、「利用者の global agent 設定へは自動インストールしない」とし、却下した代替案として「global 設定へ自動導入する案は、作用範囲が広すぎるため却下した」と記録した。

これは repository 単位で `miel skill` を実行する前提のもとで、フラグなしの既定動作が黙って global 設定を書き換えることを避ける判断だった。
一方で、複数リポジトリで miel を使う利用者は、リポジトリごとに `miel skill` を打ち直す必要がある。
Claude Code は project skill (`.claude/skills/`) と別に、全リポジトリで有効な personal skill (`~/.claude/skills/`) を公式にサポートしている。
Codex も同じ相対構造 (`.codex/skills/`) を `$HOME` 直下に持てることを実機で確認した。

## 決定

`miel skill claude|codex` に `--user` flag を追加する。
`--user` を指定した場合は、install の基準ディレクトリを repository workdir ではなく `$HOME` にする。

- `miel skill claude --user` → `~/.claude/skills/miel/SKILL.md`
- `miel skill codex --user` → `~/.codex/skills/miel/SKILL.md`

Claude の permission allow-list マージも同じ基準ディレクトリに従う。
`--user` のときは `~/.claude/settings.json` へマージする。
`--force` は scope に関わらず同じ意味 (異なる既存内容を明示的に置き換える) を保つ。

既定 (flag なし) は変更しない。repository workdir を基準にした project scope のままとする。

## 影響

利用者は `--user` を一度実行すれば、以降のリポジトリで `miel skill` を打たずに Claude Code / Codex の review loop を使える。
既定動作は ADR 0006 のまま維持されるため、明示的に要求しない限り global 設定は変更されない。

## 却下した代替案

- 既定を user-level install に変える案は、リポジトリごとに異なる miel version や skill 内容を追従できなくなるため却下した。
- user-level install を別 binary や別コマンド (`miel skill-global` 等) に分離する案は、`--force` などの既存オプションと重複する構造になるため却下した。

## ADR 0006 との関係

ADR 0006 の「global 設定へ自動導入する案は、作用範囲が広すぎるため却下した」は、flag なしの既定動作を対象にした判断であり、本 ADR が追加する明示的な opt-in とは矛盾しない。
ADR 0006 の decision 本文はそのまま有効とし、本 ADR で `--user` の扱いを追加する。
