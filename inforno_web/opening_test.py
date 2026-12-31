"""Folios that end the tab, in the real web interface. Invoked by
inforno_core/tests/web_roundtrip.rs with a temporary folder holding Notes.rno (one chat,
one note: "First"), Large.rno, which is the same Folio with 66 MiB of noise in a table of
its own, Large.rni with the same, and its disposable access code.

A tab that ends for lack of memory looks like any other crash, so the test makes it crash
while a Folio is being opened. This works in Chromium only. A real phone is a manual
check. Set SCREENSHOTS to a folder to keep screenshots, and look at them."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.sync_api import Error, sync_playwright
from browser_test import launch
import folder_test
import search_test
from folder_test import STUBS, choose, code, encryption, errors, folder, notes, plain, status, write

large, secret = (folder / "Large.rno"), (folder / "Large.rni")
TOO_LARGE = "It may be too large for this device."

# With `hang`, the bytes of a Folio never arrive. `imageReads` counts how often the page
# asks the browser's storage for them. Without `notes` or `jots`, a note can't be stored
# in localStorage or IndexedDB. With `refuse`, the browser doesn't store the next large
# Folio, as Chromium does soon after it has started. With `tight`, there is no memory to put
# one together. With `slow`, storing takes at least so many milliseconds.
BROKEN = """
    window.imageReads = window.imageWrites = 0;
    const { get, put } = IDBObjectStore.prototype;
    IDBObjectStore.prototype.get = function (key) {
        if (this.name === "images") window.imageReads++;
        return get.call(this, key);
    };
    const { transaction } = IDBDatabase.prototype;
    IDBDatabase.prototype.transaction = function (stores, mode) {
        const tx = transaction.apply(this, arguments);
        // The page never hears that it is complete. Other tabs aren't held up.
        if (localStorage.hang && mode === "readonly" && stores.includes("images")) Object.defineProperty(tx, "oncomplete", { set() {} });
        return tx;
    };
    IDBObjectStore.prototype.put = function (value, key) {
        if (localStorage.jots === "no" && String(key).startsWith("inforno.opening:")) throw new DOMException("no", "UnknownError");
        if (this.name === "images" && typeof key === "string") {
            window.imageWrites++;
            for (const end = performance.now() + Number(localStorage.slow ?? 0); performance.now() < end;);
        }
        if (localStorage.refuse && Array.isArray(key) && key[1] === 1) { // the last part
            localStorage.removeItem("refuse");
            const request = put.call(this, value, key), tx = this.transaction;
            Object.defineProperty(tx, "error", { value: new DOMException("Failed to write blobs", "DataError") });
            request.addEventListener("success", () => tx.abort());
            return request;
        }
        return put.call(this, value, key);
    };
    // Not for every Blob: the app itself arrives as one.
    const read = Blob.prototype.arrayBuffer;
    File.prototype.arrayBuffer = function () {
        return localStorage.hang ? new Promise(() => {}) : read.call(this);
    };
    const setItem = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) {
        if (localStorage.notes === "no" && key.startsWith("inforno.opening:")) throw new DOMException("full", "QuotaExceededError");
        return setItem.call(this, key, value);
    };
    if (localStorage.locks === "no") Object.defineProperty(Navigator.prototype, "locks", { value: undefined });
    // The page's own copy of a Folio gets no memory.
    window.Uint8Array = new Proxy(Uint8Array, { construct(target, args) {
        if (window.noMemory && args[0] instanceof target || localStorage.tight && args[0] > 5e7) throw new RangeError("Array buffer allocation failed");
        return Reflect.construct(target, args);
    } });
