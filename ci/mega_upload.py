"""Завантажує файли релізу на MEGA, перевіряє SHA-256 скачаної назад копії та друкує JSON {ім'я: посилання}.

MEGA відповідає на логін HTTP 402 з викликом X-Hashcash, який mega.py 1.0.8 не вміє розв'язувати,
тому requests.post у модулі mega підмінено обгорткою, що розв'язує виклик і повторює запит.

Після завантаження на MEGA лишаються лише KEEP (типово 2) останніх версій кожного типу пакета
(MegaISO-X.Y.Z-amd64.deb, -x86_64.AppImage, -x86_64.rpm, -arm64.deb, -windows-x64.zip…) — поточна і попередня
для відкату. Старі пакети під назвою IsoForge (до перейменування) рахуються як ті самі типи.

Залежності: pip install mega.py==1.0.8 && pip install -U "tenacity>=8".
Облікові дані — змінні MEGA_LOGIN / MEGA_PASSWORD.
Використання: python3 ci/mega_upload.py release/MegaISO-0.1.0-x86_64.AppImage [...]
"""
import base64
import hashlib
import json
import os
import re
import struct
import sys
import tempfile

import mega.mega as mega_mod
import requests
from mega import Mega


def solve_hashcash(challenge):
    _, easiness, _, token = challenge.split(":")
    easiness = int(easiness)
    threshold = (((easiness & 63) << 1) + 1) << ((easiness >> 6) * 7 + 3)
    body = base64.urlsafe_b64decode(token + "=" * (-len(token) % 4)) * 262144
    n = 0
    while True:
        prefix = struct.pack(">I", n)
        if struct.unpack(">I", hashlib.sha256(prefix + body).digest()[:4])[0] <= threshold:
            return "1:%s:%s" % (token, base64.urlsafe_b64encode(prefix).decode().rstrip("="))
        n += 1


_post = requests.post


def post_with_hashcash(url, **kwargs):
    for _ in range(3):
        response = _post(url, **kwargs)
        challenge = response.headers.get("X-Hashcash")
        if response.status_code != 402 or not challenge:
            return response
        kwargs["headers"] = {**(kwargs.get("headers") or {}), "X-Hashcash": solve_hashcash(challenge)}
    return response


class _Requests:
    post = staticmethod(post_with_hashcash)

    def __getattr__(self, name):
        return getattr(requests, name)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


PATTERN = re.compile(
    r"(?:MegaISO|IsoForge)-(\d+\.\d+\.\d+)-"
    r"(amd64\.deb|x86_64\.AppImage|x86_64\.rpm|arm64\.deb|aarch64\.rpm|windows-x64\.zip|windows-arm64\.zip)"
)


def version_key(v):
    return tuple(int(x) for x in v.split("."))


def prune(m, keep):
    groups = {}
    for file_id, f in m.get_files().items():
        name = (f.get("a") or {}).get("n", "") if isinstance(f.get("a"), dict) else ""
        match = PATTERN.fullmatch(name)
        if f.get("t") == 0 and match:
            groups.setdefault(match.group(2), {}).setdefault(match.group(1), []).append(file_id)
    for versions in groups.values():
        for v in sorted(versions, key=version_key, reverse=True)[keep:]:
            for file_id in versions[v]:
                m.destroy(file_id)
            print("MEGA: видалено стару версію %s" % v, file=sys.stderr)


def main():
    mega_mod.requests = _Requests()
    m = Mega().login(os.environ["MEGA_LOGIN"], os.environ["MEGA_PASSWORD"])
    links = {}
    for path in sys.argv[1:]:
        link = m.get_upload_link(m.upload(path))
        if "#!" in link:
            file_id, key = link.split("#!", 1)[1].split("!", 1)
            link = "https://mega.nz/file/%s#%s" % (file_id, key)
        with tempfile.TemporaryDirectory() as tmp:
            got = sha256(str(m.download_url(link, dest_path=tmp)))
        if got != sha256(path):
            sys.exit("SHA-256 копії з MEGA не збігається для %s" % path)
        print("MEGA: %s — SHA-256 перевірено" % os.path.basename(path), file=sys.stderr)
        links[os.path.basename(path)] = link
    prune(m, int(os.environ.get("KEEP", "2")))
    print(json.dumps(links))


if __name__ == "__main__":
    main()
