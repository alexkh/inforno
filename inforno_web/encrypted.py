"""Encrypted Folios in the real web interface. Invoked by
inforno_core/tests/web_roundtrip.rs with a temporary folder holding a desktop
fixture, its .rni container and that container's disposable credentials.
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
from browser_test import launch

folder = Path(sys.argv[1])
shots = Path(os.environ["SCREENSHOTS"]) if os.getenv("SCREENSHOTS") else None
code, rnikey, words = (folder / "credentials.txt").read_text().splitlines()
errors = []
KEEP = "Keys alone can't bring back a lost Folio."
REPLACED = "Earlier downloads don't open with the new one."
LOCKED = "This copy lives in this browser."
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
    # Fixed desktop viewport. The first cell's Edit control is drawn on canvas,
    # which begins below the remark about an older version.
    strip = page.evaluate("() => document.getElementById('older').offsetHeight")
    page.mouse.click(942, 168 + strip)
    page.wait_for_timeout(350)
    page.keyboard.press("Control+a")
    page.keyboard.type(text, delay=30)
    page.wait_for_timeout(150)
    page.keyboard.press("Control+s")
    page.wait_for_timeout(900)


def download(page, path, selector="#download", name=None):
    with page.expect_download(timeout=20000) as transfer:
        page.click(selector)
    if name:
        assert transfer.value.suggested_filename == name, transfer.value.suggested_filename
    transfer.value.save_as(path)
    return path.read_bytes()


def unlock(page, text, remember=False, expect=None, nickname=None):
    page.wait_for_selector("#unlockDialog[open]")
    # Don't invite the browser's password manager, and warn before it asks.
    for field in ("#nickname", "#credential"):
        assert page.get_attribute(field, "autocomplete") == "off"
    for text_id in ("#rememberTip", "#rememberNote"):
        assert page.is_visible(text_id)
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


MASKED = """() => [...document.querySelectorAll("#secrets code.secret")].map(field =>
    field.classList.contains("hidden") && field.children.length === 2 &&
    field.firstElementChild.getAttribute("aria-hidden") === "true" &&
    /^•+$/.test(field.firstElementChild.textContent))"""


def reveal(page):
    """Hidden credentials are placeholders only. Show puts them in the page."""
    assert all(page.evaluate(MASKED))
    page.click("#reveal")
    return {k: page.inner_text(f"#{k}Value") for k in ("code", "rnikey", "words")}


def secrets(page, mode_shot=None, save_text=None, drop_plain=False, text_name=None):
    page.wait_for_selector("#secrets[open]", timeout=30000)
    if mode_shot:
        shot(page, mode_shot + "-hidden")
    result = reveal(page)
    SECRETS.extend(v for v in result.values() if v)
    if mode_shot:
        shot(page, mode_shot + "-shown")
    # Hide again: the values leave the page, and copy and save still work.
    page.click("#reveal")
    assert all(page.evaluate(MASKED))
    html = page.evaluate("() => document.getElementById('secrets').outerHTML")
    assert not any(v and v in html for v in result.values())
    result["note"] = page.inner_text("#keepNote")
    assert "inforn.ing" in page.inner_text("#secrets"), "who never gets the credentials"
    assert page.is_disabled("#secretsOk")
    if save_text:
        download(page, save_text, "#saveSecrets", text_name)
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
                        navigation: v.navigation ?? "", hits: hits(v), revision: v.revision })),
                    images: images().map(([k, v]) => ({ id: k, magic: Array.from(v.slice(0, 4)), hits: hits(v) })),
                    state: state().map(([k, v]) => ({ key: k, hits: hits(v),
                        wrapped: v?.key instanceof CryptoKey && !v.key.extractable &&
                            v.data instanceof ArrayBuffer && v.data.byteLength > 16 })),
                });
            };
        };
    })""", SECRETS + [code, rnikey, words, words.upper()])


