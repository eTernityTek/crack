# Development shell for mage (a GPUI coding agent).
#   nix-shell            (or `nix develop` via flake.nix)
{ pkgs ? import <nixpkgs> { } }:

let
  # Libraries gpui links against (freetype, libxcb, libxkbcommon) or opens by
  # name at runtime: the Wayland client, fontconfig, and the Vulkan loader
  # (gpui renders with Vulkan on Linux).
  runtimeLibs = with pkgs; [
    freetype
    fontconfig
    libxcb
    libxkbcommon
    wayland
    vulkan-loader
    libx11
    libxcursor
    libxi
    libxrandr
  ];
in
pkgs.mkShell {
  name = "mage";

  packages = with pkgs; [
    # rustup reads rust-toolchain.toml.
    rustup
    pkg-config
    git
    ripgrep
    ffmpeg
    # The kanban: its CSS build and mock servers (Node), and SAML (libxml2, xmlsec1).
    nodejs
    kubernetes-helm
    libxml2
    xmlsec
    libxslt
    libtool
    openssl
    rustPlatform.bindgenHook
    # The Mercurial tools' tests.
    mercurial
    just
  ] ++ runtimeLibs;

  # Libraries opened by name at runtime have to be findable.
  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
}
