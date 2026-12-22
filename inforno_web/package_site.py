"""Package the release build for a static server. No upload or credentials."""
from hashlib import sha256
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile
import gzip

target = Path(__file__).resolve().parent / "target"
site = target / "site/inforno"
# An explicit inventory prevents stale builds, hidden files and local notes
# from ending up in the server archive.
optional = ["NotoColorEmoji.ttf", "NotoSansCJKsc-Regular.otf"]
required = ["app.js", "app.css", "folios.js", "storage.js", "worker.js", "rne.js",
            "inforno_web.js", "inforno_web_bg.wasm"]
# Downloaded only when an encrypted Folio is created, opened or unlocked.
lazy = ["rne_worker.js", "inforno_rne_web.js", "inforno_rne_web_bg.wasm"]
assets = {name: (site / name).read_bytes() for name in required + optional + lazy}
html = (site / "index.html").read_text(encoding="utf-8")
digest = sha256()
for name, data in assets.items():
    digest.update(name.encode() + b"\0" + sha256(data).digest())
version = "assets/" + digest.hexdigest()[:24]
for entry in ["app.js", "app.css"]:
    if html.count(f'"{entry}"') != 1:
        raise ValueError(f"Unexpected reference to {entry}")
    html = html.replace(f'"{entry}"', f'"{version}/{entry}"')

size = sum(len(gzip.compress(data, compresslevel=6, mtime=0))
           for data in [html.encode()] + [assets[name] for name in required])
print(f"{version} · initial gzip estimate {size / 1_000_000:.2f} MB")
extra = sum(len(gzip.compress(assets[name], compresslevel=6, mtime=0)) for name in lazy)
print(f"encryption module on demand · gzip estimate {extra / 1_000_000:.2f} MB")
archive = target / "inforno-site.zip"
with ZipFile(archive.with_suffix(".tmp"), "w", ZIP_DEFLATED) as out:
    for name, data in assets.items():
        out.writestr(f"{version}/{name}", data)
    out.writestr("index.html", html.encode())
archive.with_suffix(".tmp").replace(archive)
print(archive)