def check_storage(page, expect_plain=()):
    data = storage(page)
    kinds = {f["id"]: f for f in data["folios"]}
    assert set(kinds) == {image["id"] for image in data["images"]}
    for image in data["images"]:
        meta = kinds[image["id"]]
        if meta.get("kind") == "rni":
            assert image["magic"] == [82, 78, 73, 0], meta
            assert not image["hits"], (meta["name"], image["hits"])
            assert meta["navigation"] == "" and not meta["hits"], meta["name"]
        else:
            assert meta["name"] in expect_plain, ("unexpected plain record", meta["name"])
    for entry in data["state"]:
        assert not entry["hits"], entry["key"]
        if entry["key"].startswith("remember:"):
            assert entry["wrapped"]
    return data


def stored_container(page, nickname):
    """Read the committed record, independently of the Download action."""
    data = page.evaluate("""async name => {
        const storage = await import(new URL("./storage.js", location.href));
        const db = await storage.openStore();
        try {
            const rows = (await storage.list(db)).filter(r => r.name === name && r.kind === "rni");
            if (rows.length !== 1) throw Error("Expected one encrypted record");
            return Array.from((await storage.load(db, rows[0].id)).bytes);
        } finally { db.close(); }
    }""", nickname)
    return bytes(data)


def sqlite_cells(path):
    with sqlite3.connect(path) as db:
        return sorted(r[0] for r in db.execute("SELECT content FROM rno_msg WHERE role='cell'"))


