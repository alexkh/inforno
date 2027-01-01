"""Run only via the desktop_ui integration test in a disposable X11 session."""
import os
from pathlib import Path
import subprocess
import sys
import time

binary = Path(os.environ["INFORNO_DESKTOP"]).resolve(strict=True)
folio = Path(sys.argv[1]).resolve(strict=True)
shots = Path(os.environ["SCREENSHOTS"]).resolve()
shots.mkdir(parents=True, exist_ok=True)
code, key, words = sys.stdin.read().splitlines()
home = folio.parent / "home"
home.mkdir(exist_ok=True)
def launch(profile, start=folio.parent, *args):
    env = dict(os.environ, HOME=str(profile), XDG_DATA_HOME=str(profile / "data"),
               XDG_CONFIG_HOME=str(profile / "config"), XDG_CACHE_HOME=str(profile / "cache"),
               XDG_STATE_HOME=str(profile / "state"), LIBGL_ALWAYS_SOFTWARE="1")
    return subprocess.Popen([binary, *(args or ["--folio", folio])], env=env, cwd=start)


def x(*args):
    return subprocess.check_output(["xdotool", *map(str, args)], text=True).strip()


def focused():
    assert app.poll() is None, "desktop exited"
    assert x("getactivewindow", "getwindowpid") == str(app.pid), "unexpected active window"


def click(a, b):
    focused()
    x("mousemove", a, b, "mousedown", 1, "sleep", "0.15", "mouseup", 1)
    time.sleep(0.4)


def shot(name):
    focused()
    subprocess.run(["import", "-window", "root", str(shots / (name + ".png"))], check=True)


def enter(text):
    focused()
    subprocess.run(["xdotool", "type", "--delay", "25", "--file", "-"],
                   text=True, input=text, check=True)
    time.sleep(0.25)
    x("key", "Return")
    time.sleep(1.2)


def activate(process):
    for _ in range(100):
        if process.poll() is not None:
            raise RuntimeError("desktop startup failed")
        found = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid", str(process.pid)],
                               capture_output=True, text=True)
        if found.returncode == 0:
            x("windowactivate", "--sync", found.stdout.splitlines()[-1])
            time.sleep(1)
            focused()
            return
        time.sleep(0.2)
    raise TimeoutError("desktop window not found")


def region(a, b, width, height):
    focused()
    return subprocess.check_output(["import", "-window", "root", "-crop", f"{width}x{height}+{a}+{b}", "rgb:-"])


def note(text, y):
    """Adds a note through the field at this height, and waits for the autosave."""
    before = folio.read_bytes()
    click(340, y)
    x("type", "--delay", 35, text)
    time.sleep(0.4)
    click(68, 282)
    for _ in range(60):
        if folio.read_bytes() != before:
            time.sleep(0.8)
            return
        time.sleep(0.2)
    raise AssertionError("not saved, so the Folio isn't open: " + text)


def lock():
    click(60, 35)
    click(77, 202)
    time.sleep(1)


def new_keys():
    """Save a copy with new keys, and open it with the code it was given."""
    banner = (5, 48, 440, 18)  # "… is encrypted and locked"
    locked = region(*banner)
    enter(code)
    note("Before", 513)
    old = folio.read_bytes()
    click(60, 35)
    shot("31-menu")
    click(80, 271)
    time.sleep(1)
    shot("32-name")
    x("key", "Return")  # the suggested name
    time.sleep(2)
    shot("33-keys")
    click(201, 281)  # Copy access code. It stays inside the app.
    click(149, 497)  # stored
    click(239, 528)
    time.sleep(1)
    shot("34-done")
    click(188, 365)  # OK
    copy = folio.with_name("Notebook_new.rni")
    before = copy.read_bytes()
    click(340, 171)
    x("type", "--delay", 35, "After")
    time.sleep(0.4)
    click(68, 282)
    time.sleep(4)
    assert copy.read_bytes() != before, "the copy isn't the open Folio"
    assert folio.read_bytes() == old, "the old file changed"
    lock()
    assert region(*banner) != locked, "the banner names the copy"
    locked = region(*banner)
    enter(code)  # the old code
    shot("35-old-code")
    assert region(*banner) == locked, "the old code opens the copy"
    enter(key)
    assert region(*banner) == locked, "the old recovery key opens the copy"
    x("key", "ctrl+v")
    time.sleep(0.4)
    x("key", "Return")
    time.sleep(1.5)
    assert region(*banner) != locked, "the new code doesn't open the copy"
    shot("36-new-code")
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


