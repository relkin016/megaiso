#!/usr/bin/env bash
# Повний прогін релізу:
#   збірка на ноді (ci/remote_build.sh: SHA-256 архіву та пакетів, копія в ~/Downloads) →
#   MEGA (зберігаємо 2 версії) → site/release.json → коміт (і push, якщо є remote) → повідомлення в Discord.
# Секрети: MEGA_LOGIN / MEGA_PASSWORD (або файл .mega з рядками "mega login: …" / "mega password: …"),
#          DISCORD_WEBHOOK (або з CLAUDE.md).
# Використання: ci/release.sh ["що нового"]
set -euo pipefail
cd "$(dirname "$0")/.."
notes="${1:-}"
PY="${MEGA_PY:-$HOME/.venvs/wallet-mega/bin/python}"
version="$(bash ci/version.sh)"

[ -f release/SHA256SUMS ] && grep -q "IsoForge-$version-" release/SHA256SUMS || ci/remote_build.sh release
mapfile -t files < <(ls release/IsoForge-"$version"-* 2>/dev/null)
[ ${#files[@]} -gt 0 ] || { echo "немає пакетів для $version" >&2; exit 1; }
(cd release && grep "IsoForge-$version-" SHA256SUMS | sha256sum -c --quiet)

if [ -f .mega ]; then
  MEGA_LOGIN="${MEGA_LOGIN:-$(sed -nE 's/^mega login:\s*(\S+).*$/\1/p' .mega | head -1)}"
  MEGA_PASSWORD="${MEGA_PASSWORD:-$(sed -nE 's/^mega password:\s*(\S+).*$/\1/p' .mega | head -1)}"
fi
links_file="release/links-$version.json"
mega_status="не завантажено (немає облікових даних MEGA)"
if [ -n "${MEGA_LOGIN:-}" ] && [ -n "${MEGA_PASSWORD:-}" ] && [ -x "$PY" ]; then
  MEGA_LOGIN="$MEGA_LOGIN" MEGA_PASSWORD="$MEGA_PASSWORD" "$PY" ci/mega_upload.py "${files[@]}" > "$links_file"
  mega_status="ok"
fi

python3 -I ci/update_site.py "$version" "$links_file" "${files[@]}" >/dev/null

git add -A
git commit -q -m "release $version" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>" || true
pushed=0
if git remote get-url origin >/dev/null 2>&1; then
  git push -q origin HEAD && pushed=1 || echo "push не вдався" >&2
fi

webhook="${DISCORD_WEBHOOK:-$(cat CLAUDE.md claude.md 2>/dev/null | grep -oE 'https://discord.com/api/webhooks/[^ ]+' | head -1 || true)}"
notify() {
  echo "💿 **IsoForge $version** зібрано"
  [ -n "$notes" ] && echo "$notes"
  python3 -I - "site/release.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
for f in r["files"]:
    print("• %s — %s (%.1f МБ)" % (f["kind"], f["url"] or "посилання відсутнє", f["size"] / 1048576))
    print("  SHA-256: `%s`" % f["sha256"])
p = r.get("previous")
if p:
    print("Відкат: %s — %s" % (p["version"], ", ".join(x["url"] for x in p.get("files", []) if x.get("url")) or "посилань немає"))
PY
  [ "$mega_status" = "ok" ] || echo "MEGA: $mega_status"
  if [ "$pushed" = 1 ]; then echo "Сайт: оновлено (site/release.json)"; else echo "Сайт: site/release.json оновлено локально (git remote не налаштовано)"; fi
}
notify | DISCORD_WEBHOOK="$webhook" python3 -I ci/discord.py
echo "готово: $version"
