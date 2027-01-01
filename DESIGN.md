# Inforno design decisions

Decisions that apply to the whole project. See [BUILDING.md](BUILDING.md)
for the build and test commands.

## What encryption is for

An encrypted `.rni` is for **remote storage and for working together**:

1. **Third-party servers never get the plain text.** Google Drive, Dropbox and others
   store only what they can't read.
2. **It shows who wrote what.** Each coauthor has a key of their own, and each save is
   signed. That is proof between coauthors, not against the owner, who makes all the
   codes ([section 2](inforno_rni/FORMAT_RNI.md#2-what-it-protects-and-what-it-cant) of
   the format).

**For a Folio that stays on your own disk, an ordinary `.rno` is best.** An open `.rni` is
decrypted in memory as a whole. That needs much more memory, and it doesn't make the
computer any safer: Inforno can't prevent swap, an emulator, another program of the same
user or traces of deleted files on an SSD, and often can't even notice them. A closed
`.rni` on a lost drive is still unreadable, but that is a side effect and not a promise.

What follows from it:

- Decrypted text may be on the user's own disk, as an ordinary `.rno`, when the person asks
  for it.
- **Inforno never puts it into a synced folder without saying so.** It can't know which
  folders are synced. So it says so beside the button, and once more before it saves beside
  the shared file.
- On a public computer, someone may want nothing left behind. The reading mode without a
  copy serves that well enough, without a promise.
- **Every copy is complete.** As in git, each copy of a Folio is a whole Folio that works
  by itself. Nobody needs a server or the original to go on.

## Build and test dependencies

Keep Python out of the Inforno build pipeline. A clean checkout must
support compiling Desktop, building Web and its WASM modules, packaging
the static site and embedding it in the standalone server without a Python
interpreter or Python packages. Use Rust for build logic, alongside the
required toolchains and ordinary system tools.

Keep the existing Python tests and independent RNI fixture generator. CI
may install Python for test steps. Build and packaging steps must work
independently of that test environment and must never depend on running
those scripts.

## Ids

**No id is larger than 9,007,199,254,740,991 (2^53 - 1).** Then every id can go
through JSON and back without being changed. JavaScript and many JSON readers keep
numbers as 64-bit floating point, which is exact only up to there. SQLite itself
would allow more.

This holds for every chat, message, talker and model preset in a Folio, and for
any table with ids that is added later, also in a collection.

- **New ids** are the current time in microseconds, or the highest id so far plus 1 if
  that is larger (`new_id` in `inforno_folio/src/db.rs`). The time reaches the limit in
  about the year 2255.
- **Opening:** a Folio with a larger id is refused as damaged, on Desktop and on the Web, and
  the file stays as it is.
- **Going on from a file:** an id above 9,000,000,000,000,000 is allowed, but it is no
  real time. New ids don't continue from it, or they could pass the limit.
- **Converting an old Folio:** its new ids are made from the stored times. A time that is
  too late for an id counts as missing.
