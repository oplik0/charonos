# Espressif's Rust fork with the Xtensa backend. rust-src shares the sysroot
# because -Zbuild-std looks for it next to rustc.
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  zlib,
}:
let
  version = "1.100.0.0";
  release = "https://github.com/esp-rs/rust-build/releases/download/v${version}";
  rustSrc = fetchurl {
    url = "${release}/rust-src-${version}.tar.xz";
    sha256 = "bec4a2e7d914c237391f9dda1f530975d92fda6fb15b3c7ccc3053cb116f9d4e";
  };
in
stdenv.mkDerivation {
  pname = "esp-rust";
  inherit version;

  src = fetchurl {
    url = "${release}/rust-${version}-x86_64-unknown-linux-gnu.tar.xz";
    sha256 = "5a9fad3e2f842dd72719e47e38d58d76dfb8e26074c641083e02d7f66a340a0c";
  };

  nativeBuildInputs = [ autoPatchelfHook ];
  buildInputs = [
    stdenv.cc.cc.lib
    zlib
  ];

  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;

  installPhase = ''
    runHook preInstall
    mkdir rust-src
    tar xf ${rustSrc} -C rust-src --strip-components=1
    patchShebangs install.sh rust-src/install.sh
    ./install.sh --prefix=$out --disable-ldconfig --without=rust-docs-json-preview,rust-docs
    ./rust-src/install.sh --prefix=$out --disable-ldconfig
    runHook postInstall
  '';

  meta = {
    description = "Rust toolchain with Xtensa support";
    homepage = "https://github.com/esp-rs/rust-build";
    license = with lib.licenses; [
      mit
      asl20
    ];
    platforms = [ "x86_64-linux" ];
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
}