def chat_tree():
    """Make, fold, move and delete sub-chats in an encrypted Folio."""
    chats = (5, 316, 210, 200)
    new, move, delete = 50, 73, 160  # in the menu, below the row

    def menu(row, depth, action):
        y = 325 + 23 * row
        x("mousemove", 120, y)
        time.sleep(0.3)
        click(45 + 12 * depth, y)
        click(80 + 12 * depth, y + action)

    enter(code)
    folded = region(*chats)
    # Without sub-chats there are no triangles, so the menu is further left.
    menu(0, -2, new)
    shot("51-new-under")
    note("Under it", 513)
    menu(1, 1, new)
    note("Deeper", 513)
    shot("52-three-levels")
    lock()
    shot("53-locked")
    enter(code)
    shot("54-folded")
    assert region(*chats) != folded, "the triangle is missing"
    click(19, 325)
    click(31, 348)
    shot("55-unfolded")
    before = folio.read_bytes()
    menu(2, 2, move)
    shot("56-move")
    click(300, 310)  # Top level
    time.sleep(2)
    assert folio.read_bytes() != before, "the move wasn't saved"
    shot("57-moved")
    # The oldest chat goes, with the one below it and their tabs.
    before = folio.read_bytes()
    menu(1, 0, delete)
    shot("58-delete")
    click(152, 453)
    time.sleep(2)
    assert folio.read_bytes() != before, "nothing was deleted"
    shot("59-deleted")
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


def saved_list():
    """Forget a Folio in the API Keys window, after its file was moved away."""
    banner = (5, 48, 440, 18)
    locked = region(*banner)
    x("type", "--delay", 25, code)
    click(198, 367)  # the box
    x("key", "Return")
    time.sleep(1.5)
    assert region(*banner) != locked
    lock()
    away = folio.with_name("away")
    folio.rename(away)
    click(216, 31)  # API Keys
    time.sleep(1.5)
    shot("41-list")
    click(328, 546)  # Forget
    click(328, 585)  # or here, under the daemon's notice about the statement
    time.sleep(1.5)
    shot("42-forgotten")
    click(499, 217)  # close the window
    away.rename(folio)
    # Lock looks at the record again: it must be gone, not only the line.
    click(200, 330)
    enter(key)
    assert region(*banner) != locked
    lock()
    shot("43-no-button")
    click(200, 282)
    time.sleep(1.5)
    assert region(*banner) == locked, "the button still works"
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


