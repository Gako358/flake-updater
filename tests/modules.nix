{
  lib,
  pkgs,
  self,
  nixosSystem,
}:
let
  system = pkgs.stdenv.hostPlatform.system;

  baseline = {
    system.stateVersion = lib.trivial.release;
    networking.hostName = "testhost";
    fileSystems."/" = {
      device = "/dev/disk/by-label/nixos";
      fsType = "ext4";
    };
    boot.loader.grub.enable = false;
  };

  evalNixos =
    {
      specialArgs ? { },
      modules ? [ ],
    }:
    nixosSystem {
      inherit system specialArgs;
      modules = [
        baseline
        self.nixosModules.default
      ]
      ++ modules;
    };

  readJSON = path: builtins.fromJSON (builtins.readFile path);

  expect = label: ok: if ok then true else throw "flake-updater module test failed: ${label}";

  checkClean =
    label: cfg:
    expect "${label}: assertions" (lib.all (a: a.assertion) cfg.assertions)
    && expect "${label}: warnings" (cfg.warnings == [ ]);

  # Case: enable = true alone.
  enableOnlyCfg = (evalNixos { modules = [ { services.flake-updater.enable = true; } ]; }).config;
  caseEnableOnly =
    checkClean "enable-only" enableOnlyCfg
    && expect "enable-only: unit condition" (
      enableOnlyCfg.systemd.user.services.flake-updater.unitConfig.ConditionGroup == "wheel"
    )
    && expect "enable-only: config file" (
      readJSON enableOnlyCfg.environment.etc."flake-updater/config.json".source == {
        kind = "nixos";
        host_name = "testhost";
        interval_minutes = 240;
        ui = "auto";
        keep_generations = 3;
        review_updates = true;
      }
    )
    && expect "enable-only: no revision" (enableOnlyCfg.system.configurationRevision == null);

  # Case: enable = true plus settings.checkout alone is a complete setup.
  checkoutOnlyCfg =
    (evalNixos {
      modules = [
        {
          services.flake-updater = {
            enable = true;
            settings.checkout = "/home/alice/dotfiles";
          };
        }
      ];
    }).config;
  caseCheckoutOnly =
    checkClean "checkout-only" checkoutOnlyCfg
    && expect "checkout-only: config file" (
      readJSON checkoutOnlyCfg.environment.etc."flake-updater/config.json".source == {
        kind = "nixos";
        host_name = "testhost";
        checkout = "/home/alice/dotfiles";
        interval_minutes = 240;
        ui = "auto";
        keep_generations = 3;
        review_updates = true;
      }
    );

  # Case: revision found via specialArgs.self.rev.
  revisionFromSelfCfg =
    (evalNixos {
      specialArgs.self = {
        rev = "1111111111111111111111111111111111111111";
      };
      modules = [ { services.flake-updater.enable = true; } ];
    }).config;
  caseRevisionFromSelf = expect "revision-from-self" (
    revisionFromSelfCfg.system.configurationRevision == "1111111111111111111111111111111111111111"
  );

  # Case: revision found via specialArgs.inputs.self.dirtyRev.
  revisionFromInputsSelfCfg =
    (evalNixos {
      specialArgs.inputs = {
        self = {
          dirtyRev = "2222222222222222222222222222222222222222-dirty";
        };
      };
      modules = [ { services.flake-updater.enable = true; } ];
    }).config;
  caseRevisionFromInputsSelf = expect "revision-from-inputs-self" (
    revisionFromInputsSelfCfg.system.configurationRevision
    == "2222222222222222222222222222222222222222-dirty"
  );

  # Case: revision found via a plain _module.args.self (no specialArgs).
  revisionFromModuleArgsCfg =
    (evalNixos {
      modules = [
        {
          _module.args.self = {
            rev = "3333333333333333333333333333333333333333";
          };
        }
        { services.flake-updater.enable = true; }
      ];
    }).config;
  caseRevisionFromModuleArgs = expect "revision-from-module-args" (
    revisionFromModuleArgsCfg.system.configurationRevision == "3333333333333333333333333333333333333333"
  );

  # Case: no self and no inputs.self anywhere, revision stays unset.
  revisionFromNoneCfg =
    (evalNixos { modules = [ { services.flake-updater.enable = true; } ]; }).config;
  caseRevisionFromNone = expect "revision-from-none" (
    revisionFromNoneCfg.system.configurationRevision == null
  );

  # Case: the user's own value wins over the found revision.
  userValueWinsCfg =
    (evalNixos {
      specialArgs.self = {
        rev = "4444444444444444444444444444444444444444";
      };
      modules = [
        {
          services.flake-updater.enable = true;
          system.configurationRevision = "explicit-value";
        }
      ];
    }).config;
  caseUserValueWins = expect "user-value-wins" (
    userValueWinsCfg.system.configurationRevision == "explicit-value"
  );

  # Case: every setting and users is set.
  allOptionsCfg =
    (evalNixos {
      modules = [
        {
          services.flake-updater = {
            enable = true;
            users = [
              "alice"
              "bob"
            ];
            settings = {
              configuration = "custom";
              remote = "git@example.com:user/repo.git";
              checkout = "/home/alice/repo";
              branch = "main";
              flakeDir = "nixos";
              intervalMinutes = 60;
              keepGenerations = 5;
              reviewUpdates = false;
              ui = "gtk";
            };
          };
        }
      ];
    }).config;
  caseAllOptionsSet =
    checkClean "all-options" allOptionsCfg
    && expect "all-options: unit condition" (
      allOptionsCfg.systemd.user.services.flake-updater.unitConfig.ConditionUser == [
        "|alice"
        "|bob"
      ]
    )
    && expect "all-options: config file" (
      readJSON allOptionsCfg.environment.etc."flake-updater/config.json".source == {
        kind = "nixos";
        host_name = "testhost";
        configuration = "custom";
        remote = "git@example.com:user/repo.git";
        branch = "main";
        checkout = "/home/alice/repo";
        flake_dir = "nixos";
        interval_minutes = 60;
        ui = "gtk";
        keep_generations = 5;
        review_updates = false;
      }
    );

  nixosOk =
    caseEnableOnly
    && caseCheckoutOnly
    && caseRevisionFromSelf
    && caseRevisionFromInputsSelf
    && caseRevisionFromModuleArgs
    && caseRevisionFromNone
    && caseUserValueWins
    && caseAllOptionsSet;

  freeformOption = lib.mkOption {
    type = lib.types.submodule { freeformType = lib.types.attrsOf lib.types.anything; };
    default = { };
  };

  stubOptions = {
    options = {
      home = freeformOption;
      dbus = freeformOption;
      xdg = freeformOption;
      systemd = freeformOption;
    };
  };

  evalHome =
    {
      specialArgs ? { },
      modules ? [ ],
    }:
    lib.evalModules {
      specialArgs = specialArgs // {
        inherit pkgs;
      };
      modules = [
        stubOptions
        self.homeModules.default
      ]
      ++ modules;
    };

  homeEnableCfg = (evalHome { modules = [ { services.flake-updater.enable = true; } ]; }).config;
  caseHomeEnableOnly =
    expect "home enable-only: packages" (lib.length homeEnableCfg.dbus.packages == 2)
    && expect "home enable-only: switch method" (
      homeEnableCfg.systemd.user.services.flake-updater.Unit.X-SwitchMethod == "keep-old"
    )
    && expect "home enable-only: PATH includes /run/current-system/sw/bin" (
      lib.hasInfix "/run/current-system/sw/bin" homeEnableCfg.systemd.user.services.flake-updater.Service.Environment
    )
    && expect "home enable-only: config file" (
      readJSON homeEnableCfg.xdg.configFile."flake-updater/config.json".source == {
        kind = "home-manager";
        interval_minutes = 240;
        ui = "auto";
        keep_generations = 3;
        review_updates = true;
      }
    )
    && expect "home enable-only: no revision" (homeEnableCfg.services.flake-updater.revision == null);

  homeRevisionCfg =
    (evalHome {
      specialArgs.self = {
        rev = "5555555555555555555555555555555555555555";
      };
      modules = [ { services.flake-updater.enable = true; } ];
    }).config;
  caseHomeRevision =
    expect "home revision: option" (
      homeRevisionCfg.services.flake-updater.revision == "5555555555555555555555555555555555555555"
    )
    && expect "home revision: builder command" (
      lib.hasInfix "5555555555555555555555555555555555555555" homeRevisionCfg.home.extraBuilderCommands
    );

  # Case: enable = true plus settings.checkout alone is a complete setup.
  homeCheckoutOnlyCfg =
    (evalHome {
      modules = [
        {
          services.flake-updater = {
            enable = true;
            settings.checkout = "/home/alice/dotfiles";
          };
        }
      ];
    }).config;
  caseHomeCheckoutOnly = expect "home checkout-only: config file" (
    readJSON homeCheckoutOnlyCfg.xdg.configFile."flake-updater/config.json".source == {
      kind = "home-manager";
      checkout = "/home/alice/dotfiles";
      interval_minutes = 240;
      ui = "auto";
      keep_generations = 3;
      review_updates = true;
    }
  );

  homeOk = caseHomeEnableOnly && caseHomeCheckoutOnly && caseHomeRevision;
in
{
  nixosModuleTest =
    assert nixosOk;
    pkgs.runCommand "flake-updater-nixos-module-test" { } "touch $out";
  homeModuleTest =
    assert homeOk;
    pkgs.runCommand "flake-updater-home-module-test" { } "touch $out";
}