def run(browser, url):
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en",
                                  accept_downloads=True)

    # Exercise desktop changes in a separate, fresh browser profile.
    access, key, mnemonic = (folder / "rotated.txt").read_text().splitlines()
    SECRETS.extend([access, key, mnemonic])
    isolated = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
    test = open_page(isolated, url)
    test.set_input_files("#file", folder / "Access.rni")
    unlock(test, code, expect="Wrong code")
    unlock(test, rnikey.upper())
    ready(test)
    test.click("#lock")
    ready(test, "locked")
    test.click("#unlock")
    unlock(test, access)
    ready(test)
    test.set_input_files("#file", folder / "Recovery.rni")
    for old in (code, rnikey, words):
        unlock(test, old, expect="Wrong code")
    unlock(test, key[:1].upper() + key[1:], expect="not an access code")
    unlock(test, key[:7].upper() + " - " + key[7:].upper())
    ready(test)
    for credential in (access.lower().replace("1", "i"), mnemonic,
                       "  ".join(w[:4] for w in mnemonic.split()).upper()):
        test.click("#lock")
        ready(test, "locked")
        test.click("#unlock")
        unlock(test, credential)
        ready(test)
    check_storage(test, expect_plain=["Quick tour"])
    isolated.close()
    page = open_page(context, url, "saved")

    # Open the desktop container. Typing errors and wrong codes keep the dialog.
    page.set_input_files("#file", folder / "Desktop.rni")
    page.wait_for_selector("#unlockDialog[open]")
    assert page.input_value("#nickname") == "Desktop"
    unlock(page, "hello", expect="not an access code")
    unlock(page, "AAAAAAAAAAAAAA", expect="Wrong code")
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
    assert LOCKED in page.inner_text("#locked")
    shot(page, "03-locked-after-reload")
    page.click("#unlock")
    unlock(page, words.upper(), remember=True)
    ready(page)
    check_storage(page, expect_plain=["Quick tour"])
    download(page, folder / "edited.rni")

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
    rotation = secrets(page, mode_shot="05-new-code")
    assert rotation["note"].startswith(REPLACED), rotation["note"]
    second = rotation["code"]
    ready(page)
    (folder / "second.txt").write_text(second)
    download(page, folder / "second.rni")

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
    page.click("#protect summary")
    page.click("#newRecovery")
    recovery = secrets(page)
    assert recovery["note"].startswith(REPLACED), recovery["note"]
    ready(page)
    (folder / "recovery.txt").write_text(recovery["rnikey"] + "\n" + recovery["words"])
    download(page, folder / "rekeyed.rni")
    page.click("#lock")
    ready(page, "locked")
    page.click("#unlockRemembered")
    ready(page)
    check_storage(page, expect_plain=["Quick tour"])
    # The stale tab conflicts. Its copy must adopt the newest code.
    other.bring_to_front()
    edit(other, "My copy")
    ready(other, "conflict")
    shot(other, "06-conflict")
    other.click("#copy")
    ready(other)
    assert other.inner_text("#current") == "Desktop (copy)"
    download(other, folder / "copy.rni")
    other.close()
    page.bring_to_front()

    # Refuse plaintext over an encrypted record, in the storage layer itself.
    refused = page.evaluate("""async () => {
        const s = await import(new URL("./storage.js", location.href));
        const db = await s.openStore();
        const rows = await s.list(db);
        const row = rows.find(r => r.kind === "rni");
        const plain = new TextEncoder().encode("SQLite format 3\\u0000");
        const out = [];
        for (const meta of [{ ...row, kind: undefined }, row]) {
            try { await s.write(db, meta, plain); out.push("written"); } catch (e) { out.push(String(e)); }
        }
        db.close();
        return out;
    }""")
    assert refused == ["downgrade", "downgrade"], refused

    before = check_storage(page, expect_plain=["Quick tour"])
    committed = stored_container(page, "Desktop")
    (folder / "committed.rni").write_bytes(committed)
    # Simulated storage failure: the edit stays, lock refuses, then recovers.
    page.evaluate("""() => {
        const put = IDBObjectStore.prototype.put;
        globalThis.restorePut = () => { IDBObjectStore.prototype.put = put; };
        IDBObjectStore.prototype.put = function (...args) {
            if (this.name === "images") throw new DOMException("simulated", "QuotaExceededError");
            return put.apply(this, args);
        };
    }""")
    page.click("#protect summary")
    page.click("#newCode")
    page.wait_for_selector("#secrets[open]")
    SECRETS.append(reveal(page)["code"])
    page.check("#stored")
    page.click("#secretsOk")
    page.wait_for_selector("#secretsError:not(:empty)")
    page.click("#secretsCancel")
    assert before == check_storage(page, expect_plain=["Quick tour"])
    assert stored_container(page, "Desktop") == committed
    edit(page, "Survives failure")
    ready(page, "storage")
    page.click("#lock")
    page.wait_for_selector("#error:not([hidden])")
    assert "stays unlocked" in page.inner_text("#reason")
    shot(page, "07-save-failed")
    page.click("#dismiss")
    assert before == check_storage(page, expect_plain=["Quick tour"])
    assert stored_container(page, "Desktop") == committed
    page.evaluate("() => restorePut()")
    edit(page, "Saved again")
    ready(page)

    # The worker dies: the app asks for the code again and keeps the edit.
    page.evaluate("""async () => (await import(new URL("./rni.js", location.href))).lock()""")
    edit(page, "After restart")
    page.wait_for_selector("#unlockDialog[open]", timeout=30000)
    shot(page, "08-resume-after-worker-stop")
    unlock(page, third)
    ready(page)
    download(page, folder / "resumed.rni")

    # Damaged and truncated containers never replace the open Folio.
    good = (folder / "Desktop.rni").read_bytes()
    flipped = bytearray(good)
    flipped[-1] ^= 1
    newer = bytearray(good)
    newer[4] = 2
    page.set_input_files("#file", folder / "Desktop.rni")
    unlock(page, third, expect="Wrong code")
    page.click("#unlockCancel")
    for data, reason in [(bytes(newer), "newer version"), (bytes(flipped), "damaged or incomplete"),
                         (good[:-1], "incomplete or damaged"), (b"RNI\x00" + good[4:300], "incomplete or damaged")]:
        page.set_input_files("#file", {"name": "bad.rni", "mimeType": "application/octet-stream", "buffer": data})
        unlock(page, code, expect=reason)
        page.click("#unlockCancel")
    # Neither a collection nor anything else in an .rni is asked for a code.
    collection = bytearray(good)
    collection[5] = 2
    for data, reason in [(bytes(collection), "is a collection"), ((folder / "original.rno").read_bytes(), "is a collection"),
                         (b"RNE\x00" + good[4:], "not an encrypted")]:
        page.set_input_files("#file", {"name": "other.rni", "mimeType": "application/octet-stream", "buffer": data})
        page.wait_for_selector(f"#reason:has-text('{reason}')")
        assert page.is_hidden("#unlockDialog")
        page.click("#dismiss")
    assert page.inner_text("#current") == "Desktop"
    assert page.get_attribute("#status", "data-state") == "downloaded"

    download(page, folder / "kept.rni")
    # Create an encrypted Folio in the browser and keep its credentials file.
    page.click("#foliosTab")
    page.fill("#name", "Browser")
    page.check("#secure")
    page.click("#new button")
    created = secrets(page, mode_shot="09-create", save_text=folder / "created.txt",
                      text_name="Browser_Inforno_keys.txt")
    assert created["note"].startswith(KEEP), created["note"]
    assert "This file holds keys, not notes." in (folder / "created.txt").read_text()
    ready(page)
    assert page.inner_text("#current") == "Browser"
    download(page, folder / "created.rni")
    (folder / "created-secrets.txt").write_text("\n".join([created["code"], created["rnikey"], created["words"]]))
    # An uncommitted draft autosaves encrypted and survives a reload.
    page.mouse.click(600, 237)
    page.keyboard.type("Draft kept", delay=20)
    page.wait_for_timeout(700)
    ready(page)
    check_storage(page, expect_plain=["Quick tour"])
    (folder / "stored-draft.rni").write_bytes(stored_container(page, "Browser"))
    page.reload()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, created["code"])
    ready(page)
    page.click("#protect summary")
    download(page, folder / "draft.rno", "#exportPlain")
    download(page, folder / "draft.rni")
    assert sqlite_cells(folder / "draft.rno") == ["Draft kept"]

    # Convert a plain desktop Folio and drop its unencrypted browser copy.
    page.set_input_files("#file", folder / "original.rno")
    page.wait_for_selector("#current:text-is('original')")
    ready(page)
    assert not page.is_visible("#badge")
    page.click("#protect summary")
    page.click("#encrypt")
    converted = secrets(page, drop_plain=True)
    assert converted["note"].startswith(KEEP), converted["note"]
    (folder / "converted-secrets.txt").write_text(
        "\n".join([converted["code"], converted["rnikey"], converted["words"]]))
    ready(page)
    assert page.is_visible("#badge")
    download(page, folder / "converted.rni")
    data = check_storage(page, expect_plain=["Quick tour"])
    assert [f["kind"] for f in data["folios"] if f["name"] == "original"] == ["rni"], data["folios"]

    # Plain .rno Folios keep working, including the list and switching.
    page.set_input_files("#file", folder / "original.rno")
    page.wait_for_selector("#current:text-is('original')")
    ready(page)
    edit(page, "Plain edit")
    ready(page)
    download(page, folder / "plain-again.rno")
    assert sqlite_cells(folder / "plain-again.rno") == ["Plain edit"]
    page.click("#foliosTab")
    page.wait_for_selector(".entry b:has-text('Desktop (copy)')")
    shot(page, "10-library")
    assert "🔒" not in page.inner_text("#library"), "the list shows which Folios are encrypted"
    page.locator(".entry b").filter(has_text=re.compile("^Desktop$")).click()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, third)
    ready(page)

    assert page.evaluate("""needles => [localStorage, sessionStorage].every(store => {
        const contents = JSON.stringify(store);
        return !needles.some(n => contents.includes(n));
    })""", SECRETS + [code, rnikey, words])

    # Russian interface. Cancelling a new Folio keeps the current one.
    page.click("#ru")
    page.click("#foliosTab")
    page.fill("#name", "Проверка")
    page.check("#secure")
    page.click("#new button")
    page.wait_for_selector("#secrets[open]", timeout=30000)
    assert page.inner_text("#keepNote").startswith("Одни ключи не вернут"), page.inner_text("#keepNote")
    shot(page, "12-russian-create")
    page.click("#secretsCancel")
    assert page.inner_text("#current") == "Desktop"
    page.click("#lock")
    ready(page, "locked")
    assert "Эта копия хранится в браузере." in page.inner_text("#locked")
    shot(page, "13-russian-locked")
    page.click("#unlock")
    page.wait_for_selector("#unlockDialog[open]")
    dialog = page.inner_text("#unlockDialog")
    assert "Браузер может предложить сохранить этот код." in dialog, dialog
    assert "Это удобство, а не резервная копия." in dialog, dialog
    shot(page, "11-russian-unlock")
    page.click("#unlockCancel")
    assert not errors, errors
    context.close()
    versions(browser, url)
    older(browser, url)
    two_tabs(browser, url)
    old_record(browser, url)
    compact(browser, url)