def one_click():
    """Needs a store that works: vaultorno, or systemd-creds --user."""
    banner = (5, 48, 440, 18)  # "… is encrypted and locked"
    locked = region(*banner)
    shot("21-locked")
    x("type", "--delay", 25, code)
    click(198, 367)  # the box
    shot("22-box")
    x("key", "Return")
    time.sleep(1.5)
    note("Typed", 513)
    older = folio.read_bytes()
    lock()
    shot("23-button")
    assert region(*banner) == locked
    x("keydown", "Return")
    time.sleep(1.5)
    x("keyup", "Return")
    time.sleep(1)
    assert region(*banner) == locked, "a held Enter must not open the Folio"
    click(200, 282)
    time.sleep(1)
    note("One click", 171)
    click(60, 35)
    click(80, 225)  # New access code
    time.sleep(2)
    shot("24-new-code")
    click(156, 388)  # stored. "Keep one-click unlock" is ticked already.
    click(245, 442)
    click(254, 346)
    lock()
    # An older version in its place still has the old code, and that is saved too.
    newer = folio.read_bytes()
    folio.write_bytes(older)
    click(200, 282)
    time.sleep(1)
    assert region(*banner) != locked
    shot("24-older-version")
    lock()
    folio.write_bytes(newer)
    click(200, 282)
    time.sleep(1)
    note("One click, new code", 249)
    # Forget works while saving fails.
    folio.parent.chmod(0o500)
    before = folio.read_bytes()
    click(340, 327)
    x("type", "--delay", 35, "Forgotten")
    time.sleep(0.4)
    click(68, 282)
    time.sleep(4)
    assert folio.read_bytes() == before
    click(60, 35)
    shot("25-forget")
    click(80, 316)
    time.sleep(1)
    shot("26-forgotten")
    folio.parent.chmod(0o700)
    for _ in range(80):
        if folio.read_bytes() != before:
            break
        time.sleep(0.2)
    time.sleep(6)  # until the news is gone
    lock()
    shot("27-asks-again")
    click(200, 282)
    time.sleep(1.5)
    assert region(*banner) == locked, "the button still works"
    click(200, 320)  # the field
    enter(key)
    assert region(*banner) != locked
    shot("28-recovered")
    # Only the older version's code is saved now, so the newer one asks.
    lock()
    newer = folio.read_bytes()
    folio.write_bytes(older)
    x("type", "--delay", 25, code)
    click(198, 367)  # the box
    x("key", "Return")
    time.sleep(1.5)
    assert region(*banner) != locked
    lock()
    folio.write_bytes(newer)
    click(200, 282)
    time.sleep(1.5)
    assert region(*banner) == locked
    shot("29-another-version")
    # A recovery key is saved like a code, and the note says so.
    x("type", "--delay", 25, key)
    click(198, 386)  # the box
    shot("30-recovery-key")
    x("key", "Return")
    time.sleep(1.5)
    assert region(*banner) != locked
    lock()
    shot("31-button")
    click(200, 282)
    time.sleep(1.5)
    assert region(*banner) != locked, "the saved recovery key doesn't open it"
    click(60, 35)
    click(80, 316)  # Forget, for every version
    time.sleep(1)
    lock()
    shot("32-asks-again")
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


def versions():
    """An older version in place of the file: a remark, and nothing is saved
    until someone continues from it."""
    enter(code)
    note("First", 513)
    older = folio.read_bytes()
    note("Second", 171)
    lock()
    folio.write_bytes(older)
    enter(code)
    shot("a1-older")
    click(340, 220)
    x("type", "--delay", 35, "In the older one")
    time.sleep(0.4)
    click(68, 330)
    time.sleep(4)
    assert folio.read_bytes() == older, "it was saved without asking"
    x("key", "alt+F4")
    time.sleep(1)
    shot("a2-close")
    assert app.poll() is None
    click(230, 360)  # Keep editing
    time.sleep(0.5)
    shot("a3-still-open")
    click(640, 60)  # Continue from this version
    for _ in range(60):
        if folio.read_bytes() != older:
            break
        time.sleep(0.2)
    assert folio.read_bytes() != older, "it doesn't go on"
    time.sleep(1)
    shot("a4-goes-on")
    lock()
    enter(code)
    shot("a5-like-any-other")
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