"""
NOTES = """() => Object.entries(localStorage).filter(([key]) => key.startsWith("inforno.opening:")).map(([, id]) => id)"""
JOTS = """async () => {
    const s = await import(new URL("./storage.js", location.href));
    const db = await s.openStore();
    try { return (await s.jotted(db, "inforno.opening:")).map(([, id]) => id); } finally { db.close(); }
}"""
KEYS = """async () => {
    const s = await import(new URL("./storage.js", location.href));
    const db = await s.openStore();
    try {
        return await new Promise(done => { db.transaction("images").objectStore("images").getAllKeys().onsuccess = e => done(e.target.result); });
    } finally { db.close(); }
}"""
LAST = """async () => {
    const s = await import(new URL("./storage.js", location.href));
    const db = await s.openStore();
    try { return (await s.row(db)).id; } finally { db.close(); }
}"""


class Browser:
    """One person's browser. `flags` is a page beside the app that sets what goes wrong."""
    def __init__(self, browser, url, **options):
        options = {"viewport": {"width": 1320, "height": 900}, "locale": "en"} | options
        self.context, self.url = browser.new_context(**options), url
        self.context.add_init_script(STUBS)
        self.context.add_init_script(BROKEN)
        self.flags = self.context.new_page()
        self.flags.goto(url + "inforno_web.svg")

    def set(self, **flags):
        for name, value in flags.items():
            self.flags.evaluate("([k, v]) => v === null ? localStorage.removeItem(k) : localStorage.setItem(k, v)", [name, value])

    def left(self):
        return self.flags.evaluate(NOTES)

    def page(self, state="saved"):
        page = self.context.new_page()
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
        page.on("request", lambda r: encryption.append(r.url) if folder_test.ENCRYPTION.search(r.url) else None)
        page.goto(self.url)
        if state:
            status(page, state)
        return page

    def waits_for_note(self, count=1):
        for _ in range(100):
            if len(self.left()) == count:
                return
            self.flags.wait_for_timeout(100)
        raise AssertionError(f"{self.left()}, expected {count}")


def crash(page):
    try:
        page.goto("chrome://crash", timeout=5000)
    except Error:
        pass
    page.close()


def shot(page, name):
    folder_test.shot(page, "o" + name)


def pick(page, path, name, state="saved"):
    page.set_input_files("#file", path)
    if state:
        page.wait_for_selector(f"#current:text-is('{name}')", timeout=60000)
        status(page, state)


def halted(page, name):
    assert page.is_visible("#halted") and page.is_hidden("#locked")
    assert TOO_LARGE in page.inner_text("#halted") and page.inner_text("#haltedName").startswith(name)
    assert page.get_attribute("#status", "data-state") == "notOpen"
    assert page.evaluate("() => window.imageReads") == 0, "not even its bytes were read"
    assert page.evaluate("() => document.getElementById('app').inert")
    assert page.is_disabled("#download") and page.is_disabled("#encrypt")


def saved(page):
    with page.expect_download(timeout=60000) as transfer:
        page.click("#download")
    return notes(Path(transfer.value.path()).read_bytes())


def at_the_start(b):
    page = b.page()
    pick(page, folder / "Notes.rno", "Notes")
    assert b.left() == [], "it's open"
    last = page.evaluate(LAST)
    b.set(hang="1")
    page.close()
    first = b.page(None)
    b.waits_for_note()
    assert b.left() == [last], "the note has the record's name and nothing else"
    # Another tab doesn't count the note of one that is still opening the same Folio.
    b.set(hang=None)
    second = b.page()
    assert second.inner_text("#current") == "Notes" and second.is_hidden("#halted")
    assert b.left() == [last], "it isn't the second tab's note"
    second.close()
    crash(first)

    page = b.page("notOpen")
    halted(page, "Notes")
    shot(page, "01-not-open")
    page.wait_for_timeout(6000)  # what looks at the file every few seconds
    halted(page, "Notes")
    # It stays like this until someone decides, and the Folio is in the list.
    page.reload()
    status(page, "notOpen")
    halted(page, "Notes")
    page.click("#foliosTab")
    page.wait_for_selector("#entries .entry[aria-current] b:text-is('Notes')")
    shot(page, "02-in-the-list")
    page.click("#chatsTab")
    # One click is enough.
    page.click("#tryAgain")
    status(page, "saved")
    assert page.is_hidden("#halted") and b.left() == []
    assert saved(page) == ["First"]
    write(page, "Second")
    page.wait_for_timeout(1200)
    status(page, "saved")
    page.reload()
    status(page, "saved")
    assert saved(page) == ["First", "Second"]
    assert not encryption, encryption
    page.close()

    # Opening another one instead is fine too. Then it isn't mentioned again.
    b.set(hang="1")
    page = b.page(None)
    b.waits_for_note()
    crash(page)
    b.set(hang=None)
    page = b.page("notOpen")
    page.click("#foliosTab")
    page.fill("#name", "Something else")
    page.click("#new button")
    status(page, "saved")
    assert page.is_hidden("#halted") and page.is_hidden("#error") and b.left() == []
    page.reload()
    status(page, "saved")
    assert page.inner_text("#current") == "Something else" and page.is_hidden("#error")
    page.close()


