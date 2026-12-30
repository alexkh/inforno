"""The chat tree in the real web interface. Invoked by inforno_core/tests/web_roundtrip.rs
with a temporary folder holding Tree.rno, the same chats in Secret.rni and that file's
disposable access code. The app draws on a canvas, so clicks go to fixed places, and what
they did is read from the Folio the browser stored. Set SCREENSHOTS to a folder to keep
screenshots, and look at them."""
import base64
from functools import partial
import json
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sqlite3
from threading import Thread

from playwright.sync_api import sync_playwright
from browser_test import launch
import search_test
from search_test import encryption, errors, folder, open_page, picture, ready, same, shots, unlock

# The chat list: its rows, the triangle of a top-level chat, and the "…" button.
# On a phone the bars are higher.
ROW, STEP, TRIANGLE, INDENT, MENU = 210, 34, 19, 12, 193
PHONE = 36
# A chat's name and actions, below the last row.
FIELD, APPLY, NEW, MOVE, DELETE, CONFIRM = 65, 95, 125, 155, 185, 69
# The places in "Move to…": the top level, then every chat.
TOP = 185


def row(n):
    return ROW + n * STEP


def click(page, x, y):
    page.mouse.click(x, y)
    page.wait_for_timeout(400)


def shot(page, name):
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
        page.wait_for_timeout(200)
        page.screenshot(path=shots / f"tree-{name}.png")


def menu(page, n, rows, action):
    """Opens the "…" of row n in a list of this many rows, and clicks an action."""
    click(page, MENU, row(n))
    click(page, 60, row(rows - 1) + action)


def stored(page):
    """The path of every chat in the stored Folio, and of the one that is open."""
    page.wait_for_timeout(700)
    ready(page)
    image, navigation = page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        try {
            const { meta, bytes } = await s.load(db);
            const url = await new Promise(done => {
                const reader = new FileReader();
                reader.onload = () => done(reader.result);
                reader.readAsDataURL(new Blob([bytes]));
            });
            return [url.split(",")[1], meta.navigation];
        } finally { db.close(); }
    }""")
    db = sqlite3.connect(":memory:")
    db.deserialize(base64.b64decode(image))
    chats = {i: (parent, title) for i, parent, title in db.execute("SELECT id, parent, title FROM rno_chat")}

    def path(chat):
        parent, title = chats[chat]
        return f"{path(parent)}/{title}" if parent else title

    active = int(navigation.split(",")[0])
    return set(map(path, chats)), path(active) if active in chats else None


def open_tree(context, url):
    page = open_page(context, url)
    page.set_input_files("#file", folder / "Tree.rno")
    page.wait_for_selector("#current:text-is('Tree')")  # the CSP forbids eval
    ready(page)
    return page


def wide(context, url):
    page = open_tree(context, url)
    shot(page, "01-folded")
    revisions = search_test.revisions(page)
    click(page, TRIANGLE, row(0))
    click(page, TRIANGLE + INDENT, row(1))
    click(page, 100, row(2))
    shot(page, "02-hotel-open")
    # Opening a chat is remembered, but it isn't a change to the Folio.
    assert stored(page)[1] == "Trips/Riga/Hotel"
    assert search_test.revisions(page) == revisions
    page.reload()
    ready(page)
    shot(page, "02-hotel-reloaded")
    assert stored(page)[1] == "Trips/Riga/Hotel"
    # So a tab that was open before it can still save.
    other = context.new_page()
    other.goto(url)
    ready(other)
    click(page, 100, row(3))
    click(other, 600, 249)
    other.keyboard.type("Room 7", delay=30)
    ready(other)
    assert stored(other)[1] == "Trips/Riga/Hotel"
    other.close()
    page.reload()
    ready(page)

    # Trips, Riga, Hotel, Work, long, Many, Archive
    menu(page, 3, 7, NEW)
    page.keyboard.type("Plans", delay=30)
    shot(page, "03-new-under-work")
    page.keyboard.press("Enter")
    assert "Work/Plans" in stored(page)[0] and stored(page)[1] == "Work/Plans"

    # The page opens again with the sub-chat, and only the way to it unfolded.
    page.reload()
    ready(page)
    shot(page, "04-reloaded")

    # Trips, Work, Plans, long, Many, Archive. A branch goes down two levels…
    menu(page, 1, 6, MOVE)
    shot(page, "05-move-work")
    click(page, 100, TOP + 3 * STEP)
    chats, active = stored(page)
    assert active == "Trips/Riga/Hotel/Work/Plans", active
    assert "Work" not in chats
    shot(page, "06-moved-down")
    # …and a larger one, with it, up to the top.
    menu(page, 1, 8, MOVE)
    click(page, 60, TOP)
    chats, active = stored(page)
    assert active == "Riga/Hotel/Work/Plans" and "Trips" in chats
    shot(page, "07-moved-up")

    # Riga, Hotel, Work, Plans, Trips, long, Many, Archive. Its chats are open in tabs.
    click(page, 100, row(1))
    click(page, 100, row(2))
    menu(page, 0, 8, DELETE)
    shot(page, "08-delete-branch")
    click(page, 30, row(7) + CONFIRM)
    chats, active = stored(page)
    assert not any("Riga" in c for c in chats) and active == "Trips", (chats, active)
    shot(page, "09-deleted")

    # Trips, long, Many, Archive. The answer below Archive protects it too.
    before = stored(page)
    menu(page, 3, 4, DELETE)
    shot(page, "10-read-only")
    click(page, 30, row(3) + CONFIRM)
    assert stored(page) == before
    click(page, 90, row(3) + APPLY)  # Cancel
    # Moved below Trips, it protects that instead.
    click(page, TRIANGLE, row(3))
    menu(page, 4, 5, MOVE)
    click(page, 100, TOP + STEP)
    assert "Trips/Old answers" in stored(page)[0]
    before = stored(page)
    # Trips, Old answers, long, Many, Archive
    menu(page, 0, 5, DELETE)
    shot(page, "11-read-only-moved")
    click(page, 30, row(4) + CONFIRM)
    assert stored(page) == before
    click(page, 90, row(4) + APPLY)
    menu(page, 4, 5, DELETE)
    click(page, 30, row(4) + CONFIRM)
    assert stored(page)[0] == before[0] - {"Archive"}

    # One of many, found by its text: the list scrolls to it.
    search_test.search(page, "In Number 07")
    shot(page, "12-search-path")
    click(page, 280, 217)
    shot(page, "13-found-in-list")
    click(page, 600, 249)
    page.keyboard.type("noted", delay=30)  # any change stores which chat is open
    assert stored(page)[1] == "Many/Number 07"
    assert not encryption, encryption
    page.close()


def encrypted(context, url):
    """Nothing about the tree is kept outside the file, or left on a locked page."""
    page = open_page(context, url)
    page.set_input_files("#file", folder / "Secret.rni")
    unlock(page)
    page.mouse.move(700, 700)
    page.wait_for_timeout(500)
    folded = picture(page)
    page.click("#lock")
    ready(page, "locked")
    page.wait_for_timeout(500)
    blank = picture(page)
    page.click("#unlock")
    unlock(page)

    click(page, TRIANGLE, row(0))
    click(page, TRIANGLE + INDENT, row(1))
    click(page, 100, row(2))
    page.mouse.move(700, 700)
    page.wait_for_timeout(500)
    shot(page, "20-encrypted")
    assert not same(picture(page), folded)
    page.click("#lock")
    ready(page, "locked")
    page.wait_for_timeout(500)
    shot(page, "21-locked")
    assert same(picture(page), blank), "the locked page shows something of the tree"
    kept = page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        try { return [JSON.stringify(await s.list(db)), JSON.stringify(localStorage)]; } finally { db.close(); }
    }""")
    assert "Riga" not in "".join(kept) and "Hotel" not in "".join(kept)
    secret = next(r for r in json.loads(kept[0]) if r.get("kind") == "rni")
    assert not secret.get("navigation"), "an encrypted Folio's open chat was kept"
    page.click("#unlock")
    unlock(page)
    page.mouse.move(700, 700)
    page.wait_for_timeout(500)
    assert same(picture(page), folded), "it doesn't open folded"

    # A move is in the file. Rust looks at it.
    menu(page, 1, 5, MOVE)
    click(page, 100, TOP + STEP)
    ready(page)
    shot(page, "22-encrypted-moved")
    with page.expect_download(timeout=5000) as transfer:
        page.click("#download")
    transfer.value.save_as(folder / "moved.rni")
    page.close()