def roles():
    """A reader, then an editor, while the owner changes their role and removes them.

    `code` is the one of boris, an editor, and `key` the one of vera, a reader. The
    test itself is the owner.
    """
    global app
    OK, KEEP, OWN, GO, CLOSE, HERE = (254, 376), (224, 346), (176, 77), (535, 57), (445, 77), (352, 365)

    def owner(what):
        ask = folio.with_name("ask")
        ask.write_text(what + "\n")
        for _ in range(200):
            if not ask.exists():
                return folio.read_bytes()
            time.sleep(0.05)
        raise AssertionError("the owner doesn't answer: " + what)

    def write(text, y):
        click(400, y)
        x("type", "--delay", 35, text)
        time.sleep(0.4)
        click(120, 500)  # Leave the draft editor to commit the note.

    def saved(before):
        for _ in range(60):
            if folio.read_bytes() != before:
                time.sleep(0.8)
                return
            time.sleep(0.2)
        raise AssertionError("not saved")

    strip = (5, 48, 440, 18)
    enter(key)
    shot("b01-reader")
    click(60, 35)
    shot("b02-menu")
    x("key", "Escape")
    x("mousemove", 400, 197)
    time.sleep(1)
    first, page = folio.read_bytes(), region(230, 180, 500, 200)
    click(400, 197)  # where the field for a new note would be
    x("type", "--delay", 35, "Nobody sees this")
    x("key", "ctrl+s")
    time.sleep(4)
    shot("b03-nothing-typed")
    assert folio.read_bytes() == first, "a reader has saved"
    assert region(230, 180, 500, 200) == page, "a reader has typed"
    owner("save Owner two")
    time.sleep(3)
    shot("b04-newer")
    assert region(230, 180, 500, 200) != page, "she doesn't see what the owner saves"

    # Someone puts an older version back. She keeps the newer one on the screen.
    second, open_ = folio.read_bytes(), region(*strip)
    folio.write_bytes(first)
    time.sleep(3)
    shot("b05-an-older-file")
    assert region(*strip) != open_, "nothing says so"
    folio.write_bytes(second)
    time.sleep(3)
    assert region(*strip) == open_, "it doesn't go on"

    # To change something, she goes on in her own copy.
    click(86, 57)  # Go on in my own copy…
    time.sleep(1)
    shot("b06-own-name")
    x("key", "Return")  # the suggested name and folder
    time.sleep(2)
    shot("b07-own-copy")
    assert (home / "data/inforno/folios/Notebook_vera.rno").exists(), "there is no copy"
    write("Only in Vera's copy", 249)
    time.sleep(1)
    shot("b08-own-copy-changed")
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0
    assert folio.read_bytes() == second, "the shared file has changed"

    # She may edit from now on, without unlocking again, but only after a click.
    app = launch(home / "vera")
    activate(app)
    enter(key)
    before = owner("role vera editor")
    time.sleep(3)
    shot("b09-editor")
    click(138, 33)  # Only for reading ✏
    write("Vera may edit", 249)
    saved(before)
    # And not any more, while something is unsaved. She can go on typing.
    write("Typed too late", 327)
    time.sleep(0.3)
    before = owner("role vera reader")
    time.sleep(5)
    shot("b10-reader-again")
    write("And more", 453)
    time.sleep(4)
    shot("b10-more")
    assert folio.read_bytes() == before, "a reader has saved"
    page = region(230, 130, 500, 300)
    click(60, 35)
    click(77, 178)  # Lock
    time.sleep(1)
    shot("b11-lock")
    click(*OK)
    x("key", "alt+F4")
    time.sleep(1)
    shot("b11-close")
    assert app.poll() is None
    click(*KEEP)
    x("mousemove", 600, 520)
    time.sleep(0.5)
    assert region(230, 130, 500, 300) == page, "the text is gone"
    click(*OWN)  # Save an encrypted copy of your own…
    time.sleep(1)
    x("key", "Return")  # the suggested name
    time.sleep(2)
    shot("b12-own-encrypted")
    click(149, 497)  # stored
    click(239, 528)
    time.sleep(1)
    shot("b12-own-encrypted-is-open")
    assert folio.read_bytes() == before
    assert folio.with_name("Notebook_new.rni").exists(), "there is no copy"
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0

    # The longer texts, in Russian
    app = launch(home / "ru", folio.parent, "--la", "ru", "--folio", folio)
    activate(app)
    enter(key)
    shot("b13-ru")
    click(60, 35)
    shot("b13-ru-menu")
    app.terminate()
    app.wait(timeout=15)
    assert folio.read_bytes() == before

    app = launch(home / "boris")
    activate(app)
    enter(code)
    write("Boris in time", 327)
    saved(before)
    his, open_ = folio.read_bytes(), region(*strip)
    removed = owner("remove boris")
    time.sleep(3)
    shot("b14-ended")
    assert region(*strip) != open_, "nothing says that his access has ended"
    # Anyone with the folder can make a file that looks like this. With the one from
    # before, everything goes on.
    folio.write_bytes(his)
    time.sleep(3)
    assert region(*strip) == open_, "it doesn't go on"
    folio.write_bytes(removed)
    time.sleep(3)
    assert region(*strip) != open_
    x("key", "alt+F4")
    time.sleep(1)
    shot("b14-close")
    click(*KEEP)
    click(*CLOSE)  # Close without a copy
    time.sleep(1)
    locked = region(*strip)
    enter(code)
    shot("b15-no-coauthor-any-more")
    assert region(*strip) == locked, "it opens for someone who was removed"

    owner("add boris")
    enter(code)
    assert region(*strip) != locked
    write("Boris too late", 405)
    time.sleep(0.3)
    before = owner("remove boris")
    time.sleep(5)
    shot("b16-ended-with-unsaved-text")
    click(*GO)  # Go on in my own copy…
    time.sleep(1)
    # Beside the shared file, which he trusts. Inforno says something first.
    x("key", "ctrl+a")
    x("type", "--delay", 35, str(folio.with_name("boris.rno")))
    time.sleep(0.4)
    x("key", "Return")
    time.sleep(1.5)
    shot("b17-beside")
    assert not folio.with_name("boris.rno").exists(), "saved without a word"
    click(*HERE)  # Save it here
    time.sleep(2)
    shot("b18-goes-on")
    write("Boris goes on", 483)
    time.sleep(1)
    assert folio.read_bytes() == before, "someone who was removed has saved"
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0, "everything is in the copy, so nothing is left to ask"