def replace_stored(page, nickname, data, entry="same"):
    """Put another version into the record, as another device would through a
    folder, and forget what this browser has seen of versions. `entry` "old"
    makes what is remembered one from before locators."""
    page.evaluate("""async ([name, data, entry]) => {
        const storage = await import(new URL("./storage.js", location.href));
        const db = await storage.openStore();
        try {
            const row = (await storage.list(db)).find(r => r.name === name);
            if (data) await storage.write(db, row, new Uint8Array(data));
            if (entry === "old") {
                const { locator, ...rest } = await storage.recall(db, row.id);
                await storage.keep(db, row.id, rest);
            }
            await new Promise(done => {
                const state = db.transaction(["state"], "readwrite").objectStore("state");
                state.delete(IDBKeyRange.bound("newest:", "newest;"));
                state.delete(IDBKeyRange.bound("seen:", "seen;")).onsuccess = done;
            });
        } finally { db.close(); }
    }""", [nickname, list(data) if data else None, entry])


KIND = """async name => {
    const storage = await import(new URL("./storage.js", location.href));
    const db = await storage.openStore();
    const row = (await storage.list(db)).find(r => r.name === name);
    const entry = await storage.recall(db, row.id);
    db.close();
    return entry?.kind;
}"""


def versions(browser, url):
    """A remembered credential opens only the versions that it fits. The file
    says so, and nothing is tried. Desktop.rni, Access.rni and Recovery.rni are
    versions of one container: a new code, then a new recovery key."""
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
    # What the page asks its workers to do
    context.add_init_script("""globalThis.asked = [];
        const post = Worker.prototype.postMessage;
        Worker.prototype.postMessage = function (message, ...rest) {
            if (message?.op) globalThis.asked.push(message.op);
            return post.call(this, message, ...rest);
        };""")
    page = open_page(context, url)
    first, second, third = [(folder / f"{name}.rni").read_bytes() for name in ("Desktop", "Access", "Recovery")]
    access, key, _ = (folder / "rotated.txt").read_text().splitlines()

    def reopen(expected):
        page.reload()
        ready(page, "locked")
        button, note = page.is_visible("#unlockRemembered"), page.is_visible("#otherVersion")
        assert (button, note) == expected, (button, note)
        assert "open" not in page.evaluate("asked"), page.evaluate("asked")

    def one_click():
        page.click("#unlockRemembered")
        ready(page)

    fits, other, nothing = (True, False), (False, True), (False, False)
    page.set_input_files("#file", folder / "Desktop.rni")
    unlock(page, code, remember=True)
    ready(page)
    reopen(fits)
    one_click()

    # The code was changed elsewhere, and the file came back with the new one.
    replace_stored(page, "Desktop", second)
    reopen(other)
    assert "another version" in page.inner_text("#locked")
    shot(page, "21-other-version")
    page.click("#ru")
    assert "другую версию" in page.inner_text("#locked")
    shot(page, "22-other-version-russian")
    page.click("#en")
    page.click("#unlock")
    unlock(page, access)
    ready(page)
    # Nothing was ticked, so what was remembered stays. It can be forgotten.
    page.click("#protect summary")
    assert page.is_visible("#forget")
    page.click("#protect summary")
    # The older version again: its code is still there.
    replace_stored(page, "Desktop", first)
    reopen(fits)
    one_click()

    # It changes while the button is on the screen.
    page.click("#lock")
    ready(page, "locked")
    page.wait_for_selector("#unlockRemembered", state="visible")
    replace_stored(page, "Desktop", second)
    page.evaluate("() => { asked.length = 0; }")
    page.click("#unlockRemembered")
    page.wait_for_selector("#otherVersion", state="visible")
    assert page.evaluate("asked") == ["fitsFile"], page.evaluate("asked")
    assert page.is_hidden("#unlockRemembered") and page.is_hidden("#error")

    # Remember the new one. A recovery key made here leaves it alone, and a new
    # code takes its place.
    page.click("#unlock")
    unlock(page, access, remember=True)
    ready(page)
    for button in ("#newRecovery", "#newCode"):
        page.click("#protect summary")
        page.click(button)
        secrets(page)
        ready(page)
        assert page.evaluate("asked").count("open") == 1
        assert page.evaluate(KIND, "Desktop") == "code", "only what was typed is remembered"
        page.evaluate("() => { asked.length = 0; }")
        page.click("#lock")
        ready(page, "locked")
        one_click()
    check_storage(page, expect_plain=["Quick tour"])

    # A recovery key works in the same way.
    replace_stored(page, "Desktop", third)
    reopen(other)
    page.click("#unlock")
    unlock(page, key, remember=True)
    ready(page)
    reopen(fits)
    one_click()
    check_storage(page, expect_plain=["Quick tour"])
    replace_stored(page, "Desktop", second)
    reopen(other)
    replace_stored(page, "Desktop", third)
    reopen(fits)

    # What an earlier version remembered has no locator. It isn't used, and goes.
    replace_stored(page, "Desktop", None, "old")
    reopen(nothing)
    assert not [s["key"] for s in storage(page)["state"] if s["key"].startswith("remember:")]
    assert not errors, errors
    context.close()