def later(b):
    """Another Folio than the last one. It isn't opened at the start anyway."""
    page = b.page()
    page.click("#foliosTab")
    b.set(hang="1")
    page.locator("#entries .entry", has_text="Notes").click()
    b.waits_for_note()
    crash(page)
    b.set(hang=None)
    page = b.page()
    assert page.inner_text("#current") == "Something else"
    assert TOO_LARGE in page.inner_text("#reason")
    shot(page, "03-another-one")
    page.reload()
    status(page, "saved")
    assert page.is_hidden("#error") and b.left() == [], "saying it once is enough"
    # A file that was picked isn't in the browser yet, so nothing says which it was.
    b.set(hang="1")
    pick(page, folder / "Notes.rno", "", None)
    b.waits_for_note()
    assert b.left() == [""]
    crash(page)
    b.set(hang=None)
    page = b.page()
    assert TOO_LARGE in page.inner_text("#reason")
    page.click("#dismiss")
    # So is a file in a folder that was never opened.
    page.evaluate(folder_test.IN_FOLDER, ["trip.rno", folder_test.base64.b64encode(plain).decode()])
    page.click("#foliosTab")
    page.click("#addFolder")
    page.wait_for_selector(".folder .entry")
    b.set(hang="1")
    page.locator("#folders .entry").click()
    b.waits_for_note()
    assert b.left() == [""]
    crash(page)
    b.set(hang=None)
    page = b.page()
    page.click("#dismiss")
    choose(page, "Trip")
    status(page, "filed")
    # Once it was the last one, it is like any other. Its bytes aren't read either to write
    # what isn't in the file yet, or because the file is another one now.
    b.set(full="1")
    write(page, "Not in the file")
    status(page, "failed")
    page.close()
    b.set(hang="1", full=None)
    page = b.page(None)
    b.waits_for_note()
    crash(page)
    b.set(hang=None)
    page = b.page("notOpen")
    page.evaluate("""() => {
        Object.defineProperty(document, "hidden", { get: () => true, configurable: true });
        document.dispatchEvent(new Event("visibilitychange"));
        delete document.hidden;
    }""")
    page.wait_for_timeout(1000)
    halted(page, "Trip")
    page.click("#tryAgain")
    status(page, "filed")
    assert saved(page) == ["First", "Not in the file"]
    page.close()
    b.set(hang="1")
    page = b.page(None)
    b.waits_for_note()
    crash(page)
    b.set(hang=None)
    b.flags.evaluate(folder_test.IN_FOLDER, ["trip.rno", folder_test.base64.b64encode(folder_test.changed("Elsewhere")).decode()])
    page = b.page("notOpen")
    page.wait_for_timeout(6000)  # it looks at the file of an open Folio every 5 seconds
    halted(page, "Trip")
    page.click("#tryAgain")
    status(page, "filed")
    page.wait_for_timeout(1000)
    assert saved(page) == ["Elsewhere"]

    # Ordinary errors.
    for name, reason in [("bad.rno", "not an Inforno Folio"), ("cut.rno", "damaged")]:
        data = b"no" * 3000 if name == "bad.rno" else plain[:-1]
        page.set_input_files("#file", {"name": name, "mimeType": "application/octet-stream", "buffer": data})
        page.wait_for_selector("#error:not([hidden])")
        assert reason in page.inner_text("#reason") and b.left() == []
        page.click("#dismiss")
    page.close()