def save_as():
    """A plain Folio: Save As and Save a Copy to another drive, and mistakes.

    The save dialog opens in the folder the app was started in.
    """
    other = Path(sys.argv[3]).resolve(strict=True)

    def write(text, y):
        click(400, y)
        x("type", "--delay", 35, text)
        time.sleep(0.4)
        click(500, 400)  # Leave the draft editor to commit the note.
        time.sleep(1)

    def save(entry, name):
        click(60, 35)
        time.sleep(0.4)
        click(110, entry)
        time.sleep(1)
        if name:  # otherwise the suggested one
            x("key", "ctrl+a")
            x("type", "--delay", 35, name)
        time.sleep(0.4)
        click(616, 387)
        time.sleep(1.5)

    as_, copy = 147, 170  # in the Folio menu
    write("One", 511)
    save(copy, "copy.rno")
    shot("61-copied")
    save(as_, "next")  # the ending is added
    shot("62-next")
    write("Two", 171)
    shot("63-two")
    # Without its ending the dialog doesn't see that the file exists.
    save(copy, "copy")
    shot("64-exists")
    click(254, 369)  # OK
    # Onto itself, after "Overwrite"
    before = (other / "next.rno").read_bytes()
    save(copy, "next.rno")
    click(398, 201)
    time.sleep(1.5)
    shot("65-itself")
    assert (other / "next.rno").read_bytes() == before, "the open Folio was changed"
    click(254, 369)  # OK
    write("Three", 249)
    # A folder that can't be written to
    other.chmod(0o500)
    save(as_, "denied.rno")
    other.chmod(0o700)
    shot("66-denied")
    click(254, 384)  # OK, lower in this longer message
    write("Four", 327)
    shot("67-four")
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


