"""Run against the local release build. Requires Playwright for Python."""
from functools import partial
import os
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from playwright.sync_api import sync_playwright
from browser_test import launch


def compact(browser, url, name):
    """A plain visit on a phone. One menu button, a scrollable list, no
    sideways scrolling and no encryption module."""
    page = browser.new_page(viewport={"width": 360, "height": 740}, locale="ru",
                            accept_downloads=True)
    encryption, errors = [], []
    page.on("request", lambda r: encryption.append(r.url) if "inforno_rne_web" in r.url or "rne_worker.js" in r.url else None)
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    page.goto(url)
    page.wait_for_selector("#loading", state="detached")
    page.wait_for_selector('#status[data-state="saved"]', timeout=30000)
    assert page.evaluate("() => document.documentElement.scrollWidth <= innerWidth")
    assert page.is_visible("#menu") and page.get_attribute("#menu", "aria-label") == "Меню"
    assert page.is_hidden("#download") and page.is_hidden("#menuPanel")
    page.click("#menu")
    for item in ["library", "download", "protect", "langs", "fonts", "privacy", "desktop"]:
        assert page.is_visible(f"#menuPanel > #{item}"), item
    assert page.is_hidden("#menuPanel > #lock")
    page.click("#privacy summary")
    page.click("#library summary")
    assert page.evaluate("""() => {
        const list = document.getElementById("menuPanel");
        const box = list.getBoundingClientRect();
        return getComputedStyle(list).overflowY === "auto" && box.bottom <= innerHeight;
    }""")
    if os.getenv("SCREENSHOTS"):
        page.screenshot(path=os.path.join(os.environ["SCREENSHOTS"], f"compact-plain-{name}.png"))
    with page.expect_download(timeout=20000) as transfer:
        page.click("#download")
    tour = page.inner_text("#current")
    assert transfer.value.suggested_filename == "_".join(tour.split()) + ".rno", transfer.value.suggested_filename
    page.wait_for_selector("#menuPanel", state="hidden")
    page.click("#menu")
    page.mouse.click(30, 710)
    page.wait_for_selector("#menuPanel", state="hidden")
    page.set_viewport_size({"width": 1320, "height": 900})
    page.wait_for_selector("html:not(.compact)", state="attached")
    assert page.is_hidden("#menu") and page.is_visible("#download")
    assert page.evaluate("() => document.getElementById('fonts').parentElement.tagName") == "HEADER"
    assert not encryption, encryption
    assert not errors, errors
    page.close()


def check(browser, url):
    page = browser.new_page(viewport={"width": 1320, "height": 900}, locale="en")
    requests, errors = [], []
    encryption = []
    page.on("request", lambda r: encryption.append(r.url) if "inforno_rne_web" in r.url or "rne_worker.js" in r.url else None)
    page.on("request", lambda r: requests.append(r.url))
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    # Observe messages on real workers without exposing a test API in the app.
    page.add_init_script("""
        const received = kind => { document.documentElement.dataset[kind] = "ready"; };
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
                        received("score");
                    if (Array.isArray(meta) && new TextDecoder().decode(body).includes("<svg"))
                        received("math");
                });
            }
        };
    """)

    def ready():
        page.wait_for_selector("#loading", state="detached")
        page.wait_for_selector("html[data-math=ready][data-score=ready]")

    def fonts_ready():
        page.wait_for_selector("#notice:empty", state="attached")

    page.goto(url)
    ready()
    assets = page.locator('script[type="module"]').evaluate("s => new URL('.', s.src).href")
    assert assets.startswith(url + "assets/")
    asian = assets + "NotoSansCJKsc-Regular.otf"
    emoji = assets + "NotoColorEmoji.ttf"
    assert asian not in requests and emoji not in requests
    assert requests.count(assets + "inforno_web_bg.wasm") == 1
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
    with page.expect_event("requestfinished", predicate=lambda r: r.url == asian):
        page.check("#asian")
    fonts_ready()
    assert asian in requests and emoji not in requests
    with page.expect_event("requestfinished", predicate=lambda r: r.url == emoji):
        page.check("#emoji")
    fonts_ready()
    assert emoji in requests
    requests.clear()
    with page.expect_response(asian), page.expect_response(emoji):
        page.reload()
    ready()
    assert asian in requests and emoji in requests
    page.click("details:first-of-type summary")
    page.uncheck("#asian")
    page.uncheck("#emoji")
    requests.clear()
    page.reload()
    ready()
    assert asian not in requests and emoji not in requests
    assert not encryption, encryption
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    archive = Path(__file__).resolve().parent / "target/inforno-site.zip"
    with TemporaryDirectory() as folder, ZipFile(archive) as package, sync_playwright() as pw:
        package.extractall(folder)
        package.extractall(Path(folder) / "demo/inforno")
        handler = partial(SimpleHTTPRequestHandler, directory=folder)
        with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            Thread(target=server.serve_forever, daemon=True).start()
            try:
                browser = launch(pw)
                if os.getenv("SCREENSHOTS"):
                    os.makedirs(os.environ["SCREENSHOTS"], exist_ok=True)
                for prefix, name in [("/", "root"), ("/demo/inforno/", "subdirectory")]:
                    check(browser, f"http://127.0.0.1:{server.server_port}{prefix}")
                    compact(browser, f"http://127.0.0.1:{server.server_port}{prefix}", name)
                browser.close()
            finally:
                server.shutdown()
    print("Packaged tour, worker recovery, font settings and the small-screen menu passed at both paths.")
