# Builds the phone app. The SDK is complete, because Gradle cannot add missing
# parts to the read-only store.
{ nixpkgs, rust-overlay }:
let
  pkgs = import nixpkgs {
    system = "x86_64-linux";
    overlays = [ rust-overlay.overlays.default ];
    config = {
      allowUnfree = true;
      android_sdk.accept_license = true;
    };
  };
  buildTools = "36.0.0";
  ndk = "28.2.13676358";
  sdk =
    (pkgs.androidenv.composeAndroidPackages {
      buildToolsVersions = [ buildTools ];
      # 37 for the app, 36 for Tauri, 34 for the Bluetooth plugin.
      platformVersions = [
        "37.0"
        "36"
        "34"
      ];
      includeNDK = true;
      ndkVersions = [ ndk ];
      includeEmulator = false;
      includeSources = false;
      includeSystemImages = false;
    }).androidsdk;
  home = "${sdk}/libexec/android-sdk";
in
pkgs.mkShell {
  packages = [
    (pkgs.rust-bin.stable.latest.default.override {
      targets = [
        "aarch64-linux-android"
        "x86_64-linux-android"
      ];
    })
    pkgs.nodejs
    pkgs.pnpm
    pkgs.jdk21_headless
  ];
  ANDROID_HOME = home;
  # GitHub's runners set the old name too, and Gradle refuses two answers.
  ANDROID_SDK_ROOT = home;
  NDK_HOME = "${home}/ndk/${ndk}";
  JAVA_HOME = pkgs.jdk21_headless.home;
  # The Tauri command from npm links to it.
  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.xz ];
  # For signing.
  BUILD_TOOLS = "${home}/build-tools/${buildTools}";
}
