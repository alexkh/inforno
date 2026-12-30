"""Drive a test-only module worker with a disposable desktop fixture."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import copyfile
import sys
from tempfile import TemporaryDirectory
from threading import Thread

from playwright.sync_api import sync_playwright
from browser_test import launch


def run(folder, port, cell):
    with sync_playwright() as pw:
        browser = launch(pw)
        page = browser.new_page()
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.on("console", lambda msg: errors.append(msg.text) if msg.type == "error" else None)
        page.goto(f"http://127.0.0.1:{port}/")
        result = page.evaluate("""cell => new Promise((resolve, reject) => {
            const w = new Worker('./worker.js', {type: 'module'});
            const timeout = setTimeout(() => reject(Error('RNI worker timeout')), 60000);
            w.onerror = e => reject(Error(e.message));
            w.onmessage = e => {
                clearTimeout(timeout);
                w.terminate();
                if (e.data.error) reject(Error(e.data.error));
                else resolve(e.data);
            };
            w.postMessage(cell);
        })""", cell)
        assert not errors, errors
        for name in ("edited", "created"):
            (folder / (name + ".rni")).write_bytes(bytes(result[name]))
        print("RNI worker elapsed (ms)", result["ms"])
        browser.close()


if __name__ == "__main__":
    folder = Path(sys.argv[1])
    assets = Path(__file__).resolve().parent / "target/rni"
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name in ("rni_interop.js", "rni_interop_bg.wasm"):
            copyfile(assets / name, root / name)
        # Only this synthetic test Folio and its disposable credentials.
        for name in ("original.rno", "native.rni", "recovery"):
            copyfile(folder / name, root / name)
        (root / "index.html").write_text('<link rel="icon" href="data:,">')
        (root / "worker.js").write_text("""
            import init, { edit, create } from './rni_interop.js';
            const read = async name => new Uint8Array(await (await fetch(name)).arrayBuffer());
            self.onmessage = async ({ data }) => {
                try {
                    await init();
                    const original = await read('original.rno');
                    const file = await read('native.rni');
                    const key = await read('recovery');
                    const start = performance.now();
                    const edited = edit(file, 'DESKTQPTEST123', key, BigInt(data));
                    const created = create(original, 'BRQWSERTEST123');
                    const damaged = file.slice();
                    damaged[damaged.length - 1] ^= 1;
                    let refused = false;
                    try { edit(damaged, 'DESKTQPTEST123', key, BigInt(data)); }
                    catch (e) { refused = String(e).includes('damaged or forged'); }
                    if (!refused) throw new Error("Corruption went undetected");
                    postMessage({edited: [...edited], created: [...created],
                                 ms: Math.round(performance.now() - start)});
                } catch (e) { postMessage({error: String(e)}); }
            };
        """, encoding="utf-8")
        handler = partial(SimpleHTTPRequestHandler, directory=tmp)
        with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            Thread(target=server.serve_forever, daemon=True).start()
            try:
                run(folder, server.server_port, sys.argv[2])
            finally:
                server.shutdown()