def copies():
    """Copies of a large encrypted Folio, which take a while. Someone goes on typing,
    locks and closes the window before they are done, and nothing is lost."""
    # In the Folio menu. The remark that this Folio is large moves what is below it.
    as_, copy, locks, plain = 147, 170, 219, 311
    away = (500, 545)

    def ask(entry, name):
        click(60, 35)
        click(110, entry)
        if entry == plain:
            shot("c0-plain")
            click(331, 365)  # Choose where to save…
        time.sleep(0.8)
        x("key", "ctrl+a")
        x("type", "--delay", 20, name)
        time.sleep(0.3)
        click(616, 387)

    def write(text, y):
        click(400, y)
        x("type", "--delay", 20, text)
        time.sleep(0.2)
        click(*away)

    def there(name):
        return folio.with_name(name).exists()

    enter(code)
    time.sleep(4)
    note("One", 513)
    old = folio.read_bytes()
    ask(as_, "next.rni")
    write("Two", 171)
    assert not there("next.rni"), "the copy was done before anyone could type"
    shot("c1-typed-meanwhile")
    time.sleep(12)
    assert folio.read_bytes() == old, "the old file was changed"
    shot("c2-next")
    # With what was typed meanwhile, although nothing was changed since.
    folio.with_name("then.rni").write_bytes(folio.with_name("next.rni").read_bytes())
    # Not saved yet, so it goes into the open file first. Lock waits for both.
    write("Three", 249)
    ask(copy, "copy.rni")
    assert not there("copy.rni")
    click(60, 35)
    click(77, locks)
    time.sleep(12)
    assert there("copy.rni")
    shot("c3-locked")
    enter(code)
    time.sleep(4)
    # Two at once
    write("Four", 327)
    ask(plain, "plain.rno")
    ask(as_, "last.rni")
    assert not there("last.rni")
    time.sleep(15)
    shot("c4-last")
    click(195, 350)  # OK, below the remark that the plain copy is saved
    shot("c5-ok")
    # Everything is saved, and the window closes while a copy is written.
    ask(copy, "final.rni")
    x("key", "alt+F4")
    assert not there("final.rni")
    assert app.wait(timeout=60) == 0


def two_windows():
    """Two windows on one plain Folio, then a file that a sync replaces."""
    global app
    first = app

    def write(text, y):
        click(400, y)
        x("type", "--delay", 35, text)
        time.sleep(0.4)
        click(500, 400)  # Leave the draft editor to commit the note.

    second = launch(home)
    try:
        app = second
        activate(second)
        app = first
        activate(first)
        write("One", 511)
        time.sleep(2.5)  # nobody touches the second window meanwhile
        app = second
        activate(second)
        shot("71-second-sees-the-chat")
        click(100, 325)
        write("Two", 171)
        time.sleep(2.5)
        app = first
        activate(first)
        shot("72-first-sees-the-note")
        write("Three", 249)
        time.sleep(2.5)
        app = second
        activate(second)
        shot("73-second-sees-three")
        x("key", "alt+F4")
        assert second.wait(timeout=15) == 0
    finally:
        if second.poll() is None:
            second.terminate()
            second.wait(timeout=5)
    app = first
    activate(first)
    other = folio.with_name("synced")
    other.write_bytes(folio.read_bytes())
    os.replace(other, folio)
    time.sleep(3.5)
    shot("74-replaced")
    click(60, 35)
    time.sleep(0.4)
    click(110, 147)  # Save As
    time.sleep(1)
    shot("75-suggested")
    x("key", "Return")
    time.sleep(2)
    shot("76-saved")
    write("Four", 327)
    time.sleep(1)
    (folio.with_name("notebook_2.rno")).rename(folio.with_name("moved.rno"))
    time.sleep(3.5)
    shot("77-gone")
    x("key", "alt+F4")
    assert first.wait(timeout=15) == 0


