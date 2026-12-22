"""Generate a closed route table from the local release ZIP, never a filesystem root."""
import gzip
import hashlib
import os
from pathlib import Path
import re
from zipfile import ZipFile

out = Path(os.environ["OUT_DIR"])
types = {"html": "text/html; charset=utf-8", "css": "text/css", "js": "text/javascript",
         "wasm": "application/wasm", "ttf": "font/ttf", "otf": "font/otf"}
names = ["app.js", "app.css", "folios.js", "storage.js", "worker.js", "rne.js", "inforno_web.js",
         "inforno_web_bg.wasm", "NotoColorEmoji.ttf", "NotoSansCJKsc-Regular.otf",
         "rne_worker.js", "inforno_rne_web.js", "inforno_rne_web_bg.wasm"]
with ZipFile("../inforno_web/target/inforno-site.zip") as bundle:
    html = bundle.read("index.html")
    prefix = re.search(rb'src="(assets/[a-f0-9]{24}/)app.js"', html)[1].decode()
    paths = [prefix + name for name in names] + ["index.html"]
    if sorted(paths) != sorted(bundle.namelist()):
        raise ValueError("Unexpected release ZIP contents")
    digest = hashlib.sha256()
    rows = []
    for path in paths:
        data = bundle.read(path)
        name = Path(path).name
        if path != "index.html":
            digest.update(name.encode() + b"\0" + hashlib.sha256(data).digest())
        file = name + ".gz"
        (out / file).write_bytes(gzip.compress(data, compresslevel=9, mtime=0))
        mime = types[name.split(".")[-1]]
        rows.append(f'Asset {{ path: "/{path}", mime: "{mime}", size: {len(data)}, '
                    f'gzip: include_bytes!("{file}"), plain: OnceLock::new() }}')
    if prefix != f"assets/{digest.hexdigest()[:24]}/":
        raise ValueError("Release asset digest mismatch")
    (out / "assets.rs").write_text(f"static ASSETS: [Asset; {len(rows)}] = [\n" + ",\n".join(rows) + "\n];\n")
