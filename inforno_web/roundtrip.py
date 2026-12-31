"""Invoked by inforno_core/tests/web_roundtrip.rs with temporary desktop files."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sqlite3
import sys
from threading import Thread

from playwright.sync_api import sync_playwright
from browser_test import launch

original, output = map(Path, sys.argv[1:])
errors = []


def old_format(path):
    """All that Inforno needs to see that a Folio is in the format of version 2."""
    with sqlite3.connect(path) as db:
        db.execute("CREATE TABLE schema_version (id INTEGER PRIMARY KEY, name TEXT, version INTEGER)")
        db.execute("INSERT INTO schema_version VALUES (0, 'inforno_main_db', 2)")
    db.close()
    return path.read_bytes()


def ready(page, state="saved"):
    page.wait_for_selector(f'#status[data-state="{state}"]', timeout=15000)
    page.wait_for_timeout(300)


def open_page(context, url):
    page = context.new_page()
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    page.goto(url)
    ready(page)
    return page


def download(page, path, expected):
    with page.expect_download(timeout=5000) as transfer:
        page.click("#download")
    transfer.value.save_as(path)
    with sqlite3.connect(path) as db:
        assert db.execute("SELECT content FROM rno_msg WHERE role='cell'").fetchall() == [(expected,)]


def edit(page, text):
    # Fixed desktop viewport. The first cell's Edit control is drawn on canvas.
    page.mouse.click(942, 168)
    page.wait_for_timeout(350)
    page.keyboard.press("Control+a")
    page.keyboard.type(text, delay=30)
    page.wait_for_timeout(150)
    page.keyboard.press("Control+s")
    page.wait_for_timeout(900)


def run(browser, url):
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
    page = open_page(context, url)
    page.set_input_files("#file", original)
    page.wait_for_selector("#current:text-is('Notebook')")  # the CSP forbids eval
    ready(page)
    other = open_page(context, url)
    page.bring_to_front()
    edit(page, "Revised")
    ready(page)
    page.reload()
    ready(page)
    download(page, output, "Revised")
    other.bring_to_front()
    edit(other, "My copy")
    ready(other, "conflict")
    other.click("#copy")
    ready(other)
    download(other, output.with_name("copy.rno"), "My copy")
    other.click("#foliosTab")
    other.locator(".entry").get_by_text("Notebook", exact=True).first.click(timeout=4000)
    ready(other)
    download(other, output.with_name("unchanged.rno"), "Revised")
    page.bring_to_front()
    page.set_input_files("#file", output)
    page.wait_for_selector("#current:text-is('Downloaded')")  # the CSP forbids eval
    ready(page)
    download(page, output.with_name("again.rno"), "Revised")
    for data, reason in [(b"not sqlite", "not an Inforno Folio"),
                         (output.read_bytes()[:-1], "damaged"),
                         (old_format(output.with_name("old.rno")), "Convert it with the desktop app")]:
        page.set_input_files("#file", {"name": "bad.rno", "mimeType": "application/octet-stream", "buffer": data})
        page.wait_for_selector("#error")
        assert reason in page.inner_text("#reason")
        page.click("#dismiss")
    assert page.inner_text("#current") == "Downloaded"
    download(page, output.with_name("kept.rno"), "Revised")
    assert not errors, errors


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = launch(pw)
        run(browser, f"http://127.0.0.1:{server.server_port}/inforno/")
        browser.close()
        server.shutdown()
