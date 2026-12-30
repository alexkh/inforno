"""Search in the real web interface. Invoked by inforno_core/tests/web_roundtrip.rs
with a temporary folder holding Search.rno, the same chats in Secret.rni and that
file's disposable access code. The app draws on a canvas, so the marked words are
counted by their colour. Set SCREENSHOTS to a folder to keep screenshots, and look
at them: a count can't tell whether the right word is marked."""
import base64
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import sys
from threading import Thread

from playwright.sync_api import sync_playwright
from browser_test import ENCRYPTION, launch

folder = Path(sys.argv[1])
shots = Path(os.environ["SCREENSHOTS"]) if os.getenv("SCREENSHOTS") else None
code = (folder / "code.txt").read_text()
errors, encryption = [], []
# Fixed places on the canvas. FIRST is the first result on a wide screen. On a
# phone, the tab "Chats" opens the list with the search field.
FIELD, BUTTON, FIRST = (85, 131), (156, 131), (255, 194)
PHONE_FIELD, PHONE_BUTTON = (85, 167), (251, 167)

PIXELS = """async png => {
    const bytes = Uint8Array.from(atob(png), c => c.charCodeAt(0));
    const image = await createImageBitmap(new Blob([bytes]));
    const context = new OffscreenCanvas(image.width, image.height).getContext("2d");
    context.drawImage(image, 0, 0);
    return context.getImageData(0, 0, image.width, image.height);
}"""
# Marks in a picture: areas filled with the highlight's colour, light or dark.
MARKS = """async png => {
    const { data: d, width, height } = await (""" + PIXELS + """)(png);
    const near = (i, rgb) => rgb.every((c, k) => Math.abs(d[i * 4 + k] - c) < 3);
    const left = new Set();
    for (let i = 0; i < width * height; i++)
        if (near(i, [255, 225, 120]) || near(i, [110, 85, 0])) left.add(i);
    let marks = 0;
    for (const start of left) {
        const stack = [start];
        let size = 0;
        left.delete(start);
        while (stack.length) {
            const i = stack.pop();
            size++;
            for (const next of [i - 1, i + 1, i - width, i + width])
                if (left.delete(next)) stack.push(next);
        }
        if (size > 25) marks++;
    }
    return marks;
}"""
# Pixels that differ clearly. The smoothing of a letter may, a word may not.
DIFFERENT = """async pngs => {
    const [a, b] = await Promise.all(pngs.map(""" + PIXELS + """));
    if (a.width !== b.width || a.height !== b.height) return Infinity;
    let count = 0;
    for (let i = 0; i < a.data.length; i += 4)
        if ([0, 1, 2].some(k => Math.abs(a.data[i + k] - b.data[i + k]) > 24)) count++;
    return count;
}"""


def ready(page, state="saved"):
    page.wait_for_selector(f'#status[data-state="{state}"]', timeout=30000)
    page.wait_for_timeout(300)


def open_page(context, url):
    page = context.new_page()
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    page.on("request", lambda r: encryption.append(r.url) if ENCRYPTION.search(r.url) else None)
    page.goto(url)
    ready(page)
    return page


def picture(page, name=None):
    data = page.locator("#app").screenshot()
    if shots and name:
        shots.mkdir(parents=True, exist_ok=True)
        page.screenshot(path=shots / f"search-{name}.png")
    return data


def same(one, other):
    return counter.evaluate(DIFFERENT, [base64.b64encode(p).decode() for p in (one, other)]) < 30


def marks(page, name=None):
    return counter.evaluate(MARKS, base64.b64encode(picture(page, name)).decode())


def fill(page, text):
    page.mouse.click(*FIELD)
    page.wait_for_timeout(150)
    page.keyboard.press("Control+a")
    page.keyboard.press("Backspace")
    # Whole words: letters without key presses, as Playwright types Cyrillic,
    # don't move the cursor of eframe's hidden input and arrive reversed.
    page.keyboard.insert_text(text)
    page.wait_for_timeout(200)


def search(page, text, name=None, button=False):
    """Marked words in the results. Every search opens a tab of its own."""
    fill(page, text)
    page.mouse.click(*BUTTON) if button else page.keyboard.press("Enter")
    page.wait_for_timeout(500)
    return marks(page, name)