def older(browser, url):
    """An older version opens read-only until the person continues from it."""
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en", accept_downloads=True)
    page = open_page(context, url)
    access, key, _ = (folder / "rotated.txt").read_text().splitlines()
    first = (folder / "Desktop.rni").read_bytes()

    def pick(name, text, nickname, state):
        page.set_input_files("#file", folder / name)
        unlock(page, text, nickname=nickname)
        ready(page, state)
        assert page.is_visible("#older") == (state == "older")

    # A picked file stays as it is. So a later one from elsewhere follows it.
    pick("Access.rni", access, "Two", "saved")
    assert stored_container(page, "Two") == (folder / "Access.rni").read_bytes()
    pick("Recovery.rni", access, "Three", "saved")

    # The oldest still opens with its old code. That's what the remark says.
    pick("Desktop.rni", code, "One", "older")
    remark = page.inner_text("#older")
    assert "older or separate version" in remark and "Older codes still open it" in remark, remark
    shot(page, "23-older-version")
    page.click("#ru")
    assert "более ранняя или отдельная версия" in page.inner_text("#older"), page.inner_text("#older")
    shot(page, "24-older-version-russian")
    page.click("#en")
    page.click("#protect summary")
    assert page.is_disabled("#newCode") and page.is_disabled("#newRecovery")
    page.click("#protect summary")
    # Looking isn't agreeing, also after a restart.
    page.reload()
    ready(page, "locked")
    assert page.is_hidden("#older")
    page.click("#unlock")
    unlock(page, code)
    ready(page, "older")
    # Edits wait. Nothing is saved, so it can't be locked either.
    edit(page, "In an older version")
    ready(page, "older")
    assert stored_container(page, "One") == first
    page.click("#lock")
    page.wait_for_selector("#reason:has-text('until you continue')")
    page.click("#dismiss")
    # One click, and it's a version like any other.
    page.click("#continueOlder")
    ready(page)
    assert page.is_hidden("#older") and stored_container(page, "One") != first
    edit(page, "It goes on")
    ready(page)
    page.reload()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, code)
    ready(page)
    assert page.is_hidden("#older")
    download(page, folder / "continued.rni")
    # Its download is no surprise, and neither is the newest of the others.
    pick("continued.rni", code, "Again", "saved")
    pick("Recovery.rni", access, "Three again", "saved")

    # Instead of continuing, a copy can keep the edits.
    pick("Desktop.rni", code, "Left alone", "older")
    edit(page, "Into a copy")
    ready(page, "older")
    page.click("#copy")
    ready(page)
    assert page.inner_text("#current") == "Left alone (copy)" and page.is_hidden("#older")
    assert stored_container(page, "Left alone") == first
    # Continuing needs no edits. It is remembered all the same.
    page.click("#foliosTab")
    page.locator(".entry b").filter(has_text=re.compile("^Left alone$")).click()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, code)
    ready(page, "older")
    page.click("#continueOlder")
    ready(page)
    page.reload()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, code)
    ready(page)
    assert page.is_hidden("#older") and stored_container(page, "Left alone") == first
    # Between two versions: missing a save, but with the newest member list
    page.click("#foliosTab")
    page.locator(".entry b").filter(has_text=re.compile("^Three$")).click()
    ready(page, "locked")
    page.click("#unlock")
    unlock(page, access)
    ready(page)
    edit(page, "Newest")
    ready(page)
    pick("Recovery.rni", access, "Separate", "older")
    remark = page.inner_text("#older")
    assert "Older codes" not in remark, remark
    check_storage(page, expect_plain=["Quick tour"])
    assert not errors, errors
    context.close()


