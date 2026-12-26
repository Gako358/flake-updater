{ self, ... }:
{
  flake.nixosModules.default = import ../modules/nixos.nix { inherit self; };
  flake.homeModules.default = import ../modules/home-manager.nix { inherit self; };
}