def without(b):
    """Something that the note needs is missing."""
    page = b.page()
    pick(page, folder / "Notes.rno", "Notes")
    page.close()
    # localStorage is full: IndexedDB takes the note.
    b.set(notes="no", hang="1")
    page = b.page(None)
    page.wait_for_timeout(4000)
    assert b.left() == [] and len(b.flags.evaluate(JOTS)) == 1
    crash(page)
    b.set(hang=None)
    page = b.page("notOpen")
    halted(page, "Notes")
    page.click("#tryAgain")
    status(page, "saved")
    assert b.flags.evaluate(JOTS) == []
    page.close()
    # Neither works: as before, it opens.
    b.set(jots="no", hang="1")
    page = b.page(None)
    page.wait_for_timeout(4000)
    crash(page)
    b.set(hang=None)
    page = b.page()
    assert page.inner_text("#current") == "Notes" and page.is_hidden("#error")
    page.close()
    # Without locks, nobody can tell whether the other tab still lives. So it counts, and
    # one click is enough.
    b.set(jots=None, notes=None, locks="no", hang="1")
    first = b.page(None)
    b.waits_for_note()
    b.set(hang=None)
    page = b.page("notOpen")
    halted(page, "Notes")
    page.click("#tryAgain")
    status(page, "saved")
    first.close()
    page.close()
    b.set(locks=None)