def two_tabs(browser, url):
    """The encryption worker of a tab stops, and another tab saves meanwhile."""
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en", accept_downloads=True)
    page = open_page(context, url)
    page.set_input_files("#file", folder / "Desktop.rni")
    unlock(page, code)
    ready(page)
    edit(page, "Before")
    ready(page)
    download(page, folder / "before.rni")
    page.evaluate("""async () => (await import(new URL("./rni.js", location.href))).lock()""")
    other = open_page(context, url, "locked")
    other.click("#unlock")
    unlock(other, code)
    ready(other)
    edit(other, "From the other tab")
    ready(other)
    download(other, folder / "other_tab.rni")
    # The code brings the keys back, but not the other tab's changes.
    page.bring_to_front()
    edit(page, "Edits here")
    page.wait_for_selector("#unlockDialog[open]", timeout=30000)
    unlock(page, code)
    ready(page, "conflict")
    page.click("#copy")
    ready(page)
    download(page, folder / "after_stop.rni")
    # The other tab's version is as it was.
    other.bring_to_front()
    other.click("#lock")
    ready(other, "locked")
    other.click("#unlock")
    unlock(other, code)
    ready(other)
    assert not errors, errors
    context.close()


def old_record(browser, url):
    """A browser that last had an `.rne` open starts all the same."""
    context = browser.new_context(viewport={"width": 1320, "height": 900}, locale="en")
    page = open_page(context, url)
    page.evaluate("""() => new Promise((resolve, reject) => {
        const request = indexedDB.open("inforno");
        request.onsuccess = () => {
            const tx = request.result.transaction(["folios", "images", "state"], "readwrite");
            tx.objectStore("folios").put({ id: "old", name: "From before", revision: 3, kind: "rne", modified: 1, navigation: "" });
            tx.objectStore("images").put(new TextEncoder().encode("RNE\\u0000 and more, all of it encrypted"), "old");
            tx.objectStore("state").put("old", "last");
            tx.oncomplete = () => { request.result.close(); resolve(); };
            tx.onabort = () => reject(tx.error);
        };
    })""")
    page.reload()
    ready(page)
    assert page.is_hidden("#error") and page.is_hidden("#locked")
    edit(page, "Goes on as usual")
    ready(page)
    page.click("#foliosTab")
    page.click(".entry:has(b:text-is('From before'))")
    page.wait_for_selector("#reason:has-text('old .rne format')")
    shot(page, "20-old-record")
    page.click("#dismiss")
    page.click('.more[aria-label$=": From before"]')
    page.click(".options .drop")
    page.wait_for_selector("#entries b:text-is('From before')", state="detached")
    page.reload()
    ready(page)
    assert not errors, errors
    context.close()