def phone(browser, url):
    context = browser.new_context(viewport={"width": 360, "height": 640}, locale="ru", has_touch=True)
    page = open_tree(context, url)

    def tap(x, y):
        page.touchscreen.tap(x, y)
        page.wait_for_timeout(500)

    page.wait_for_timeout(500)
    closed = picture(page)
    shot(page, "30-phone")
    page.tap("#chatsTab")
    page.wait_for_timeout(500)
    shot(page, "31-phone-list")
    tap(340, 400)
    assert same(picture(page), closed), "a tap beside the list closes it"

    # Down to the deepest long title, then a chat below it.
    page.tap("#chatsTab")
    page.wait_for_timeout(500)
    for depth in range(4):
        tap(TRIANGLE + depth * INDENT, row(2 + depth) + PHONE)
    shot(page, "32-phone-deep")
    tap(287, row(3) + PHONE)
    shot(page, "33-phone-actions")
    tap(60, 523)
    page.keyboard.insert_text("Привет")
    page.wait_for_timeout(200)
    shot(page, "34-phone-new")
    page.keyboard.press("Enter")
    page.wait_for_timeout(500)
    shot(page, "35-phone-created")
    chats, active = stored(page)
    assert active.endswith("телефона/Привет") and active.count("/") == 2, active
    assert page.evaluate("() => document.documentElement.scrollWidth <= innerWidth")

    # A search closes the list as well.
    page.tap("#chatsTab")
    page.wait_for_timeout(500)
    tap(*search_test.PHONE_FIELD)
    page.keyboard.insert_text("hotel")
    tap(*search_test.PHONE_BUTTON)
    shot(page, "36-phone-search")
    context.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = launch(pw)
        search_test.counter = browser.new_page()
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
    print("Chat tree passed: folding, moving, deleting, reloading, read-only history, locking and a small screen.")
