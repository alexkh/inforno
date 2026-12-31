"""Folios in a folder, in the real web interface. Invoked by
inforno_core/tests/web_roundtrip.rs with a temporary folder holding Notes.rno (one
chat, one note: "First"), Secret.rni with the same and its disposable access code, and
Newer.rni, which is Secret.rni after it got another code.

No program can use the browser's folder dialog. So the page gets a folder of the
browser's own file system, which has the same interface, and the test decides what
the browser answers when it's asked for permission. A real folder is a manual check.
Set SCREENSHOTS to a folder to keep screenshots, and look at them."""
import base64
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import sqlite3
import sys
from threading import Thread

from playwright.sync_api import sync_playwright
from browser_test import ENCRYPTION, launch

folder = Path(sys.argv[1])
shots = Path(os.environ["SCREENSHOTS"]) if os.getenv("SCREENSHOTS") else None
code = (folder / "code.txt").read_text().strip()
plain, secret = (folder / "Notes.rno").read_bytes(), (folder / "Secret.rni").read_bytes()
errors, encryption = [], []

STUBS = """
    const home = () => navigator.storage.getDirectory();
    window.showDirectoryPicker = async () => (await home()).getDirectoryHandle("my_notes", { create: true });
    const files = FileSystemHandle.prototype;
    files.queryPermission = async () => localStorage.permission ?? "granted";
    files.requestPermission = async () => {
        if (!navigator.userActivation.isActive) throw new DOMException("no click", "SecurityError");
        const answer = localStorage.answer ?? "granted";
        if (answer === "granted") localStorage.permission = "granted";
        return answer;
    };
    const write = FileSystemFileHandle.prototype.createWritable;
    FileSystemFileHandle.prototype.createWritable = function (...args) {
        if (localStorage.full) throw new DOMException("disk full", "QuotaExceededError");
        return write.apply(this, args);
    };
"""
IN_FOLDER = """async ([name, data]) => {
    const folder = await (await navigator.storage.getDirectory()).getDirectoryHandle("my_notes", { create: true });
    if (name === null) {
        const names = [];
        for await (const entry of folder.values()) names.push(entry.name);
        return names.sort();
    }
    if (data === null) return folder.removeEntry(name);
    if (data !== undefined) {
        const writer = await (await folder.getFileHandle(name, { create: true })).createWritable();
        await writer.write(Uint8Array.from(atob(data), c => c.charCodeAt(0)));
        return writer.close();
    }
    const bytes = new Uint8Array(await (await (await folder.getFileHandle(name)).getFile()).arrayBuffer());
    let text = "";
    for (const byte of bytes) text += String.fromCharCode(byte);
    return btoa(text);
}"""


def put(page, name, data):
    page.evaluate(IN_FOLDER, [name, data and base64.b64encode(data).decode()])


def get(page, name):
    return base64.b64decode(page.evaluate("([name]) => (" + IN_FOLDER + ")([name])", [name]))


def names(page):
    return page.evaluate(IN_FOLDER, [None, None])


def notes(data):
    assert data[:6] == b"SQLite", data[:16]
    db = sqlite3.connect(":memory:")
    db.deserialize(data)
    assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
    return [r[0] for r in db.execute("SELECT content FROM rno_msg ORDER BY id")]


def changed(text):
    """The plain Folio after another program changed it."""
    db = sqlite3.connect(":memory:")
    db.deserialize(plain)
    db.execute("UPDATE rno_msg SET content=?", (text,))
    db.commit()
    return db.serialize()


def status(page, state):
    try:
        page.wait_for_selector(f'#status[data-state="{state}"]', timeout=20000)
    except Exception:
        print("Expected", state, "but it says", page.locator("#status").get_attribute("data-state"), page.inner_text("nav"))
        shot(page, "failed")
        raise


def shot(page, name):
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
        page.wait_for_timeout(300)
        page.screenshot(path=shots / f"folder-{name}.png")


def open_page(context, url, state="saved"):
    page = context.new_page()
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    page.on("request", lambda r: encryption.append(r.url) if ENCRYPTION.search(r.url) else None)
    page.goto(url)
    status(page, state)
    return page


