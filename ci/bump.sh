#!/usr/bin/env bash
# Підвищує patch-версію (0.x.Y → 0.x.Y+1) синхронно в tauri.conf.json, Cargo.toml і package.json.
# Використання: ci/bump.sh [нова-версія]
set -euo pipefail
cd "$(dirname "$0")/.."
cur="$(bash ci/version.sh)"
if [ $# -ge 1 ]; then
  new="$1"
else
  IFS=. read -r ma mi pa <<<"$cur"
  new="$ma.$mi.$((pa + 1))"
fi
sed -i -E "0,/\"version\": \"$cur\"/s//\"version\": \"$new\"/" src-tauri/tauri.conf.json package.json
sed -i -E "0,/^version = \"$cur\"/s//version = \"$new\"/" src-tauri/Cargo.toml
echo "$cur → $new"
