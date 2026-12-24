#!/usr/bin/env bash
# Пакує вихідники, передає на сборочну ноду (з перевіркою SHA-256 архіву), збирає там
# і забирає пакети назад з перевіркою SHA-256; копія — у ~/Downloads.
# Використання: ci/remote_build.sh [check|release]
#   LOCAL=1 ci/remote_build.sh …  — зібрати на цій машині (без ноди), з тими ж перевірками SHA-256.
set -euo pipefail
cd "$(dirname "$0")/.."
mode="${1:-release}"
if [ "${LOCAL:-0}" = 1 ]; then
  bash ci/build.sh "$mode"
  [ "$mode" = "check" ] && exit 0
  version="$(bash ci/version.sh)"
  mkdir -p release
  rm -f release/MegaISO-* release/SHA256SUMS
  cp dist-release/* release/
  (cd release && sha256sum -c SHA256SUMS)
  for f in release/MegaISO-"$version"-*; do cp "$f" "$HOME/Downloads/"; done
  (cd "$HOME/Downloads" && grep "MegaISO-$version-" "$OLDPWD/release/SHA256SUMS" | sha256sum -c)
  ls -la release/MegaISO-"$version"-*
  exit 0
fi
HOST="${BUILD_HOST:-relkin@192.168.177.98}"
RDIR="${BUILD_DIR:-ci/megaiso}"
SSH_OPTS=(-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10 -i "$HOME/.ssh/id_rsa")
ssh "${SSH_OPTS[@]}" "$HOST" true || { echo "сборочна нода недоступна — стоп" >&2; exit 2; }

mkdir -p release
tar --exclude=./node_modules --exclude=./dist --exclude=./release --exclude=./src-tauri/target \
    --exclude=./src-tauri/gen --exclude=./.git --exclude=./CLAUDE.md --exclude=./claude.md --exclude=./.mega \
    -czf release/src.tgz .
(cd release && sha256sum src.tgz > src.tgz.sha256)
scp -q "${SSH_OPTS[@]}" release/src.tgz release/src.tgz.sha256 "$HOST:/tmp/"
ssh "${SSH_OPTS[@]}" "$HOST" "set -e; cd /tmp && sha256sum -c --quiet src.tgz.sha256 && echo 'архів: SHA-256 OK' \
  && mkdir -p ~/$RDIR && cd ~/$RDIR && rm -rf src src-tauri/src src-tauri/capabilities ci site \
  && tar -xzf /tmp/src.tgz && bash ci/build.sh $mode"

[ "$mode" = "check" ] && exit 0

version="$(bash ci/version.sh)"
rm -f release/MegaISO-* release/SHA256SUMS
scp -q "${SSH_OPTS[@]}" "$HOST:$RDIR/dist-release/*" release/
(cd release && sha256sum -c SHA256SUMS)
for f in release/MegaISO-"$version"-*; do
  cp "$f" "$HOME/Downloads/"
done
(cd "$HOME/Downloads" && grep "MegaISO-$version-" "$OLDPWD/release/SHA256SUMS" | sha256sum -c)
ls -la release/MegaISO-"$version"-*
