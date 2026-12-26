_: {
  perSystem =
    { lib, pkgs, ... }:
    let
      rustSource = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          ../Cargo.toml
          ../Cargo.lock
          ../rustfmt.toml
          ../crates
        ];
      };

      cargoLock = {
        lockFile = ../Cargo.lock;
      };

      flake-updater = pkgs.rustPlatform.buildRustPackage {
        pname = "flake-updater";
        version = "0.1.0";
        src = rustSource;
        inherit cargoLock;
        cargoBuildFlags = [
          "-p"
          "flake-updater"
          "-p"
          "flake-updater-helper"
        ];
        doCheck = false;
        postInstall = ''
          mkdir -p $out/libexec
          mv $out/bin/flake-updater-helper $out/libexec/flake-updater-helper

          install -Dm644 ${../data/io.github.gako358.FlakeUpdaterHelper1.conf} \
            $out/share/dbus-1/system.d/io.github.gako358.FlakeUpdaterHelper1.conf
          install -Dm644 ${../data/io.github.gako358.FlakeUpdaterHelper1.service} \
            $out/share/dbus-1/system-services/io.github.gako358.FlakeUpdaterHelper1.service
          install -Dm644 ${../data/io.github.gako358.FlakeUpdater1.service} \
            $out/share/dbus-1/services/io.github.gako358.FlakeUpdater1.service
          install -Dm644 ${../data/io.github.gako358.FlakeUpdater.policy} \
            $out/share/polkit-1/actions/io.github.gako358.FlakeUpdater.policy
          install -Dm644 ${../data/io.github.gako358.FlakeUpdater.desktop} \
            $out/share/applications/io.github.gako358.FlakeUpdater.desktop
          install -Dm644 ${../data/io.github.gako358.FlakeUpdater.svg} \
            $out/share/icons/hicolor/scalable/apps/io.github.gako358.FlakeUpdater.svg
        '';
        meta.mainProgram = "flake-updater";
      };

      flake-updater-gtk = pkgs.rustPlatform.buildRustPackage {
        pname = "flake-updater-gtk";
        version = "0.1.0";
        src = rustSource;
        inherit cargoLock;
        cargoBuildFlags = [
          "-p"
          "flake-updater-gtk"
        ];
        nativeBuildInputs = [
          pkgs.pkg-config
          pkgs.wrapGAppsHook4
        ];
        buildInputs = [
          pkgs.gtk4
          pkgs.libadwaita
        ];
        doCheck = false;
        postInstall = ''
          mkdir -p $out/share/dbus-1/services
          substitute ${../data/io.github.gako358.FlakeUpdater.service.in} \
            $out/share/dbus-1/services/io.github.gako358.FlakeUpdater.service \
            --subst-var-by out $out
        '';
        meta.mainProgram = "flake-updater-gtk";
      };

      flake-updater-panel = pkgs.stdenvNoCC.mkDerivation {
        pname = "flake-updater-panel";
        version = "0.1.0";
        src = ../panel;
        dontBuild = true;
        nativeBuildInputs = [ pkgs.makeWrapper ];
        installPhase = ''
          runHook preInstall
          mkdir -p $out/share/flake-updater-panel
          cp -r . $out/share/flake-updater-panel/
          makeWrapper ${lib.getExe pkgs.quickshell} $out/bin/flake-updater-panel \
            --add-flags "--path $out/share/flake-updater-panel"
          runHook postInstall
        '';
        meta.mainProgram = "flake-updater-panel";
      };
    in
    {
      _module.args.rustSource = rustSource;
      packages = {
        default = flake-updater;
        inherit flake-updater flake-updater-gtk flake-updater-panel;
      };
    };
}