def compact(browser, url):
    """A phone-sized screen. Every action goes through the menu list."""
    context = browser.new_context(viewport={"width": 390, "height": 760}, locale="en",
                                  accept_downloads=True)
    page = open_page(context, url)
    # Nothing in the bar is cut off, and the canvas ends where the window ends.
    all_fits = """() => {
        const box = element => element.getBoundingClientRect();
        const bar = box(document.querySelector("nav"));
        const inside = [...document.querySelectorAll("nav button, nav span, nav b")]
            .filter(element => element.offsetParent)
            .every(element => box(element).top >= bar.top && box(element).bottom <= bar.bottom);
        return inside && Math.abs(box(document.querySelector("canvas")).bottom - innerHeight) < 1;
    }"""
    no_sideways = "() => document.documentElement.scrollWidth <= innerWidth"
    assert page.evaluate(no_sideways)
    assert page.is_visible("#menu") and not page.is_visible("#download")
    page.click("#foliosTab")
    page.fill("#name", "Phone notes")
    page.check("#secure")
    page.click("#new button")
    page.wait_for_selector("#secrets[open]", timeout=30000)
    shot(page, "14-compact-create")
    created = secrets(page)
    assert created["note"].startswith(KEEP), created["note"]
    (folder / "compact-secrets.txt").write_text(
        "\n".join([created["code"], created["rnikey"], created["words"]]))
    ready(page)
    assert page.inner_text("#current") == "Phone notes" and page.is_visible("#badge")
    assert page.is_hidden("#menuPanel") and page.evaluate(no_sideways)
    assert page.evaluate(all_fits)
    assert page.evaluate("() => document.querySelector('nav').offsetHeight") == 84
    page.click("#menu")
    assert page.is_visible("#menuPanel #lock") and page.is_visible("#menuPanel #download")
    shot(page, "15-compact-menu")
    with page.expect_download(timeout=20000) as transfer:
        page.click("#download")
    # File names have no spaces.
    assert transfer.value.suggested_filename == "Phone_notes.rni", transfer.value.suggested_filename
    transfer.value.save_as(folder / "compact.rni")
    page.wait_for_selector("#menuPanel", state="hidden")
    assert page.get_attribute("#status", "data-state") == "downloaded"

    # Keyboard: the button opens the list, Tab enters it, Escape returns.
    page.focus("#menu")
    page.keyboard.press("Enter")
    page.wait_for_selector("#menuPanel", state="visible")
    page.keyboard.press("Tab")
    assert page.evaluate("() => document.getElementById('menuPanel').contains(document.activeElement)")
    page.keyboard.press("Escape")
    page.wait_for_selector("#menuPanel", state="hidden")
    assert page.evaluate("() => document.activeElement.id") == "menu"

    page.click("#menu")
    page.click("#lock")
    ready(page, "locked")
    assert LOCKED in page.inner_text("#locked") and page.evaluate(no_sideways)
    shot(page, "16-compact-locked")
    page.click("#menu")
    page.click("#ru")
    assert page.is_visible("#menuPanel")
    shot(page, "17-compact-russian-menu")
    page.keyboard.press("Escape")
    assert "Эта копия хранится в браузере." in page.inner_text("#locked")
    shot(page, "18-compact-russian-locked")
    page.click("#unlock")
    page.wait_for_selector("#unlockDialog[open]")
    assert page.evaluate(no_sideways)
    shot(page, "19-compact-russian-unlock")
    unlock(page, created["code"])
    ready(page)

    # The remark about an older version takes its place from the canvas.
    access, *_ = (folder / "rotated.txt").read_text().splitlines()
    for name, text, state in [("Access.rni", access, "saved"), ("Desktop.rni", code, "older")]:
        page.set_input_files("#file", folder / name)
        unlock(page, text)
        ready(page, state)
    shot(page, "25-compact-older-russian")
    assert page.evaluate(no_sideways) and page.evaluate(all_fits)

    # Wider again: the controls return to their bars.
    page.set_viewport_size({"width": 1320, "height": 900})
    page.wait_for_selector("html:not(.compact)", state="attached")
    assert page.evaluate("""() => ["download", "lock", "protect"].every(id =>
        document.getElementById(id).parentElement.tagName === "NAV") &&
        document.getElementById("langs").parentElement.tagName === "HEADER" """)
    assert page.is_hidden("#menu") and page.is_visible("#download")
    assert not errors, errors
    context.close()


if __name__ == "__main__":
    root = Path(__file__).resolve().parent / "target/site"
    handler = partial(SimpleHTTPRequestHandler, directory=str(root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = launch(pw)
        try:
            run(browser, f"http://127.0.0.1:{server.server_port}/inforno/")
        finally:
            browser.close()
            server.shutdown()
