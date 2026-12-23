# Inforno design decisions

Decisions that apply to the whole project. See [BUILDING.md](BUILDING.md)
for the build and test commands.

## Build and test dependencies

Keep Python out of the Inforno build pipeline. A clean checkout must
support compiling Desktop, building Web and its WASM modules, packaging
the static site and embedding it in the standalone server without a Python
interpreter or Python packages. Use Rust for build logic, alongside the
required toolchains and ordinary system tools.

Keep the existing Python tests and independent RNE fixture generator. CI
may install Python for test steps. Build and packaging steps must work
independently of that test environment and must never depend on running
those scripts.
