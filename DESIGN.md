# Inforno design decisions

Decisions that apply to the whole project. See [BUILDING.md](BUILDING.md)
for the build and test commands.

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