def folios():
    """The tab "Folios": plain, encrypted and damaged ones, a new one, a second
    window, folders that come and go, and a Realm.

    `folio` was opened from elsewhere. In the list are Inforno's own folder, still
    empty, `shelf` with Broken, First draft and Secret plans, and `gone`.
    """
    global app
    first = app
    shelf = folio.with_name("shelf")

    def write(text, y=511):
        click(400, y)
        x("type", "--delay", 35, text)
        time.sleep(0.4)
        click(500, 400)  # Leave the draft editor to commit the note.
        time.sleep(1)

    def to_list(name, down=0):
        click(90, 261 + down)
        time.sleep(1.5)
        shot(name)

    def other_window():
        """The window of the Inforno that this one has started."""
        for _ in range(50):
            for window in x("search", "--onlyvisible", "--name", "^inforno$").split():
                pid = int(x("getwindowpid", window))
                if pid != app.pid:
                    x("windowactivate", "--sync", window)
                    time.sleep(3)
                    return type("Window", (), {"pid": pid, "poll": lambda self: None})()
            time.sleep(0.2)
        raise AssertionError("no second window")

    own, broken, draft, secret = 356, 406, 429, 452
    to_list("81-list")
    click(80, draft)
    time.sleep(1.5)
    shot("82-draft-shows-its-chats")
    write("In the draft")
    click(370, 555)
    x("type", "--delay", 35, "An unsent prompt")
    to_list("83-draft-is-selected")
    click(80, secret)
    time.sleep(1)
    shot("84-asks-for-the-code")
    enter(code)
    shot("85-the-prompt-came-along")
    write("In the secret")
    time.sleep(3)
    to_list("86-secret-is-selected")
    click(80, broken)
    time.sleep(1.5)
    shot("87-broken")
    red = 24  # the line that says why no Folio is open
    to_list("88-list-without-an-open-folio", red)
    click(50, 284 + red)  # New Folio
    x("type", "--delay", 35, "My Plans")
    x("key", "Return")
    time.sleep(1.5)
    write("In the plans")
    to_list("89-new-folio")
    click(80, draft)
    time.sleep(1.5)
    to_list("90-back-in-the-draft")
    x("mousemove", 100, own)
    time.sleep(0.3)
    click(192, own)  # ➡
    app = other_window()
    shot("91-second-window")
    write("From a second window", 171)
    x("key", "alt+F4")
    time.sleep(1)
    app = first
    activate(first)
    shelf.rename(shelf.with_name("aside"))
    time.sleep(7)
    shot("92-the-folder-is-gone")
    shelf.with_name("aside").rename(shelf)
    time.sleep(7)
    click(192, 479)  # the menu of `gone`
    time.sleep(0.4)
    shot("93-menu")
    click(250, 557)  # Remove from this list
    time.sleep(1)
    shot("94-back-and-removed")
    x("key", "alt+F4")
    assert first.wait(timeout=15) == 0

    app = launch(home, folio.parent, "--realm=work")
    try:
        activate(app)
        to_list("95-realm")
        click(80, 330)  # plans
        time.sleep(1.5)
        write("In the Realm", 249)
        to_list("96-realm-plans")
        x("mousemove", 100, 307)
        time.sleep(0.3)
        click(192, 307)
        started, app = app, other_window()
        shot("97-realm-second-window")
        args = Path(f"/proc/{app.pid}/cmdline").read_text().split("\0")
        assert args[1:3] == ["--realm=work", f"--folio={shelf / 'first_draft.rno'}"], args
        x("key", "alt+F4")
        time.sleep(1)
        app = started
        activate(app)
        x("key", "alt+F4")
        assert app.wait(timeout=15) == 0
    finally:
        os.system(f"pkill -x -U {os.getuid()} inforno")


def folio_search():
    """The Folios to search are chosen beside the search field. A result opens
    its Folio, and the results stay.

    In the list are `shelf`, with Broken, Secret, Travel plans and Work, and
    `folio` itself.
    """
    def write(text, a=400, y=171):
        click(a, y)
        x("type", "--delay", 35, text)
        time.sleep(0.4)
        click(600, 450)  # Leave the draft editor to commit the note.
        time.sleep(1)

    def everywhere(name):
        click(193, 284)
        time.sleep(1)
        shot(name + "-menu")
        click(195, 335)  # All
        shot(name + "-all")
        click(600, 450)
        click(70, 284)
        enter("needle")
        shot(name + "-results")

    everywhere("a1")
    click(254, 258)  # Riga, in Travel plans
    time.sleep(1.5)
    shot("a2-another-folio")
    write("From the results")
    click(300, 65)  # the results
    x("mousemove", 254, 341)
    time.sleep(0.4)
    shot("a3-results-are-still-there")
    click(278, 341)  # ➡ of Tasks, in Work
    time.sleep(1.5)
    shot("a4-beside-the-results")
    write("On the right", 600)
    click(254, 157)  # Here, in the first Folio
    time.sleep(1.5)
    shot("a5-back")
    write("Back here")

    # From an encrypted one. What was found there stays there.
    click(90, 261)
    time.sleep(1.5)
    shot("a6-list")
    click(80, 429)
    time.sleep(1)
    enter(code)
    shot("a7-secret")
    everywhere("a8")
    click(254, 258)
    time.sleep(1.5)
    click(300, 65)
    shot("a9-nothing-from-the-secret-one")
    click(400, 65)
    write("From the secret one", y=245)
    x("key", "alt+F4")
    assert app.wait(timeout=15) == 0


