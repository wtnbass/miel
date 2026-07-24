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
- [x] crate metadata と MIT ライセンスを追加する。
- [ ] crate の公開対象ファイルを整理する。
- [ ] crates.io へ初回 publish する。
- [ ] Nix flake の package、app、overlay、development shell を公開環境で確認する。
- [ ] 各導入経路を clean environment で検証する。

## 次にやること

crates.io へ publish する前のローカル準備として、crate の公開対象ファイルを整理する。
`cargo package --list` には、実行ファイルの build と test に不要な開発用設定や `Cargo.toml.orig` が含まれている。
必要な source、test、埋め込み asset、README、ライセンスを残したうえで、`cargo package` の検証 build と、生成した package を展開した状態での `cargo test` が成功することを確認する。

## 関連

- [ADR 0007](../adr/0007-distribute-through-releases-cargo-and-nix.md)
