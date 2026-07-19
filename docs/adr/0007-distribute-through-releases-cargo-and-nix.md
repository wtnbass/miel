# ADR 0007: Releases、Cargo、Nix で配布する

- 状態: Accepted
- 決定日: 2026-07-19

## 背景

miel は端末で繰り返し起動し、エージェントからも `miel wait` と `miel done` を呼び出す。
そのため、単発実行、PATH への常設、Rust 利用者、Nix 利用者をそれぞれ支える配布経路が必要である。

## 決定

Linux と macOS の binary を GitHub Releases へ添付する。
crate を公開し、Cargo から導入できるようにする。
Nix flake から package、app、overlay、development shell を提供する。
常駐 daemon や platform 固有 installer は導入しない。

## 影響

利用者は環境に応じて release binary、Cargo、Nix を選択できる。
release workflow、crate publish、複数 platform の artifact 検証が必要になる。

## 却下した代替案

- Nix のみに限定する案は、利用できる環境を狭めるため却下した。
- Cargo install のみに限定する案は、利用者へ Rust toolchain を要求するため却下した。
- 常駐 service を含む installer は、単一 binary の CLI という構成に不要なため却下した。