def settle(page, state="filed"):
    page.wait_for_timeout(700)
    status(page, state)


def write(page, text, below=1):
    """Types a note below the ones that are there."""
    page.bring_to_front()
    page.wait_for_timeout(500)
    page.mouse.click(700, 153 + 89 * below)
    page.wait_for_timeout(350)
    page.keyboard.type(text, delay=30)
    page.wait_for_timeout(150)
    page.keyboard.press("Control+s")


def folios(page):
    page.click("#foliosTab")
    page.wait_for_timeout(500)
    return page.locator(".folder .entry b").all_inner_texts()


def choose(page, name):
    folios(page)
    page.locator("#folders .entry", has=page.get_by_text(name, exact=True)).click()


def options(page, name):
    page.locator(f'.more[aria-label$=": {name}"]').click()
    page.wait_for_timeout(300)


def reason(page, text):
    page.wait_for_selector("#error")
    assert text in page.inner_text("#reason"), page.inner_text("#reason")
    page.click("#dismiss")


def allow(page, permission, answer="granted"):
    page.evaluate("([p, a]) => { localStorage.permission = p; localStorage.answer = a; }", [permission, answer])


def plain_files(context, url):
    page = open_page(context, url)
    for name, data in [("first_draft.rno", plain), ("My notes.rno", plain), ("broken.rno", b"x" * 5000),
                       ("secret_plans.rni", secret), (".hidden.rno", plain), ("photo.png", b"no")]:
        put(page, name, data)
    before = names(page)
    page.click("#foliosTab")
    page.click("#addFolder")
    page.wait_for_selector(".folder h3:text-is('my_notes')")
    listed = ["Broken", "First draft", "My notes", "Secret plans"]
    assert folios(page) == listed
    page.click("#addFolder")  # the same folder again
    page.wait_for_timeout(500)
    assert page.locator(".folder").count() == 1
    # Nothing tells which one is encrypted or damaged.
    rows = page.locator(".folder .entry").evaluate_all("rows => rows.map(r => [r.className, r.children.length, r.title])")
    assert all(row == rows[0] for row in rows) and "🔒" not in page.inner_text("#library")
    shot(page, "01-list")

    choose(page, "First draft")
    status(page, "filed")
    assert page.is_hidden("#library") and page.inner_text("#current") == "First draft"
    assert get(page, "first_draft.rno") == plain, "opening isn't a change"
    write(page, "Second")
    settle(page)
    assert notes(get(page, "first_draft.rno")) == ["First", "Second"]
    assert names(page) == before, "nothing else is left in the folder"
    shot(page, "02-saved-in-the-folder")

    # A damaged one changes nothing, now or after a reload.
    choose(page, "Broken")
    reason(page, "not an Inforno Folio")
    assert page.inner_text("#current") == "First draft"
    page.reload()
    status(page, "filed")
    assert page.inner_text("#current") == "First draft"

    # A copy that is complete in its file doesn't stay in the browser.
    choose(page, "My notes")
    status(page, "filed")
    folios(page)
    assert page.locator("#entries .entry").all_inner_texts()[0].startswith("Quick tour")
    assert page.locator("#entries .entry").count() == 1
    stored = page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        try { return (await s.list(db)).map(r => r.name).sort(); } finally { db.close(); }
    }""")
    assert stored == ["My notes", "Quick tour"], stored

    # New ones, in the folder
    options(page, "my_notes")
    shot(page, "03-folder-options")
    field = page.locator(".options input")
    field.fill("a:b")
    page.click(".options button >> nth=0")
    reason(page, "A name can't have")
    field.fill("First_draft") if "First_draft.rno" in before else field.fill("first_draft")
    page.click(".options button >> nth=0")
    reason(page, "already a file")
    field.fill("Мои планы")
    page.click(".options button >> nth=0")
    page.wait_for_selector("#current:text-is('Мои планы')")
    status(page, "filed")
    page.wait_for_timeout(2500)
    assert notes(get(page, "Мои планы.rno")) == []
    assert not encryption, encryption
    return page


def elsewhere(page):
    """Another program changes, or deletes, the file."""
    choose(page, "First draft")
    status(page, "filed")
    page.wait_for_timeout(500)
    # Nothing was changed here: the new version appears.
    put(page, "first_draft.rno", changed("From another program"))
    page.wait_for_timeout(6500)
    status(page, "filed")
    shot(page, "04-new-version")
    write(page, "Mine")
    status(page, "filed")
    assert notes(get(page, "first_draft.rno")) == ["From another program", "Mine"]
    # Both changed it: the file stays, and the edits can be kept.
    theirs = changed("Theirs")
    page.evaluate("() => { localStorage.full = '1'; }")
    write(page, "Only here", 2)
    status(page, "failed")  # so it isn't in the file when the other program writes
    page.evaluate("() => { localStorage.removeItem('full'); }")
    put(page, "first_draft.rno", theirs)
    status(page, "changed")
    shot(page, "05-changed-in-both")
    assert get(page, "first_draft.rno") == theirs
    page.reload()
    status(page, "changed")
    page.click("#copy")
    status(page, "saved")
    page.wait_for_selector("#current:text-is('First draft (copy)')")
    with page.expect_download() as transfer:
        page.click("#download")
    transfer.value.save_as(folder / "kept.rno")
    assert notes((folder / "kept.rno").read_bytes()) == ["From another program", "Mine", "Only here"]
    choose(page, "First draft")
    status(page, "filed")
    assert get(page, "first_draft.rno") == theirs
    # A file that is only touched isn't changed.
    put(page, "first_draft.rno", theirs)
    write(page, "After a touch")
    status(page, "filed")
    assert notes(get(page, "first_draft.rno")) == ["Theirs", "After a touch"]
    put(page, "first_draft.rno", None)
    status(page, "gone")
    shot(page, "06-gone")
    assert "first_draft.rno" not in names(page), "a deleted file doesn't come back by itself"
    page.click("#copy")
    status(page, "saved")


def permission(context, page, url):
    choose(page, "My notes")
    status(page, "filed")
    allow(page, "prompt", "denied")
    page.reload()
    status(page, "permission")
    before = get(page, "My notes.rno")
    write(page, "Without the folder")
    page.wait_for_timeout(2500)
    status(page, "permission")
    shot(page, "07-no-permission")
    assert get(page, "My notes.rno") == before
    page.click("#reopen")
    page.wait_for_timeout(500)
    status(page, "permission")
    page.click("#foliosTab")
    page.wait_for_selector(".folder .reopen")
    shot(page, "08-list-without-permission")
    page.evaluate("() => { localStorage.answer = 'granted'; }")
    page.click(".folder .reopen")
    status(page, "filed")
    assert notes(get(page, "My notes.rno")) == ["First", "Without the folder"]
    assert "My notes" in folios(page)
    page.click("#chatsTab")

    # The disk is full for a while.
    page.evaluate("() => { localStorage.full = '1'; }")
    write(page, "Disk full", 2)
    status(page, "failed")
    page.wait_for_timeout(5500)
    status(page, "failed")
    page.evaluate("() => { localStorage.removeItem('full'); }")
    status(page, "filed")
    assert notes(get(page, "My notes.rno")) == ["First", "Without the folder", "Disk full"]

    # Two tabs on one file, both changed before either is written.
    other = open_page(context, url, "filed")
    page.evaluate("() => { localStorage.full = '1'; }")
    write(page, "From one tab", 3)
    status(page, "failed")
    write(other, "From the other", 3)
    status(other, "conflict")
    page.evaluate("() => { localStorage.removeItem('full'); }")
    status(page, "filed")
    assert notes(get(page, "My notes.rno"))[3:] == ["From one tab"]
    other.click("#copy")
    status(other, "saved")
    write(page, "And on", 4)
    status(page, "filed")
    assert notes(get(page, "My notes.rno"))[3:] == ["From one tab", "And on"]
    # Opening the file in one more tab doesn't disturb the first, and idle
    # tabs follow each other.
    third = open_page(context, url)
    choose(third, "My notes")
    status(third, "filed")
    write(page, "Two tabs", 5)
    settle(page)
    third.bring_to_front()
    third.wait_for_timeout(6500)
    write(third, "Taking turns", 6)
    settle(third)
    assert notes(get(page, "My notes.rno"))[5:] == ["Two tabs", "Taking turns"]
    page.bring_to_front()
    page.wait_for_timeout(6500)
    # A tab that leaves doesn't take the copy from one that still uses it.
    choose(third, "Мои планы")
    status(third, "filed")
    write(page, "Still here", 7)
    settle(page)
    assert notes(get(page, "My notes.rno"))[7:] == ["Still here"]
    third.close()
    other.close()


def secrets(page):
    choose(page, "Secret plans")
    status(page, "locked")
    shot(page, "09-locked")
    page.click("#unlock")
    page.fill("#credential", code)
    page.click("#unlockSubmit")
    status(page, "filed")
    assert encryption, "the watch for the encryption module notices nothing"
    assert get(page, "secret_plans.rni") == secret
    write(page, "Hidden")
    status(page, "filed")
    ours = get(page, "secret_plans.rni")
    assert ours[:4] == b"RNI\0" and ours != secret and b"Hidden" not in ours
    (folder / "from_browser.rni").write_bytes(ours)
    folios(page)
    assert "🔒" not in page.inner_text("#library")
    shot(page, "10-secret-is-open")
    page.click("#chatsTab")
    # Another program put an older version in its place. The open one never goes
    # on with that, so the code is needed to read it, and it gets a remark.
    put(page, "secret_plans.rni", secret)
    status(page, "locked")
    reason(page, "Unlock it again")
    page.click("#unlock")
    page.fill("#credential", code)
    page.click("#unlockSubmit")
    status(page, "older")
    assert page.is_visible("#older") and "Older codes" not in page.inner_text("#older")
    shot(page, "11-older-in-place")
    # The newer one comes back. It goes on with that, and needs no code.
    put(page, "secret_plans.rni", ours)
    status(page, "filed")
    assert page.is_hidden("#older") and get(page, "secret_plans.rni") == ours
    shot(page, "12-newer-came-back")
    # The code is remembered. It fits this version, wherever it comes from.
    page.click("#lock")
    status(page, "locked")
    page.click("#unlock")
    page.fill("#credential", code)
    page.check("#remember")
    page.click("#unlockSubmit")
    status(page, "filed")
    put(page, "secret_plans.rni", secret)
    status(page, "locked")
    page.wait_for_selector("#unlockRemembered", state="visible")
    # A version with another code: no button, and nothing is tried.
    put(page, "secret_plans.rni", (folder / "Newer.rni").read_bytes())
    page.wait_for_selector("#otherVersion", state="visible")
    assert page.is_hidden("#unlockRemembered")
    shot(page, "10-another-version")
    page.click("#unlock")
    page.fill("#credential", (folder / "newer.txt").read_text().strip())
    page.click("#unlockSubmit")
    status(page, "older") # it lacks what was written here
    page.click("#continueOlder")
    status(page, "filed")
    assert get(page, "secret_plans.rni") == (folder / "Newer.rni").read_bytes(), "agreeing saves nothing"
    put(page, "secret_plans.rni", secret)
    status(page, "locked")
    page.wait_for_selector("#unlockRemembered", state="visible")
    page.click("#unlockRemembered")
    status(page, "older")
    assert "Older codes still open it" in page.inner_text("#older")
    page.click("#continueOlder")
    status(page, "filed")
    # Edits here, and another program is faster. They move into a copy. The
    # file never had them, so it isn't an older version because of that.
    page.bring_to_front()
    strip = page.evaluate("() => document.getElementById('older').offsetHeight")
    assert strip == 0
    page.mouse.click(700, 153 + 89)
    page.wait_for_timeout(350)
    page.keyboard.type("Too late", delay=30)
    page.keyboard.press("Control+s")
    put(page, "secret_plans.rni", (folder / "Newer.rni").read_bytes())
    status(page, "changed")
    page.click("#copy")
    status(page, "saved")
    choose(page, "Secret plans")
    status(page, "locked")
    page.click("#unlock")
    page.fill("#credential", (folder / "newer.txt").read_text().strip())
    page.click("#unlockSubmit")
    status(page, "filed")
    page.click("#lock")
    status(page, "locked")
    # The list is there while a Folio is locked.
    choose(page, "My notes")
    status(page, "filed")


def vanished(page):
    """The whole folder disappears, with edits that aren't in the file."""
    files = {name: get(page, name) for name in names(page)}
    page.evaluate("""async () => (await navigator.storage.getDirectory()).removeEntry("my_notes", { recursive: true })""")
    write(page, "Nowhere to go", 8)
    status(page, "gone")
    page.click("#foliosTab")
    page.wait_for_selector(".folder p:has-text(\"This folder isn't there now.\")")
    assert page.locator(".folder .entry b").all_inner_texts() == ["My notes"]
    page.locator("#entries .entry", has_text="Quick tour").click()
    status(page, "saved")
    # The edits are still in the list, and can be kept.
    page.click("#foliosTab")
    shot(page, "11-folder-is-gone")
    choose(page, "My notes")
    status(page, "gone")
    page.click("#copy")
    status(page, "saved")
    for name, data in files.items():
        put(page, name, data)
    page.click("#foliosTab")
    page.wait_for_selector(".folder .entry b:text-is('Secret plans')", timeout=15000)
    choose(page, "My notes")
    status(page, "filed")
    assert notes(get(page, "My notes.rno")) == notes(files["My notes.rno"])

    # Encrypting makes a copy in the browser. The dialog says that the file
    # stays readable, and doesn't offer to delete a copy instead.
    for button in ("#secretsCancel", "#secretsOk"):
        page.click("#protect summary")
        page.click("#encrypt")
        page.wait_for_selector("#secrets[open]", timeout=30000)
        assert "My notes.rno stays in the folder" in page.inner_text("#plainFile")
        assert page.is_hidden("#dropRow")
        shot(page, "12-encrypt")
        if button == "#secretsOk":
            page.check("#stored")
        page.click(button)
        page.wait_for_selector("#secrets:not([open])", state="attached", timeout=30000)
        status(page, "filed" if button == "#secretsCancel" else "saved")
    assert page.is_visible("#badge")
    assert notes(get(page, "My notes.rno")) == notes(files["My notes.rno"])
    choose(page, "My notes")
    status(page, "filed")
    assert page.is_hidden("#badge")