assert x("getdisplaygeometry") == "800 600", "use a dedicated 800x600 Xvfb display"
steps = {"one-click": one_click, "new-keys": new_keys, "saved-list": saved_list,
         "chat-tree": chat_tree, "save-as": save_as, "copies": copies, "two-windows": two_windows, "folios": folios,
         "folio-search": folio_search, "versions": versions, "roles": roles}.get(sys.argv[2])
if steps:
    with launch(home, sys.argv[3] if sys.argv[2] == "save-as" else folio.parent) as app:
        try:
            activate(app)
            time.sleep(1)
            steps()
        finally:
            folio.parent.chmod(0o700)
            if app.poll() is None:
                app.terminate()
    sys.exit()
other = None
with launch(home) as first:
    app = first
    try:
        activate(first)
        shot("01-locked")
        enter("AAAAAAAAAAAAAA")
        shot("02-invalid")
        enter(code.lower())
        shot("03-open")
        other = launch(home / "other")
        app = other
        activate(app)
        enter(key.upper())
        shot("03-second-instance")
        app = first
        activate(first)
        before = folio.read_bytes()
        click(340, 513)
        x("type", "--delay", 35, "Saved in the desktop Folio")
        time.sleep(0.4)
        click(68, 282)  # Leave the draft editor to commit the note.
        for _ in range(60):
            if folio.read_bytes() != before:
                break
            time.sleep(0.2)
        assert folio.read_bytes() != before, "desktop autosave did not publish"
        time.sleep(0.8)
        shot("04-autosaved")
        older = folio.read_bytes()
        click(60, 35)
        click(80, 115)
        click(240, 160)
        click(601, 389)
        enter(code)
        shot("05-newer-rejected")
        click(220, 395)
        click(60, 35)
        click(77, 202)
        shot("06-locked-again")
        enter(" ".join(w[:4] for w in words.split()).upper())
        shot("07-recovered")
        before = folio.read_bytes()
        folio.parent.chmod(0o500)
        click(335, 171)
        x("type", "--delay", 35, "Recovered after retry")
        time.sleep(0.4)
        click(68, 282)  # Leave the draft editor to commit the note.
        time.sleep(4)
        assert folio.read_bytes() == before
        shot("08-save-failed")
        x("key", "alt+F4")
        time.sleep(1.5)
        shot("09-close-guard")
        folio.parent.chmod(0o700)
        click(306, 360)  # Try again
        assert first.wait(timeout=15) == 0
        assert folio.read_bytes() != before
        app = other
        activate(other)
        time.sleep(1.5)
        shot("10-went-on")  # with both notes, and without a code
        # An older version isn't a later one, so it doesn't go on with that.
        newer = folio.read_bytes()
        folio.write_bytes(older)
        before = older
        time.sleep(2.5)
        shot("10-older-in-place")
        click(340, 249)
        x("type", "--delay", 35, "Concurrent edit")
        time.sleep(0.4)
        click(68, 282)
        time.sleep(4)
        assert folio.read_bytes() == before
        shot("10-conflict")
        x("key", "alt+F4")
        time.sleep(1)
        shot("11-conflict-close")
        click(310, 360)  # Retry must re-check the stamp and return to the conflict.
        time.sleep(1.5)
        shot("12-conflict-retry")
        click(405, 360)
        shot("13-save-as")
        x("key", "ctrl+a")  # the suggested name
        enter("Separate.rni")
        assert folio.with_name("Separate.rni").is_file()
        assert folio.read_bytes() == before
        folio.write_bytes(newer)
        shot("14-separate")
        x("key", "alt+F4")
        assert other.wait(timeout=15) == 0
    finally:
        folio.parent.chmod(0o700)
        for process in (first, other):
            if process and process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
