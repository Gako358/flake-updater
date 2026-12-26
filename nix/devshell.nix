_: {
  perSystem =
    { config, pkgs, ... }:
    {
      devShells.default = pkgs.mkShell {
        inherit (config.checks.pre-commit) shellHook;
        packages = with pkgs; [
          cargo
          rustc
          clippy
          rustfmt
          rust-analyzer
          pkg-config
          git
          nixfmt
          statix
          deadnix
          actionlint
          desktop-file-utils
          qt6.qtdeclarative
          quickshell
        ];
        buildInputs = with pkgs; [
          gtk4
          libadwaita
        ];
      };
    };
}
