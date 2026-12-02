{
  description = "mage: a GPUI coding agent";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { nixpkgs, ... }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      mage = pkgs: args: pkgs.callPackage ./packaging/default.nix args;
    in
    {
      # nix build              all providers (the default)
      # nix build .#no-china   without the Chinese model clouds
      # nix build .#us         US services only
      # nix build .#airgap     local and self-hosted servers only
      # nix build .#strict     no YOLO mode, sandbox always on
      packages = forAllSystems (pkgs: {
        default = mage pkgs { };
        no-china = mage pkgs {
          flavor = "no-china";
          noDefaultFeatures = true;
          features = [ "cloud" "intl" "yolo" "languages" "kanban" ];
        };
        us = mage pkgs {
          flavor = "us";
          noDefaultFeatures = true;
          features = [ "cloud" "yolo" "languages" "kanban" ];
        };
        airgap = mage pkgs {
          flavor = "airgap";
          noDefaultFeatures = true;
          features = [ "yolo" "languages" "kanban" ];
        };
        strict = mage pkgs {
          flavor = "strict";
          noDefaultFeatures = true;
          features = [ "cloud" "china" "intl" "force-sandbox" "languages" "kanban" ];
        };
      });

      devShells = forAllSystems (pkgs: {
        default = import ./shell.nix { inherit pkgs; };
      });
    };
}
