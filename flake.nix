{
  description = "miel — diff review TUI for working with coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "aarch64-darwin" "x86_64-darwin" "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      # overlay からも packages からも同じ定義を使う。libgit2 は libgit2-sys の
      # vendored ビルドに任せる (バージョン互換を crate 側に揃えるため)
      mkMiel = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "miel";
        version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
        src = self;
        cargoLock.lockFile = ./Cargo.lock;
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = [ pkgs.zlib ];
        meta = {
          description = "Diff review TUI for working with coding agents";
          homepage = "https://github.com/wtnbass/miel";
          mainProgram = "miel";
        };
      };
    in
    {
      packages = forAllSystems (pkgs: rec {
        miel = mkMiel pkgs;
        default = miel;
      });

      # 他の flake から: nixpkgs.overlays = [ miel.overlays.default ]; で pkgs.miel が使える
      overlays.default = final: prev: { miel = mkMiel final; };
    };
}
