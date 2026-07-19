# 配布経路を完成させる

- 状態: Open

## 目的

GitHub Releases、crates.io、Nix flake の三経路から、利用者が miel を再現可能な手順で導入できるようにする。

## 完了条件

- Linux と macOS 向け release binary が GitHub Releases へ自動添付される。
- `cargo install miel` で公開版を導入できる。
- `nix run github:wtnbass/miel` と flake overlay が公開版で動作する。
- README の導入手順が実際の公開経路と一致する。

## 作業項目

- [ ] GitHub Actions の release workflow を追加する。
- [ ] Linux と macOS の artifact を生成して release へ添付する。
- [ ] crate metadata と公開対象ファイルを確認する。
- [ ] crates.io へ初回 publish する。
- [ ] Nix flake の package、app、overlay、development shell を公開環境で確認する。
- [ ] 各導入経路を clean environment で検証する。

## 関連

- [ADR 0007](../adr/0007-distribute-through-releases-cargo-and-nix.md)

