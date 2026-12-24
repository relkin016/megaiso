"""Оновлює site/release.json: версія, дата, файли (розмір, SHA-256, посилання).
Попередній реліз переходить у "previous" — на сайті лишається версія для відкату.
Використання: python3 -I ci/update_site.py <version> <links.json> <файл> [<файл> ...]
"""
import datetime
import hashlib
import json
import os
import sys

out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "site", "release.json")
version, links_path, files = sys.argv[1], sys.argv[2], sys.argv[3:]
links = json.load(open(links_path)) if os.path.exists(links_path) else {}


def sha256(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for c in iter(lambda: f.read(1 << 20), b""):
            h.update(c)
    return h.hexdigest()


def kind(name):
    if name.endswith(".AppImage"):
        return "AppImage x64 (будь-який Linux)"
    if name.endswith("-arm64.deb"):
        return "Debian / Ubuntu / Raspberry Pi OS ARM64 (.deb)"
    if name.endswith(".deb"):
        return "Debian / Ubuntu / Mint x64 (.deb)"
    if name.endswith("-aarch64.rpm"):
        return "Fedora / openSUSE ARM64 (.rpm)"
    if name.endswith(".rpm"):
        return "Fedora / openSUSE x64 (.rpm)"
    if name.endswith("-windows-arm64.zip"):
        return "Windows 11 ARM64 (portable, zip)"
    if name.endswith(".zip"):
        return "Windows 10/11 x64 (portable, zip)"
    return name


try:
    old = json.load(open(out))
except (OSError, ValueError):
    old = {}
prev = old.pop("previous", None)
rel = {
    "version": version,
    "date": datetime.date.today().isoformat(),
    "files": [
        {
            "name": os.path.basename(f),
            "kind": kind(os.path.basename(f)),
            "size": os.path.getsize(f),
            "sha256": sha256(f),
            "url": links.get(os.path.basename(f), ""),
        }
        for f in files
    ],
}
# Повторний запуск для тієї ж версії не повинен витіснити справжню попередню.
if old.get("version") and old["version"] != version:
    prev = old
if prev:
    rel["previous"] = prev
with open(out, "w") as fh:
    json.dump(rel, fh, ensure_ascii=False, indent=2)
    fh.write("\n")
print(json.dumps(rel, ensure_ascii=False, indent=2))
