"""A search in several Folios, in the real web interface. Invoked by
inforno_core/tests/web_roundtrip.rs with a temporary folder holding Notes.rno (one
chat, "Here"), Travel.rno ("Riga" under "Trips"), Work.rno ("Tasks"), Secret.rni
("Hidden") and its disposable access code. Each has the word "needle" once. What was
opened is read from the page, what was written from the files, and the marked words
are counted by their colour. Set SCREENSHOTS to a folder to keep screenshots, and look
at them."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.sync_api import sync_playwright
from browser_test import launch
import folder_test
import search_test
from folder_test import STUBS, choose, code, encryption, errors, folder, get, names, notes, open_page, plain, put, secret, status
from search_test import marks

FILES = {"travel_plans.rno": (folder / "Travel.rno").read_bytes(), "work.rno": (folder / "Work.rno").read_bytes(),
         "secret.rni": secret, "broken.rno": b"x" * 5000}
# On the canvas: the search field, the menu beside it, and "All" in the menu
FIELD, MENU, ALL = (85, 131), (192, 131), (194, 185)
# The results "Here", "Riga" and "Tasks" when all were found, and the results' tab
HERE, RIGA, TASKS, TAB = (250, 230), (250, 349), (250, 446), (290, 127)


def click(page, place, wait=500):
    page.mouse.click(*place)
    page.wait_for_timeout(wait)


def shot(page, name):
    folder_test.shot(page, "s" + name)


def search(page, text="needle"):
    click(page, FIELD, 200)
    page.keyboard.press("Control+a")
    page.keyboard.insert_text(text)
    page.wait_for_timeout(200)
    page.keyboard.press("Enter")
    page.wait_for_timeout(1500)


def everywhere(page):
    click(page, MENU, 1500)  # the list takes about half a second
    click(page, ALL)
    click(page, (900, 700))


def opened(page, name, state="filed"):
    page.wait_for_selector(f"#current:text-is('{name}')")
    status(page, state)
    page.wait_for_timeout(500)


def write(page, text, x=700):
    click(page, (x, 242), 350)
    page.keyboard.type(text, delay=30)
    page.wait_for_timeout(150)
    page.keyboard.press("Control+s")
    page.wait_for_timeout(700)


def start(context, url):
    page = open_page(context, url)
    for name, data in FILES.items():
        put(page, name, data)
    page.click("#foliosTab")
    page.click("#addFolder")
    page.wait_for_selector(".folder .entry")
    return page


def wide(context, url):
    page = start(context, url)
    page.set_input_files("#file", {"name": "notebook.rno", "mimeType": "application/octet-stream", "buffer": plain})
    opened(page, "notebook", "saved")

    # Only the open Folio, unless others are chosen.
    search(page)
    shot(page, "01-this-folio")
    assert marks(page) == 1
    click(page, MENU, 1500)
    shot(page, "02-menu")
    click(page, ALL)
    shot(page, "03-all")
    click(page, (900, 700))
    search(page)
    shot(page, "04-results")
    assert marks(page) == 3
    assert not encryption, encryption
    assert page.inner_text("#current") == "notebook" and names(page) == sorted(FILES)

    # A result opens its Folio, and the results stay.
    page.reload()  # start over, with one search
    opened(page, "notebook", "saved")
    everywhere(page)
    search(page)
    click(page, (320, 127))  # close "Here"
    click(page, RIGA)
    opened(page, "Travel plans")
    shot(page, "05-riga")
    assert marks(page) == 1, "marked in the chat"
    write(page, "From the results")
    status(page, "filed")
    assert notes(get(page, "travel_plans.rno")) == ["nothing", "a needle in Riga", "From the results"]
    click(page, TAB)
    shot(page, "06-results-stay")
    assert marks(page) == 3

    # Beside the results
    page.mouse.move(TASKS[0], TASKS[1])
    page.wait_for_timeout(300)
    click(page, (274, TASKS[1]))
    opened(page, "Work")
    shot(page, "07-beside-the-results")
    assert marks(page) == 4
    write(page, "On the right", 1000)
    status(page, "filed")
    assert notes(get(page, "work.rno")) == ["find the Needle", "On the right"]

    # Back into a Folio of the browser
    click(page, HERE)
    opened(page, "notebook", "saved")
    assert marks(page) == 1

    # Without permission to the folder, its Folios are only counted.
    page.evaluate("() => { localStorage.permission = 'prompt'; localStorage.answer = 'denied'; }")
    search(page)
    shot(page, "08-no-permission")
    assert marks(page) == 1
    page.evaluate("() => { localStorage.clear(); }")
    assert not encryption, "looking for encrypted Folios doesn't need the module"
    for name in ("secret.rni", "broken.rno"):
        assert get(page, name) == FILES[name]
    page.close()


def from_secret(context, url):
    """What was found in an encrypted Folio stays in it."""
    page = start(context, url)
    choose(page, "Secret")
    status(page, "locked")
    page.click("#unlock")
    page.fill("#credential", code)
    page.click("#unlockSubmit")
    status(page, "filed")
    everywhere(page)
    search(page)
    shot(page, "10-from-a-secret-one")
    assert marks(page) == 3
    click(page, RIGA)
    opened(page, "Travel plans")
    click(page, TAB)
    shot(page, "11-nothing-from-it")
    assert marks(page) == 2
    # A Folio that opens from the list starts without results.
    choose(page, "Work")
    opened(page, "Work")
    shot(page, "12-opened-from-the-list")
    assert marks(page) == 0
    # A result can't open a file that is gone. Everything stays.
    everywhere(page)
    search(page)
    assert marks(page) == 2
    put(page, "travel_plans.rno", None)
    shot(page, "13-before-it-is-gone")
    click(page, RIGA)
    page.wait_for_selector("#error:not([hidden])")
    assert page.inner_text("#current") == "Work" and marks(page) == 2
    page.close()


def phone(browser, url):
    context = browser.new_context(viewport={"width": 360, "height": 740}, locale="ru", has_touch=True)
    context.add_init_script(STUBS)
    page = start(context, url)

    def tap(x, y):
        page.touchscreen.tap(x, y)
        page.wait_for_timeout(500)

    page.click("#chatsTab")
    page.wait_for_timeout(300)
    page.click("#chatsTab")
    page.wait_for_timeout(500)
    tap(287, 167)
    page.wait_for_timeout(1000)
    shot(page, "20-phone-menu")
    tap(48, 221)  # «Все»
    shot(page, "21-phone-all")
    tap(100, 600)
    tap(85, 167)
    page.keyboard.insert_text("needle")
    page.wait_for_timeout(200)
    tap(251, 167)
    page.wait_for_timeout(1000)
    shot(page, "22-phone-results")
    assert marks(page) == 2
    assert page.evaluate("() => document.documentElement.scrollWidth <= innerWidth")
    context.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/inforno/"
        browser = launch(pw)
        search_test.counter = browser.new_page()
        for part in (wide, from_secret):
            context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
            context.add_init_script(STUBS)
            part(context, url)
            context.close()
        phone(browser, url)
        assert not errors, errors
        browser.close()
        server.shutdown()
