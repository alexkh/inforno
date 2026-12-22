"""Encrypted Folios in the real web interface. Invoked by
inforno_core/tests/web_roundtrip.rs with a temporary folder holding a desktop
fixture, its .rne container and that container's disposable credentials.
Writes downloads and browser-generated credentials back for native checks.
Set SCREENSHOTS to a folder to keep screenshots of the interface."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import re
import sqlite3
import sys
from threading import Thread

from playwright.sync_api import sync_playwright

folder = Path(sys.argv[1])
shots = Path(os.environ["SCREENSHOTS"]) if os.getenv("SCREENSHOTS") else None
code, rnekey, words = (folder / "credentials.txt").read_text().splitlines()
errors = []
SECRETS = ["Revised", "Keep this transcript", "First draft", "Model history", "Reasoning",
           "SQLite format 3", "Draft kept"]


def shot(page, name):
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
        page.screenshot(path=shots / f"{name}.png")


def ready(page, state="saved"):
    page.wait_for_selector(f'#status[data-state="{state}"]', timeout=30000)
    page.wait_for_timeout(300)


def open_page(context, url, state="saved"):
    page = context.new_page()
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    page.on("dialog", lambda d: d.accept())
    page.goto(url)
    ready(page, state)
    return page


def edit(page, text):
    # Fixed desktop viewport. The first cell's Edit control is drawn on canvas.
    page.mouse.click(942, 168)
    page.wait_for_timeout(350)
    page.keyboard.press("Control+a")
    page.keyboard.type(text, delay=30)
    page.wait_for_timeout(150)
    page.keyboard.press("Control+s")
    page.wait_for_timeout(900)


def download(page, path, selector="#download"):
    with page.expect_download(timeout=20000) as transfer:
        page.click(selector)
    transfer.value.save_as(path)
    return path.read_bytes()


def unlock(page, text, remember=False, expect=None, nickname=None):
    page.wait_for_selector("#unlockDialog[open]")
    if nickname is not None:
        page.fill("#nickname", nickname)
    page.fill("#credential", text)
    page.set_checked("#remember", remember)
    page.click("#unlockSubmit")
    # The page's CSP forbids eval, so wait on selectors only.
    if expect:
        page.wait_for_selector(f"#unlockError:has-text('{expect}')", timeout=30000)
    else:
        page.wait_for_selector("#unlockDialog:not([open])", state="attached", timeout=30000)


def secrets(page, mode_shot=None, save_text=None, drop_plain=False):
    page.wait_for_selector("#secrets[open]", timeout=30000)
    result = {k: page.inner_text(f"#{k}Value") for k in ("code", "rnekey", "words")}
    assert page.is_disabled("#secretsOk")
    if mode_shot:
        shot(page, mode_shot + "-hidden")
        page.click("#reveal")
        shot(page, mode_shot + "-shown")
    if save_text:
        download(page, save_text, "#saveSecrets")
    if drop_plain:
        page.check("#dropPlain")
    page.check("#stored")
    page.click("#secretsOk")
    page.wait_for_selector("#secrets:not([open])", state="attached", timeout=30000)
    return result


def storage(page):
    """Every IndexedDB record, with plaintext markers found in each value."""
    return page.evaluate("""needles => new Promise((resolve, reject) => {
        const request = indexedDB.open("inforno");
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
            const db = request.result;
            const tx = db.transaction(["folios", "images", "state"]);
            const read = name => {
                const store = tx.objectStore(name);
                const keys = store.getAllKeys(), values = store.getAll();
                return () => keys.result.map((k, i) => [k, values.result[i]]);
            };
            const [folios, images, state] = ["folios", "images", "state"].map(read);
            const bytes = value => value instanceof Uint8Array ? value
                : value instanceof ArrayBuffer ? new Uint8Array(value)
                : new TextEncoder().encode(JSON.stringify(value, (k, v) =>
                    v instanceof ArrayBuffer || ArrayBuffer.isView(v) ? Array.from(new Uint8Array(v.buffer ?? v))
                    : v instanceof CryptoKey ? "CryptoKey" : v));
            const find = (hay, needle) => {
                const n = new TextEncoder().encode(needle);
                outer: for (let i = 0; i + n.length <= hay.length; i++) {
                    for (let j = 0; j < n.length; j++) if (hay[i + j] !== n[j]) continue outer;
                    return true;
                }
                return false;
            };
            const hits = value => {
                const b = bytes(value);
                const extra = value?.data ? [new Uint8Array(value.data)] : [];
                return needles.filter(n => [b, ...extra].some(h => find(h, n)));
            };
            tx.oncomplete = () => {
                db.close();
                resolve({
                    folios: folios().map(([k, v]) => ({ id: k, kind: v.kind, name: v.name,
                        navigation: v.navigation ?? "" })),
                    images: images().map(([k, v]) => ({ id: k, magic: Array.from(v.slice(0, 4)), hits: hits(v) })),
                    state: state().map(([k, v]) => ({ key: k, hits: hits(v) })),
                });
            };
        };
    })""", SECRETS + [code, rnekey, words.split()[0] + " " + words.split()[1]])


def check_storage(page, expect_plain=()):
    data = storage(page)
    kinds = {f["id"]: f for f in data["folios"]}
    for image in data["images"]:
        meta = kinds[image["id"]]
        if meta.get("kind") == "rne":
            assert image["magic"] == [82, 78, 69, 0], meta
            assert not image["hits"], (meta["name"], image["hits"])
            assert meta["navigation"] == "", meta
        else:
            assert meta["name"] in expect_plain, ("unexpected plain record", meta["name"])
    for entry in data["state"]:
        assert not entry["hits"], entry
    return data


def sqlite_cells(path):
    with sqlite3.connect(path) as db:
        return sorted(r[0] for r in db.execute("SELECT content FROM rno_msg WHERE role='cell'"))


def run(browser, url):
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en",
                                  accept_downloads=True)
    context.grant_permissions(["clipboard-read", "clipboard-write"])
    page = open_page(context, url, "saved")

    # Open the desktop container. Typing errors and wrong codes keep the dialog.
    page.set_input_files("#file", folder / "Desktop.rne")
    page.wait_for_selector("#unlockDialog[open]")
    assert page.input_value("#nickname") == "Desktop"
    unlock(page, "hello", expect="not an access code")
    unlock(page, "AAAAAAAAAAAAAA", expect="Wrong access code")
    shot(page, "01-unlock-wrong-code")
    unlock(page, " ".join([code[:4].lower(), code[4:9], code[9:]]))
    ready(page)
    assert page.inner_text("#current") == "Desktop" and page.is_visible("#badge")
    shot(page, "02-unlocked")

    edit(page, "Revised")
    ready(page)
    check_storage(page, expect_plain=["Quick tour"])

    # Reload: always locked. Unlock with the recovery words and remember it.
    page.reload()
    ready(page, "locked")
    assert page.is_visible("#locked") and not page.is_visible("#lock")
    shot(page, "03-locked-after-reload")
    page.click("#unlock")
    unlock(page, words.upper(), remember=True)
    ready(page)
    check_storage(page, expect_plain=["Quick tour"])
    download(page, folder / "edited.rne")

    # Lock, then unlock with the remembered credential in one click.
    page.click("#lock")
    ready(page, "locked")
    assert page.is_visible("#unlockRemembered")
    page.click("#unlockRemembered")
    ready(page)

    # Explicit unencrypted export.
    page.click("#protect summary")
    shot(page, "04-encryption-menu")
    download(page, folder / "plain.rno", "#exportPlain")
    assert sqlite_cells(folder / "plain.rno") == ["Revised"]

    # A new access code. The remembered recovery words keep working.
    page.click("#protect summary")
    page.click("#newCode")
    second = secrets(page, mode_shot="05-new-code")["code"]
    ready(page)
    (folder / "second.txt").write_text(second)
    download(page, folder / "second.rne")

    # A second tab unlocks, then the first tab replaces the code again.
    other = open_page(context, url, "locked")
    other.click("#unlock")
    unlock(other, second)
    ready(other)
    page.bring_to_front()
    page.click("#protect summary")
    page.click("#newCode")
    third = secrets(page)["code"]
    ready(page)
    (folder / "third.txt").write_text(third)
    # The stale tab conflicts. Its copy must adopt the newest code.
    other.bring_to_front()
    edit(other, "My copy")
    ready(other, "conflict")
    shot(other, "06-conflict")
    other.click("#copy")
    ready(other)
    assert other.inner_text("#current") == "Desktop (copy)"
    download(other, folder / "copy.rne")
    other.close()
    page.bring_to_front()

    # Refuse plaintext over an encrypted record, in the storage layer itself.
    refused = page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        const rows = await s.list(db);
        const row = rows.find(r => r.kind === "rne");
        const plain = new TextEncoder().encode("SQLite format 3\\u0000");
        const out = [];
        for (const meta of [{ ...row, kind: undefined }, row]) {
            try { await s.write(db, meta, plain); out.push("written"); } catch (e) { out.push(String(e)); }
        }
        db.close();
        return out;
    }""")
    assert refused == ["downgrade", "downgrade"], refused

    # Simulated storage failure: the edit stays, lock refuses, then recovers.
    page.evaluate("""() => {
        const put = IDBObjectStore.prototype.put;
        globalThis.restorePut = () => { IDBObjectStore.prototype.put = put; };
        IDBObjectStore.prototype.put = function (...args) {
            if (this.name === "images") throw new DOMException("simulated", "QuotaExceededError");
            return put.apply(this, args);
        };
    }""")
    edit(page, "Survives failure")
    ready(page, "storage")
    page.click("#lock")
    page.wait_for_selector("#error:not([hidden])")
    assert "stays unlocked" in page.inner_text("#reason")
    shot(page, "07-save-failed")
    page.click("#dismiss")
    page.evaluate("restorePut()")
    edit(page, "Saved again")
    ready(page)

    # The worker dies: the app asks for the code again and keeps the edit.
    page.evaluate("""async () => (await import(new URL("./rne.js", location.href))).lock()""")
    edit(page, "After restart")
    page.wait_for_selector("#unlockDialog[open]", timeout=30000)
    shot(page, "08-resume-after-worker-stop")
    unlock(page, third)
    ready(page)
    download(page, folder / "resumed.rne")

    # Damaged and truncated containers never replace the open Folio.
    good = (folder / "Desktop.rne").read_bytes()
    flipped = bytearray(good)
    flipped[-1] ^= 1
    for data, reason in [(bytes(flipped), "Wrong access code"), (good[:-1], "truncated"),
                         (b"RNE\x00" + good[4:300], "truncated")]:
        page.set_input_files("#file", {"name": "bad.rne", "mimeType": "application/octet-stream", "buffer": data})
        unlock(page, code, expect=reason)
        page.click("#unlockCancel")
    assert page.inner_text("#current") == "Desktop"
    assert page.get_attribute("#status", "data-state") == "downloaded"

    # Create an encrypted Folio in the browser and keep its credentials file.
    page.click("#library summary")
    page.fill("#name", "Browser")
    page.check("#secure")
    page.click("#new button")
    created = secrets(page, mode_shot="09-create", save_text=folder / "created.txt")
    ready(page)
    assert page.inner_text("#current") == "Browser"
    download(page, folder / "created.rne")
    (folder / "created-secrets.txt").write_text("\n".join([created["code"], created["rnekey"], created["words"]]))
    # An uncommitted draft autosaves encrypted and survives a reload.
    page.mouse.click(600, 237)
    page.keyboard.type("Draft kept", delay=20)
    page.wait_for_timeout(700)
    ready(page)
    check_storage(page, expect_plain=["Quick tour"])
    page.reload()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, created["code"])
    ready(page)
    page.click("#protect summary")
    download(page, folder / "draft.rno", "#exportPlain")
    assert sqlite_cells(folder / "draft.rno") == ["Draft kept"]

    # Convert a plain desktop Folio and drop its unencrypted browser copy.
    page.set_input_files("#file", folder / "original.rno")
    page.wait_for_selector("#current:text-is('original')")
    ready(page)
    assert not page.is_visible("#badge")
    page.click("#protect summary")
    page.click("#encrypt")
    converted = secrets(page, drop_plain=True)
    (folder / "converted-secrets.txt").write_text(
        "\n".join([converted["code"], converted["rnekey"], converted["words"]]))
    ready(page)
    assert page.is_visible("#badge")
    download(page, folder / "converted.rne")
    data = check_storage(page, expect_plain=["Quick tour"])
    assert [f["kind"] for f in data["folios"] if f["name"] == "original"] == ["rne"], data["folios"]

    # Plain .rno Folios keep working, including the list and switching.
    page.set_input_files("#file", folder / "original.rno")
    page.wait_for_selector("#current:text-is('original')")
    ready(page)
    edit(page, "Plain edit")
    ready(page)
    download(page, folder / "plain-again.rno")
    assert sqlite_cells(folder / "plain-again.rno") == ["Plain edit"]
    page.click("#library summary")
    page.wait_for_selector(".entry b:has-text('Desktop (copy)')")
    shot(page, "10-library")
    page.locator(".entry b").filter(has_text=re.compile("^🔒 Desktop$")).click()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, third)
    ready(page)

    # Russian interface.
    page.click("#ru")
    page.click("#lock")
    ready(page, "locked")
    page.click("#unlock")
    page.wait_for_selector("#unlockDialog[open]")
    shot(page, "11-russian-unlock")
    page.click("#unlockCancel")
    assert not errors, errors
    context.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM"),
                                     args=["--enable-unsafe-swiftshader"])
        try:
            run(browser, f"http://127.0.0.1:{server.server_port}/inforno/")
        finally:
            browser.close()
            server.shutdown()
