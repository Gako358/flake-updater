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
  revision = lib.findFirst (value: value != null) null (
    map (flake: flake.rev or flake.dirtyRev or null) flakes
  );

  settingsFile = builtins.toFile "flake-updater-config.json" (
    builtins.toJSON (
      lib.filterAttrs (_: value: value != null) {
        kind = "nixos";
        host_name = config.networking.hostName;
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
in
{
  options.services.flake-updater = {
    enable = lib.mkEnableOption "the flake-updater update daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${system}.flake-updater;
      defaultText = lib.literalExpression "flake-updater.packages.<system>.flake-updater";
      description = "The flake-updater daemon and helper package.";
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

    users = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Users to run the daemon for. The empty list means every member of `wheel`.";
    };

    settings = {
      configuration = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The NixOS configuration name. Needed only when it differs from the host name; a wrong name shows up as a build error. Defaults to the host name, or the choice made during setup.";
      };

      remote = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The git remote. Defaults to the one found and confirmed during setup.";
      };

      checkout = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "The checkout path. Setting it together with `enable` is a complete setup: no question is asked, and the daemon is ready without fetching or evaluating the flake. Defaults to the one found and confirmed during setup.";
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
    system.configurationRevision = lib.mkIf (revision != null) (lib.mkDefault revision);

    security.polkit.enable = true;
    environment.systemPackages = [
      cfg.package
    ]
    ++ lib.optional (cfg.settings.ui != "panel") cfg.gtkPackage;
    services.dbus.packages = [
      cfg.package
    ]
    ++ lib.optional (cfg.settings.ui != "panel") cfg.gtkPackage;
    environment.etc."flake-updater/config.json".source = settingsFile;

    systemd = {
      services.flake-updater-helper = {
        restartIfChanged = false;
        path = [
          config.nix.package
          config.systemd.package
        ];
        serviceConfig = {
          Type = "dbus";
          BusName = "io.github.gako358.FlakeUpdaterHelper1";
          ExecStart = "${cfg.package}/libexec/flake-updater-helper serve";
          RuntimeDirectory = "flake-updater-helper";
          RuntimeDirectoryMode = "0700";
          RuntimeDirectoryPreserve = "yes";
          ProtectSystem = "strict";
          ProtectHome = true;
          PrivateTmp = true;
          NoNewPrivileges = true;
          RestrictAddressFamilies = [ "AF_UNIX" ];
        };
      };

      user.services = {
        flake-updater = {
          wantedBy = [ "default.target" ];
          unitConfig =
            if cfg.users == [ ] then
              { ConditionGroup = "wheel"; }
            else
              { ConditionUser = map (user: "|${user}") cfg.users; };
          restartIfChanged = false;
          path = [
            pkgs.git
            pkgs.openssh
            config.nix.package
            config.systemd.package
            "/run/current-system/sw"
            "/etc/profiles/per-user/%u"
          ];
          serviceConfig = {
            Type = "dbus";
            BusName = "io.github.gako358.FlakeUpdater1";
            ExecStart = "${cfg.package}/bin/flake-updater daemon";
            Restart = "always";
            RestartSec = 1;
          };
        };

        flake-updater-panel = lib.mkIf (cfg.settings.ui != "gtk") {
          restartIfChanged = false;
          path = [ cfg.package ];
          environment = {
            QT_QUICK_BACKEND = "software";
          }
          // theme.environment cfg.settings.theme;
          serviceConfig = {
            ExecStart = "${cfg.panelPackage}/bin/flake-updater-panel";
            Restart = "on-failure";
            RestartSec = 2;
          };
        };
      };
    };
  };
}
