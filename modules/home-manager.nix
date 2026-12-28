{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.flake-updater;
  system = pkgs.stdenv.hostPlatform.system;
  theme = import ./theme.nix { inherit lib; };

  args = config._module.args // config._module.specialArgs;
  flakes = lib.filter lib.isAttrs [
    (args.self or null)
    (args.inputs.self or null)
  ];
  foundRevision = lib.findFirst (value: value != null) null (
    map (flake: flake.rev or flake.dirtyRev or null) flakes
  );

  settingsFile = builtins.toFile "flake-updater-config.json" (
    builtins.toJSON (
      lib.filterAttrs (_: value: value != null) {
        kind = "home-manager";
        configuration = cfg.settings.configuration;
        remote = cfg.settings.remote;
        branch = cfg.settings.branch;
        checkout = cfg.settings.checkout;
        flake_dir = cfg.settings.flakeDir;
        interval_minutes = cfg.settings.intervalMinutes;
        ui = cfg.settings.ui;
        keep_generations = cfg.settings.keepGenerations;
        review_updates = cfg.settings.reviewUpdates;
      }
    )
  );

  daemonPath =
    lib.makeBinPath [
      pkgs.git
      pkgs.openssh
    ]
    + ":/run/current-system/sw/bin:%h/.nix-profile/bin:/nix/var/nix/profiles/default/bin:/usr/bin:/bin";
in
{
  options.services.flake-updater = {
    enable = lib.mkEnableOption "the flake-updater update daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${system}.flake-updater;
      defaultText = lib.literalExpression "flake-updater.packages.<system>.flake-updater";
      description = "The flake-updater daemon package.";
    };

    gtkPackage = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${system}.flake-updater-gtk;
      defaultText = lib.literalExpression "flake-updater.packages.<system>.flake-updater-gtk";
      description = "The GTK application package, unused when `settings.ui` is \"panel\".";
    };

    panelPackage = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${system}.flake-updater-panel;
      defaultText = lib.literalExpression "flake-updater.packages.<system>.flake-updater-panel";
      description = "The bundled Quickshell panel package, unused when `settings.ui` is \"gtk\".";
    };

    revision = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = foundRevision;
      defaultText = lib.literalExpression "the revision found via `self` or `inputs.self`";
      description = "The commit the running generation was built from.";
    };

    settings = {
      configuration = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The Home Manager configuration name. Needed only when it differs from both `user@host` and `user`; setting it also lets the daemon start without fetching or evaluating the flake. Defaults to `user@host`, falling back to `user`, or the choice made during setup.";
      };

      remote = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The git remote. Defaults to the one found and confirmed during setup.";
      };

      checkout = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The checkout path. Setting it together with `enable` skips the interactive setup question. Defaults to the one found and confirmed during setup.";
      };

      flakeDir = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The flake directory relative to the checkout. Defaults to the one derived during setup.";
      };

      branch = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The branch to track. Needed only when you do not want to follow the remote's default branch. Defaults to the one derived during setup.";
      };

      intervalMinutes = lib.mkOption {
        type = lib.types.ints.between 5 10080;
        default = 240;
        description = "How often to check the remote, in minutes.";
      };

      keepGenerations = lib.mkOption {
        type = lib.types.ints.between 2 99;
        default = 3;
        description = "The default number of generations to keep on a clean-up.";
      };

      reviewUpdates = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Whether a finished update stops at \"Ready to install\" instead of installing right away, so you can review it first. On by default.";
      };

      ui = lib.mkOption {
        type = lib.types.enum [
          "auto"
          "gtk"
          "panel"
        ];
        default = "auto";
        description = "Which interface to use. \"auto\" detects the desktop at runtime.";
      };

      theme = theme.options;
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ] ++ lib.optional (cfg.settings.ui != "panel") cfg.gtkPackage;
    dbus.packages = [ cfg.package ] ++ lib.optional (cfg.settings.ui != "panel") cfg.gtkPackage;
    xdg.configFile."flake-updater/config.json".source = settingsFile;

    home.extraBuilderCommands = lib.mkIf (cfg.revision != null) ''
      echo -n "${cfg.revision}" > $out/flake-updater-revision
    '';

    systemd.user.services.flake-updater = {
      Unit = {
        Description = "flake-updater daemon";
        X-SwitchMethod = "keep-old";
      };
      Install.WantedBy = [ "default.target" ];
      Service = {
        Type = "dbus";
        BusName = "io.github.gako358.FlakeUpdater1";
        Environment = "PATH=${daemonPath}";
        ExecStart = "${cfg.package}/bin/flake-updater daemon";
        Restart = "always";
        RestartSec = 1;
      };
    };

    systemd.user.services.flake-updater-panel = lib.mkIf (cfg.settings.ui != "gtk") {
      Unit = {
        Description = "flake-updater panel";
        X-SwitchMethod = "keep-old";
      };
      Service = {
        Environment = [
          "PATH=${daemonPath}"
          "QT_QUICK_BACKEND=software"
        ]
        ++ lib.mapAttrsToList (name: value: builtins.toJSON "${name}=${value}") (
          theme.environment cfg.settings.theme
        );
        ExecStart = "${cfg.panelPackage}/bin/flake-updater-panel";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };
  };
}
