"""Run against the local release build. Requires Playwright for Python."""
import os
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.sync_api import sync_playwright


def check(browser, url):
    page = browser.new_page(viewport={"width": 1320, "height": 900}, locale="en")
    requests, errors = [], []
    page.on("request", lambda r: requests.append(r.url))
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    # Observe messages on real workers without exposing a test API in the app.
    page.add_init_script("""
        window.replies = [];
        window.workers = [];
        window.Worker = class extends Worker {
            constructor(...args) {
                super(...args);
                workers.push(this);
                this.addEventListener("message", ({data}) => {
                    if (!data?.length) return;
                    const n = data.indexOf(10);
                    const meta = JSON.parse(new TextDecoder().decode(data.slice(0, n)));
                    const body = data.slice(n + 1);
                    if (meta.size && meta.hits.length && body.some(x => x > 0))
                        replies.push("score");
                    if (Array.isArray(meta) && new TextDecoder().decode(body).includes("<svg"))
                        replies.push("math");
                });
            }
        };
    """)
    ready = "() => !document.querySelector('#loading') && replies.includes('math') && replies.includes('score')"
    page.goto(url)
    page.wait_for_function(ready)
    asian = url + "NotoSansCJKsc-Regular.otf"
    emoji = url + "NotoColorEmoji.ttf"
    assert asian not in requests and emoji not in requests
    assert requests.count(url + "inforno_web_bg.wasm") == 1
    page.click("#ru")
    page.wait_for_selector("html[lang=ru]")
    page.click("#en")

    # Simulate the failure reply used after a wasm trap. The next queued
    # formula must succeed in a new instance without reloading the page.
    page.evaluate("""async () => {
        workers[0].postMessage = () => workers[0].dispatchEvent(
            new MessageEvent("message", {data: null}));
        const request = JSON.stringify({Math: ["x+1", true]});
        const [bad, good] = await Promise.all([drawRequest(request), drawRequest(request)]);
        if (bad.length || !good.length || workers.length !== 2)
            throw new Error("worker recovery failed");
    }""")
    page.click("details:first-of-type summary")
    page.check("#asian")
    page.wait_for_function("() => !document.querySelector('#notice').textContent")
    assert asian in requests and emoji not in requests
    page.check("#emoji")
    page.wait_for_function("() => !document.querySelector('#notice').textContent")
    assert emoji in requests
    requests.clear()
    page.reload()
    page.wait_for_function(ready)
    assert asian in requests and emoji in requests
    page.click("details:first-of-type summary")
    page.uncheck("#asian")
    page.uncheck("#emoji")
    requests.clear()
    page.reload()
    page.wait_for_function(ready)
    assert asian not in requests and emoji not in requests
    assert not errors, errors


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM"),
                                     args=["--enable-unsafe-swiftshader"])
        check(browser, f"http://127.0.0.1:{server.server_port}/inforno/")
        browser.close()
        server.shutdown()
    print("Tour, worker recovery and font settings passed.")
