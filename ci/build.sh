#!/usr/bin/env bash
# Виконується на сборочній ноді (~/ci/megaiso) або локально (LOCAL=1 ci/remote_build.sh).
# Режими: check — cargo fmt/clippy/test + tsc;  release — повна збірка пакетів (deb, AppImage, rpm).
set -euo pipefail
cd "$(dirname "$0")/.."
mode="${1:-release}"
export PATH="$HOME/tools/node22/bin:$HOME/.cargo/bin:$HOME/tools/llvm-mingw/bin:$PATH"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$(nproc)}"
export CARGO_TERM_COLOR=never
version="$(bash ci/version.sh)"

if [ ! -d node_modules ] || [ package.json -nt node_modules/.installed ]; then
  npm install --no-audit --no-fund --loglevel=error
  touch node_modules/.installed
fi
if [ ! -f src-tauri/icons/icon.png ] || [ public/app-icon.svg -nt src-tauri/icons/icon.png ]; then
  npx tauri icon public/app-icon.svg >/dev/null
fi

echo "== tsc / vite"
npm run build --silent
echo "== cargo test"
(cd src-tauri && cargo test --release --quiet 2>&1 | tail -n 40)
(cd src-tauri && cargo clippy --release --quiet -- -D warnings 2>&1 | tail -n 60)

if [ "$mode" = "check" ]; then
  echo "check OK ($version)"
  exit 0
fi

echo "== tauri build $version"
# AppImage-бандлер тягне linuxdeploy; NO_STRIP потрібен для сучасних бібліотек з .relr.dyn.
export NO_STRIP=true
npx tauri build 2>&1 | grep -vE '^\s+(Compiling|Downloading|Downloaded)' | tail -n 40

mkdir -p dist-release
rm -f dist-release/*
b=src-tauri/target/release/bundle
cp "$b"/deb/*.deb "dist-release/MegaISO-$version-amd64.deb"
cp "$b"/appimage/*.AppImage "dist-release/MegaISO-$version-x86_64.AppImage" 2>/dev/null || echo "AppImage не зібрано"
cp "$b"/rpm/*.rpm "dist-release/MegaISO-$version-x86_64.rpm" 2>/dev/null || echo "RPM не зібрано"
zip_win() { # <каталог release> <zip>
  python3 -I - "$1" "$2" <<'PY'
import os, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.write(os.path.join(src, "megaiso.exe"), "MegaISO/MegaISO.exe")
    dll = os.path.join(src, "WebView2Loader.dll")
    if os.path.exists(dll):
        z.write(dll, "MegaISO/WebView2Loader.dll")
PY
}
W="${WIN_TARGET_DIR:-$HOME/ci/megaiso-win-target}"
installed="$(rustup target list --installed)"

echo "== Windows x64 (x86_64-pc-windows-gnu, крос-збірка)"
if grep -q x86_64-pc-windows-gnu <<<"$installed" && command -v x86_64-w64-mingw32-gcc >/dev/null; then
  (cd src-tauri && CARGO_TARGET_DIR="$W" cargo build --release --quiet --target x86_64-pc-windows-gnu --features tauri/custom-protocol)
  zip_win "$W/x86_64-pc-windows-gnu/release" "dist-release/MegaISO-$version-windows-x64.zip"
else
  echo "Windows-таргет або mingw-w64 не встановлено — zip для Windows x64 пропущено"
fi

echo "== Windows ARM64 (aarch64-pc-windows-gnullvm, llvm-mingw)"
if grep -q aarch64-pc-windows-gnullvm <<<"$installed" && command -v aarch64-w64-mingw32-clang >/dev/null; then
  (cd src-tauri && CARGO_TARGET_DIR="$W" \
    CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_LINKER=aarch64-w64-mingw32-clang \
    CC_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-clang AR_aarch64_pc_windows_gnullvm=llvm-ar \
    cargo build --release --quiet --target aarch64-pc-windows-gnullvm --features tauri/custom-protocol)
  zip_win "$W/aarch64-pc-windows-gnullvm/release" "dist-release/MegaISO-$version-windows-arm64.zip"
else
  echo "aarch64-pc-windows-gnullvm або llvm-mingw (~/tools/llvm-mingw) не встановлено — zip для Windows ARM64 пропущено"
fi

echo "== Linux ARM64 (aarch64-unknown-linux-gnu, multiarch)"
if grep -q aarch64-unknown-linux-gnu <<<"$installed" && command -v aarch64-linux-gnu-gcc >/dev/null \
   && dpkg --print-foreign-architectures 2>/dev/null | grep -qx arm64 && [ -d /usr/lib/aarch64-linux-gnu/pkgconfig ]; then
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
  export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
  export PKG_CONFIG_SYSROOT_DIR=/ PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig PKG_CONFIG_ALLOW_CROSS=1
  npx tauri build --target aarch64-unknown-linux-gnu --bundles deb,rpm 2>&1 | grep -vE '^\s+(Compiling|Downloading|Downloaded)' | tail -n 20
  a=src-tauri/target/aarch64-unknown-linux-gnu/release/bundle
  cp "$a"/deb/*.deb "dist-release/MegaISO-$version-arm64.deb" 2>/dev/null || echo "deb arm64 не зібрано"
  cp "$a"/rpm/*.rpm "dist-release/MegaISO-$version-aarch64.rpm" 2>/dev/null || echo "rpm aarch64 не зібрано"
  unset PKG_CONFIG_SYSROOT_DIR PKG_CONFIG_PATH PKG_CONFIG_ALLOW_CROSS
else
  echo "Немає arm64 multiarch (dpkg --add-architecture arm64 + libwebkit2gtk-4.1-dev:arm64) або aarch64-linux-gnu-gcc — пакети Linux ARM64 пропущено"
fi
(cd dist-release && sha256sum MegaISO-* > SHA256SUMS && cat SHA256SUMS)
