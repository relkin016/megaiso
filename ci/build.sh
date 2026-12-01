#!/usr/bin/env bash
# Виконується НА сборочній ноді в ~/ci/isoforge.
# Режими: check — cargo fmt/clippy/test + tsc;  release — повна збірка пакетів (deb, AppImage, rpm).
set -euo pipefail
cd "$(dirname "$0")/.."
mode="${1:-release}"
export PATH="$HOME/tools/node22/bin:$HOME/.cargo/bin:$PATH"
export CARGO_BUILD_JOBS=16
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
cp "$b"/deb/*.deb "dist-release/IsoForge-$version-amd64.deb"
cp "$b"/appimage/*.AppImage "dist-release/IsoForge-$version-x86_64.AppImage" 2>/dev/null || echo "AppImage не зібрано"
cp "$b"/rpm/*.rpm "dist-release/IsoForge-$version-x86_64.rpm" 2>/dev/null || echo "RPM не зібрано"
(cd dist-release && sha256sum IsoForge-* > SHA256SUMS && cat SHA256SUMS)
