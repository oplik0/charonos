{
  description = "Rust OS for the CDC Badge";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # Rust for Android, which Espressif's toolchain lacks.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The C++ that tools/stock-oracle tests against.
    cdc-badge-os = {
      url = "github:krim404/cdc-badge-os/c653674";
      flake = false;
    };
  };

  outputs =
    {
      nixpkgs,
      rust-overlay,
      cdc-badge-os,
      ...
    }:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;
      esp-rust = pkgs.callPackage ./nix/esp-rust.nix { };
      xtensa-gcc = pkgs.callPackage ./nix/xtensa-gcc.nix { };
      android = import ./nix/android.nix { inherit nixpkgs rust-overlay; };
    in
    {
      packages.x86_64-linux = { inherit esp-rust xtensa-gcc; };

      devShells.x86_64-linux.default = pkgs.mkShell {
        packages = [
          esp-rust
          xtensa-gcc
          pkgs.espflash
          pkgs.esptool
        ];
        CDC_BADGE_OS = "${cdc-badge-os}";
        # For the C++ in tools/stock-oracle.
        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.stdenv.cc.cc.lib ];
      };

      devShells.x86_64-linux.android = android;

      devShells.x86_64-linux.app = pkgs.mkShell {
        nativeBuildInputs = [
          pkgs.pkg-config
          pkgs.wrapGAppsHook4
        ];
        packages = [
          esp-rust
          pkgs.nodejs
          pkgs.pnpm
          pkgs.cargo-tauri
          pkgs.glib
          pkgs.gtk3
          pkgs.libsoup_3
          pkgs.webkitgtk_4_1
          pkgs.librsvg
          pkgs.dbus
          pkgs.openssl
        ];
      };
    };
}