def size(b):
    """More than 64 MiB: from the picker, at the start, and from a folder."""
    page = b.page()
    assert page.is_hidden("#large")
    b.set(refuse="1")
    pick(page, large, "Large")
    assert b.flags.evaluate("() => localStorage.refuse ?? null") is None, "it was refused once"
    assert page.inner_text("#large") == f"{large.stat().st_size // 2**20} MiB. Some devices or browsers may not open it."
    shot(page, "04-large")
    write(page, "In the large one")
    page.wait_for_timeout(3000)
    status(page, "saved")
    page.reload()
    page.wait_for_selector("#current:text-is('Large')")
    status(page, "saved")
    page.click("#foliosTab")
    assert "MiB" in page.locator("#entries .entry", has_text="Large").inner_text()
    page.click("#chatsTab")
    assert saved(page) == ["First", "In the large one"]
    # No memory for it at the start, and the browser says so
    b.set(tight="1")
    page.reload()
    status(page, "notOpen")
    assert "There isn't enough memory" in page.inner_text("#reason") and b.left() == []
    b.set(tight=None)
    page.click("#tryAgain")
    status(page, "saved")
    assert saved(page) == ["First", "In the large one"]
    # The same bytes as a file in a folder
    page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        const { bytes } = await s.load(db);
        db.close();
        const folder = await (await navigator.storage.getDirectory()).getDirectoryHandle("my_notes", { create: true });
        const writer = await (await folder.getFileHandle("large_one.rno", { create: true })).createWritable();
        await writer.write(bytes);
        await writer.close();
    }""")
    page.click("#foliosTab")
    page.click("#addFolder")
    page.wait_for_selector(".folder .entry")
    choose(page, "Large one")
    page.wait_for_selector("#current:text-is('Large one')", timeout=60000)
    status(page, "filed")
    write(page, "In the folder", 2)
    page.wait_for_timeout(5000)
    status(page, "filed")
    page.reload()
    page.wait_for_selector("#current:text-is('Large one')")
    status(page, "filed")
    assert saved(page) == ["First", "In the large one", "In the folder"]
    # Searching in others has no limit either. The menu says that some are large.
    page.click("#foliosTab")
    page.locator("#entries .entry", has_text="Quick tour").click()
    page.wait_for_selector("#current:text-is('Quick tour')")
    page.wait_for_timeout(800)
    page.mouse.click(192, 131)
    page.wait_for_timeout(1500)
    page.mouse.click(194, 185)  # All
    page.wait_for_timeout(500)
    shot(page, "09-search-menu")
    page.mouse.click(900, 700)
    page.mouse.click(85, 131)
    page.keyboard.type("In the large one")
    page.keyboard.press("Enter")
    page.wait_for_timeout(6000)
    shot(page, "10-found-in-large-ones")
    assert search_test.marks(page) == 2, "in the browser's copy and in the folder"
    choose(page, "Large one")
    status(page, "filed")
    # A large one is stored in parts, and all of them go with it.
    parts = [key for key in page.evaluate(KEYS) if isinstance(key, list)]
    assert len(parts) == 4, parts
    page.click("#foliosTab")
    page.locator("#entries .entry-row", has_text="Large").locator(".more").click()
    page.click(".options .drop")
    page.wait_for_selector("#entries .entry b:text-is('Large')", state="detached")
    page.locator("#entries .entry", has_text="Quick tour").click()
    page.wait_for_selector("#current:text-is('Quick tour')")
    page.wait_for_timeout(1000)
    assert all(isinstance(key, str) for key in page.evaluate(KEYS)), "nothing is left of either"
    # One that gets smaller leaves no parts behind.
    assert page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        try {
            const meta = await s.write(db, { id: "x", name: "x", revision: 0 }, new Uint8Array(7e7));
            await s.write(db, meta, new Uint8Array(100));
        } finally { db.close(); }
        return true;
    }""")
    assert all(isinstance(key, str) for key in page.evaluate(KEYS))
    assert not encryption, encryption
    page.close()


def autosave(b):
    """Saving a large Folio takes long, so it isn't saved after each word. It is as soon
    as someone leaves the page. A small one is saved as always."""
    counts = {}
    for path, name in [(folder / "Notes.rno", "Notes"), (large, "Large")]:
        page = b.page()
        b.set(slow="800" if name == "Large" else None)
        pick(page, path, name)
        page.wait_for_timeout(1000)
        page.mouse.click(700, 242)
        page.wait_for_timeout(500)
        before = page.evaluate("() => window.imageWrites")
        for _ in range(8):
            page.keyboard.type("word ")
            page.wait_for_timeout(700)
        counts[name] = page.evaluate("() => window.imageWrites") - before
        # Now it waits, but not if nobody looks any more.
        status(page, "saved")
        page.keyboard.type("last")
        page.wait_for_timeout(600)
        if name == "Large":
            assert page.get_attribute("#status", "data-state") == "pending"
        page.evaluate("""() => {
            Object.defineProperty(document, "hidden", { get: () => true });
            document.dispatchEvent(new Event("visibilitychange"));
        }""")
        page.wait_for_selector('#status[data-state="saved"]', timeout=3000)
        page.reload()
        status(page, "saved")
        assert saved(page) == ["First", "word " * 8 + "last"]
        page.close()
    b.set(slow=None)
    assert counts["Notes"] >= 7 and 1 <= counts["Large"] <= 4, counts