def revisions(page):
    return page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        try { return (await s.list(db)).map(r => [r.name, r.revision]); } finally { db.close(); }
    }""")


def wide(context, url):
    page = open_page(context, url)
    page.set_input_files("#file", folder / "Search.rno")
    page.wait_for_selector("#current:text-is('Search')")  # the CSP forbids eval
    ready(page)
    before, start = revisions(page), picture(page)
    assert marks(page, "01-field") == 0

    # Every spelling, wildcard and scope is in inforno_folio's own tests. These
    # go through the browser's keyboard and the module built for the web.
    for number, (text, expected) in enumerate([
        ("привет", 3), ("HELLO wORLD", 1), ("еще", 1), ("ЕЛОЧНЫЙ", 0), ("%", 1), ("0_", 0), ("_", 1),
        ("\\", 1), ("istanbul", 0), ("NEEDLE", 1), ("treasure ", 1), ("nowhere", 0),
    ], 2):
        found = search(page, text, f"{number:02}", button=number % 2 == 1)
        assert found == expected, (text, found, expected)

    # A result opens its chat, marked there too. An emptied field removes that.
    assert search(page, "ПРИВЕТ") == 3
    page.mouse.click(*FIRST)
    page.wait_for_timeout(600)
    assert marks(page, "20-opened") == 2
    fill(page, "")
    assert marks(page, "21-emptied") == 0
    empty = picture(page)
    page.mouse.click(*BUTTON)
    page.wait_for_timeout(400)
    page.mouse.move(700, 700)
    page.wait_for_timeout(300)
    assert marks(page) == 0

    # The texts follow the language, the marks follow the theme.
    page.click("#ru")
    page.select_option("#theme", "dark")
    assert search(page, "ёЛОЧ", "22-russian-dark") == 0  # only in a title
    assert search(page, "100", "23-russian-dark-marks") == 1
    page.select_option("#theme", "light")
    page.click("#en")

    # Looking changes nothing, and never needs the encryption module.
    ready(page)
    assert revisions(page) == before, "a search saved the Folio"
    assert not encryption, encryption
    # Another Folio starts without the old search.
    page.set_input_files("#file", folder / "Search.rno")
    page.wait_for_timeout(1500)
    ready(page)
    assert same(picture(page), start) and not same(empty, start)
    page.close()


def unlock(page):
    page.wait_for_selector("#unlockDialog[open]")
    page.fill("#credential", code)
    page.click("#unlockSubmit")
    page.wait_for_selector("#unlockDialog:not([open])", state="attached", timeout=30000)
    ready(page)


def encrypted(context, url):
    """After locking, no result, highlight or query may stay visible."""
    page = open_page(context, url)
    page.set_input_files("#file", folder / "Secret.rni")
    unlock(page)
    assert encryption, "the watch for the encryption module notices nothing"
    page.mouse.move(700, 700)
    page.wait_for_timeout(500)
    fresh = picture(page)
    # What a locked Folio looks like when nothing was ever searched.
    page.click("#lock")
    ready(page, "locked")
    page.wait_for_timeout(500)
    blank = picture(page)

    for opened in (False, True):
        page.click("#unlock")
        unlock(page)
        page.mouse.move(700, 700)
        page.wait_for_timeout(500)
        assert same(picture(page), fresh), "a search survived the lock"
        assert search(page, "ПРИВЕТ", "30-encrypted") == 3
        if opened:
            page.mouse.click(*FIRST)
            page.wait_for_timeout(600)
            assert marks(page, "31-encrypted-opened") == 2
        page.click("#lock")
        ready(page, "locked")
        page.wait_for_timeout(500)
        assert marks(page, "32-locked") == 0
        assert same(picture(page), blank), "the locked page shows something of the search"
        left = page.evaluate("""() => document.documentElement.outerHTML +
            [...document.querySelectorAll("input, textarea")].map(i => i.value).join() +
            JSON.stringify(localStorage) + JSON.stringify(sessionStorage)""")
        assert "ПРИВЕТ" not in left and "администратора" not in left
    page.close()


def phone(browser, url):
    context = browser.new_context(viewport={"width": 360, "height": 740}, locale="ru", has_touch=True)
    page = open_page(context, url)
    page.set_input_files("#file", folder / "Search.rno")
    page.wait_for_selector("#current:text-is('Search')")
    ready(page)
    marks(page, "40-phone")
    page.tap("#chatsTab")
    page.wait_for_timeout(500)
    page.touchscreen.tap(*PHONE_FIELD)
    page.wait_for_timeout(200)
    page.keyboard.insert_text("привет ")  # the space a phone adds
    page.touchscreen.tap(*PHONE_BUTTON)
    page.wait_for_timeout(600)
    assert marks(page, "41-phone-results") >= 3, "the list closes over the results"
    assert page.evaluate("() => document.documentElement.scrollWidth <= innerWidth")
    page.touchscreen.tap(50, 229)
    page.wait_for_timeout(700)
    assert marks(page, "42-phone-opened") == 2, "the whole line fits"
    context.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = launch(pw)
        counter = browser.new_page()
        url = f"http://127.0.0.1:{server.server_port}/inforno/"
        try:
            for part in (wide, encrypted):
                context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
                part(context, url)
                context.close()
            phone(browser, url)
            assert not errors, errors
        finally:
            browser.close()
            server.shutdown()
    print("Search passed: results, highlights, languages, locking and a small screen.")
