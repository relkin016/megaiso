#!/usr/bin/env bash
# Друкує версію застосунку з src-tauri/tauri.conf.json.
sed -nE 's/^  "version": "([0-9]+\.[0-9]+\.[0-9]+)".*/\1/p' "$(dirname "$0")/../src-tauri/tauri.conf.json" | head -1