def encrypted(b):
    """An encrypted Folio over 64 MiB. Its bytes are read at the start too, only to show
    the locked screen, and again to unlock it."""
    page = b.page()
    pick(page, secret, "", None)

    def unlock(text):
        page.click("#unlock") if page.is_hidden("#unlockDialog") else None
        page.fill("#credential", text)
        page.click("#unlockSubmit")

    page.wait_for_selector("#unlockDialog[open]")
    unlock("7KQ3XRMV9HW2PD")
    page.wait_for_selector("#unlockError:has-text('Wrong code')", timeout=30000)
    assert b.left() == [], "a wrong code is an ordinary error"
    unlock(code)
    page.wait_for_selector("#current:text-is('Large')", timeout=60000)
    status(page, "saved")
    assert "MiB" in page.inner_text("#large")
    page.close()
    for step in ("start", "unlocking"):
        if step == "start":
            b.set(hang="1")
            page = b.page(None)
        else:
            page = b.page("locked")
            assert page.is_hidden("#halted") and page.is_hidden("#large") and b.left() == []
            b.set(hang="1")
            unlock(code)
        b.waits_for_note()
        crash(page)
        b.set(hang=None)
        encryption.clear()
        page = b.page("notOpen")
        halted(page, "Large")
        assert not encryption, "the module isn't needed for this"
        page.click("#tryAgain")
        status(page, "locked")
        assert page.is_visible("#locked") and b.left() == []
        page.close()
    page = b.page("locked")
    unlock(code)
    page.wait_for_selector("#unlockDialog:not([open])", state="attached", timeout=60000)
    status(page, "saved")
    write(page, "Second")
    page.wait_for_timeout(3000)
    status(page, "saved")
    assert b.left() == []
    page.close()


def no_memory(b):
    """The browser says that memory ran out. Nothing is lost by that."""
    page = b.page()
    pick(page, folder / "Notes.rno", "Notes")
    page.evaluate("() => { window.noMemory = true; }")
    write(page, "Kept")
    status(page, "storage")
    assert "ran out of memory" in page.inner_text("#reason")
    shot(page, "05-no-memory")
    page.click("#dismiss")
    page.evaluate("() => { window.noMemory = false; }")
    write(page, "And this", 2)
    status(page, "saved")
    assert saved(page) == ["First", "Kept", "And this"]
    # SQLite can't get a block of this size. Nothing is written into this one, so it
    # takes no real memory.
    page.evaluate("""() => {
        const read = File.prototype.arrayBuffer;
        File.prototype.arrayBuffer = async function () {
            const bytes = new ArrayBuffer(2 ** 31);
            new Uint8Array(bytes).set(new Uint8Array(await read.call(this)));
            return bytes;
        };
    }""")
    page.set_input_files("#file", folder / "Notes.rno")
    page.wait_for_selector("#reason:has-text(\"There isn't enough memory\")", timeout=60000)
    shot(page, "06-too-large")
    assert page.inner_text("#current") == "Notes" and b.left() == []
    page.click("#dismiss")
    write(page, "Still here", 3)
    status(page, "saved")
    assert saved(page) == ["First", "Kept", "And this", "Still here"]
    page.close()


def phone(b):
    page = b.page()
    pick(page, large, "Large")
    page.click("#menu")
    shot(page, "07-phone-menu")
    assert "МиБ" in page.inner_text("#menuPanel #large")
    page.close()
    b.set(hang="1")
    page = b.page(None)
    b.waits_for_note()
    crash(page)
    b.set(hang=None)
    page = b.page("notOpen")
    assert "МиБ" in page.inner_text("#haltedName")
    shot(page, "08-phone-not-open")
    assert page.evaluate("() => document.documentElement.scrollWidth <= innerWidth")
    page.click("#tryAgain")
    status(page, "saved")
    page.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/inforno/"
        browser = launch(pw)
        search_test.counter = browser.new_page()
        for parts in ([at_the_start, later], [without], [size], [autosave], [encrypted], [no_memory]):
            b = Browser(browser, url)
            for part in parts:
                print(part.__name__, flush=True)
                part(b)
            b.context.close()
            encryption.clear()
        phone(Browser(browser, url, viewport={"width": 360, "height": 740}, locale="ru"))
        assert not errors, errors
        browser.close()
        server.shutdown()
