# ADR 0018: two-face で syntax highlight を拡張する

- 状態: Accepted
- 決定日: 2026-07-28

## 背景

miel は syntect の既定Syntaxを使っているが、TypeScript、TSX、TOML、Dockerfile、Nix、Terraformなど、一般的なreview対象の一部を含まない。
また、Syntaxの選択に拡張子だけを使っているため、既定Syntaxに含まれるMakefileなども認識できない。

個別のSublime Text Syntaxをrepositoryへ追加すると対象を絞れる一方、定義の更新、互換性、licenseの管理をmiel側で継続する必要がある。
tree-sitterへの移行は言語ごとのgrammarとhighlight queryが必要になり、diff TUIのSyntax追加としては変更範囲が大きい。

## 決定

bat projectがcurateしたsyntect向けSyntaxを組み込むtwo-faceを使用する。
syntectとtwo-faceはpure Rustのfancy-regex featureで揃え、native regex dependencyを追加しない。
SyntaxSetはtwo-faceの`extra_newlines`から構築し、syntectの既定Syntaxと追加Syntaxを同じ経路で扱う。

Syntaxはファイル名全体を先に照合し、見つからない場合に拡張子を照合する。
実ファイルの先頭行は読まず、削除済みfileのdiffでも同じ判定を行えるようにする。

## 影響

TypeScript、TSX、TOML、Dockerfile、Nix、Terraform、Vue、Svelte、Kotlin、Swift、Dartなどを追加の設定なしでhighlightできる。
Dockerfile、Makefileなど拡張子を持たないfileもhighlightできる。

追加のSyntax dumpによってbinary sizeと起動時のSyntaxSet構築costが増える。
fancy-regexで利用できないJavaScript Babel、PowerShellなど一部のSyntaxは追加されない。
各Syntaxに含まれるlicenseはtwo-faceのacknowledgementに従う。

## 却下した代替案

- syntectの既定Syntaxだけを維持する案は、TypeScriptやTOMLなど頻出形式をhighlightできないため採用しない。
- 必要なSyntaxだけをrepositoryへvendorする案は、更新とlicense管理をmiel側で継続する必要があるため採用しない。
- onig featureへ切り替える案は、一部Syntaxのためにnative dependencyを追加するため採用しない。
- tree-sitterへ移行する案は、言語ごとのgrammarとqueryの管理が必要になり、今回の目的に対して変更範囲が大きいため採用しない。
