{ inputs, self, ... }:
{
  perSystem =
    {
      system,
      pkgs,
      lib,
      rustSource,
      ...
    }:
    let
      cargoCheck =
        name: command:
        pkgs.stdenv.mkDerivation {
          inherit name;
          src = rustSource;
          cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ../Cargo.lock; };
          nativeBuildInputs = with pkgs; [
            rustPlatform.cargoSetupHook
            cargo
            rustc
            clippy
            rustfmt
            pkg-config
            git
            dbus
          ];
          buildInputs = with pkgs; [
            gtk4
            libadwaita
          ];
          buildPhase = ''
            export HOME=$TMPDIR
            ${command}
          '';
          installPhase = "touch $out";
        };

      moduleTests = import ../tests/modules.nix {
        inherit lib pkgs self;
        nixosSystem = inputs.nixpkgs.lib.nixosSystem;
      };

      lint =
        pkgs.runCommand "flake-updater-lint"
          {
            nativeBuildInputs = [
              pkgs.desktop-file-utils
              pkgs.qt6.qtdeclarative
            ];
          }
          ''
            desktop-file-validate ${../data/io.github.gako358.FlakeUpdater.desktop}
            qmllint -I ${pkgs.quickshell}/lib/qt-6/qml ${../panel}/*.qml
            if grep -rEl 'NH_|programs\.nh' ${../crates} ${../modules} ${../panel}; then
              echo "found a reference to NH_ or programs.nh" >&2
              exit 1
            fi
            touch $out
          '';

      vmArgs = {
        inherit pkgs lib self;
        nixosTest = pkgs.testers.nixosTest;
      };
    in
    {
      checks = {
        tests = cargoCheck "flake-updater-tests" (
          "dbus-run-session --config-file=${pkgs.dbus}/share/dbus-1/session.conf -- "
          + "cargo test --workspace --locked --offline --no-fail-fast -- --test-threads=1"
        );
        clippy = cargoCheck "flake-updater-clippy" "cargo clippy --workspace --all-targets --locked --offline -- -D warnings";
        fmt = cargoCheck "flake-updater-fmt" "cargo fmt --all --check";
        inherit lint;
        nixos-module = moduleTests.nixosModuleTest;
        home-module = moduleTests.homeModuleTest;
      }
      // lib.optionalAttrs (system == "x86_64-linux") {
        vm = import ../tests/vm.nix vmArgs;
        vm-gnome = import ../tests/vm-desktop.nix (vmArgs // { desktop = "gnome"; });
        vm-cosmic = import ../tests/vm-desktop.nix (vmArgs // { desktop = "cosmic"; });
        vm-hyprland = import ../tests/vm-desktop.nix (vmArgs // { desktop = "hyprland"; });
      };
    };
}