def remove(page):
    files = {name: get(page, name) for name in names(page)}
    folios(page)
    options(page, "my_notes")
    page.click(".options .link")
    page.wait_for_selector(".folder", state="detached")
    page.click("#chatsTab")
    status(page, "saved")  # the open one is an ordinary Folio of the browser now
    write(page, "Only in the browser", 6)
    settle(page, "saved")
    assert {name: get(page, name) for name in names(page)} == files
    page.reload()
    status(page, "saved")
    page.click("#foliosTab")
    page.click(".entry-row:has(.entry[aria-current]) .more")
    page.fill(".options input", "Renamed")
    page.click(".options button >> nth=0")
    page.wait_for_selector("#current:text-is('Renamed')")
    row = page.locator("#entries .entry b", has_text="Quick tour").inner_text()
    options(page, row)
    shot(page, "13-browser-options")
    page.click(".options .drop")
    page.wait_for_selector(f"#entries b:text-is('{row}')", state="detached")


def phone(browser, url):
    context = browser.new_context(viewport={"width": 360, "height": 740}, locale="ru")
    context.add_init_script(STUBS)
    page = open_page(context, url)
    put(page, "poezdka_v_rigu.rno", plain)
    shot(page, "14-phone")
    page.click("#foliosTab")
    page.click("#addFolder")
    page.wait_for_selector(".folder .entry")
    assert folios(page) == ["Poezdka v rigu"]
    assert page.evaluate("() => document.documentElement.scrollWidth <= innerWidth")
    shot(page, "15-phone-folios")
    choose(page, "Poezdka v rigu")
    status(page, "filed")
    shot(page, "16-phone-notes")
    page.click("#chatsTab")
    shot(page, "17-phone-chats")
    context.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/inforno/"
        browser = launch(pw)
        context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
        context.add_init_script(STUBS)
        page = plain_files(context, url)
        elsewhere(page)
        permission(context, page, url)
        secrets(page)
        vanished(page)
        remove(page)
        context.close()
        phone(browser, url)
        assert not errors, errors
        browser.close()
        server.shutdown()
