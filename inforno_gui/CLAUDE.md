# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Inforno is a desktop application for exploring Large Language Models (LLMs), providing centralized access to models via Ollama (local) and OpenRouter (cloud). Built with Rust, egui framework, and SQLite for data persistence.

## Build & Development Commands

Only release builds are used (`--release`). Never rely on debug configuration (`debug_assertions`, debug-only code paths).

Run everything from the workspace root (`..`) through `make`. The checks live in `cargo xtask check`, and every make target that builds runs them first. `../BUILDING.md` has the full list of targets.

### Build and Run
```bash
make run        # check, then build and run Inforno
make build      # check, then build
make release    # cargo xtask build: build, then sign the vaultorno statements
```

Without make: `cargo run --release -p inforno`. `cargo run` sets `LD_LIBRARY_PATH`, which vaultorno refuses, so such a run only gets API keys set for the session. Saving keys needs a `make release` binary started directly (`target/release/inforno`).

### Command-Line Options
- `--la ru` or `--la en`: interface language (otherwise the saved one)
- `--theme light` or `--theme dark`: overrides the saved theme
- `--folio <path>`: open this Folio instead of the Home Folio. With `--realm <name>`, in that Realm if it lists the Folio. Otherwise `State::build` closes the Realm
- `--read-only`: open that Folio in the reading mode, once (`reading.rs`)
- `--realm <name>`, or the name as the only positional argument: open a Realm and its default Folio. Without either, no Realm opens

A Folio opened on its own (`--folio`, Open, Home) closes the Realm. In a Realm, the Folio menu switches between the Folios listed in its `realm2.yml`. `State::build` closes the Realm for any Folio that isn't listed there with the duty `gui` (`RealmConfig::lists_folio`). The location must match exactly, with no symbolic link on the way. A Folio may be listed in several Realms, but one is the safer habit: what it reads in one Realm stays in its chats

A Realm's powers bind what runs by itself (`autorno`, scripts). The person at the screen may save anywhere in the Realm. A file the duty `gui` may not write is only marked, next to Save (`realm::is_read_only_for`). Prefer such marks to confirmation popups

### Testing
```bash
make test       # every crate's tests, then vaultorno's with all its features
```

One crate: `cargo test --release -p inforno_core -- --nocapture`.

### Cross-compilation for Windows
```bash
make win        # MinGW (x86_64-pc-windows-gnu), then sets the icon with rcedit
make xwin       # MSVC, through cargo-xwin
```

## Architecture Overview

### Core Modules

`inforno_folio/src` (no GUI, files, network or threads; shared with the web app, so it must build for `wasm32-unknown-unknown`):

**`types.rs`**
- The Folio's types: `Chat`, `Talker`, `ChatMsg`, `MsgRole`, `ModelPreset` / `ModelPresets` / `ModelPresetSelection`, `ModelOptions`, `ChatRouter`, `Attachment`, `MyError`
- `ChatMsg::content` is the text adjusted for drawing; `ChatMsg::source()` is the text as written and stored. Editors start from `source()`, and whatever changes a note's text goes through `set_source` (saved) or `set_unsaved` (being typed)

**`db.rs`**
- The Folio: a single-file SQLite database (`.rno`) holding chats, talkers, messages and presets. Works on an open connection; `inforno_core::db` has the paths
- Schema creation and version checks (`prepare_folio`), ids (`new_id`)
- Functions: `mk_chat`, `mk_talker`, `mk_msg`, `add_msg`, `insert_msg_after`, `move_msg`, `remove_msg`, `fetch_chat`, `mod_msg_content_reasoning`, `delete_chat`, exports
- `normalize_code_blocks()`: prepares markdown for egui_commonmark (see Code Block Rendering)

**`parsing.rs`**
- `fenced_blocks()` and `parse_chunks()`: split a message into markdown and fenced code blocks (see Code Block Rendering)

**`search.rs`**
- What counts as a match (`fold`: case and the dots of `ё` don't matter, one char for one), for the search and for the highlighting. Never `LIKE`: it ignores case only for English letters
- `Search`: titles and messages, one result per chat. The results tab carries it on with `step`, a few milliseconds per frame, so a large Folio doesn't block the window. `search_chats` does it all at once
- `SearchScope::Model` leaves note cells out

**`rhai_check.rs`**: telling a Rhai script from a note (`is_likely_rhai`)

`inforno_render/src` (egui; also shared with the web app):

- **`view.rs`**: `ChatView`, an open Folio and everything on screen that shows it: connection, chats, presets, pane tree, caches. `State::view` in the desktop. `changed` has the notes that the file of an encrypted Folio hasn't got yet. While `only_here` is set, because the person can't save, they say "Only here". `set_reading` switches the reading mode, and SQLite refuses to write then. Nothing that changes the Folio or runs a script is drawn while `is_reading`. A place that was forgotten shows an error. **A new button that changes something needs the same check, and a line in `tests/reading.rs`.** Replace the connection only with `replace_conn`, which keeps the mode
- **`host.rs`**: `ChatHost`, what the chat view asks of the app it's in. Anything only the desktop can do (files, Realms, running scripts) goes through it, never into this crate
- **`chat.rs`** and **`chat/`**: a chat pane. `message.rs`: user and assistant frames; `content.rs`: a message body (markdown, math, plain code blocks, Rhai, ABC scores); `cell.rs`: note cells; `table.rs`: markdown tables; `latex.rs`: math to SVG with Typst and MiTeX
- **`chat_tree.rs`**: the chat list as a tree, the same in both apps: which rows are shown (`tree_rows`), folding, the path of a chat, "Move to…" and the remark next to Delete. Each app draws its own rows. Folding is never saved, and opening a chat unfolds the way to it
- **`panes.rs`**: the `egui_tiles` layout and floating panes
- **`search.rs`**: the search field and the results tab, the same in both apps. What's typed is in `ChatView::search_query`, so it goes with the Folio when that is closed or locked
- **`reach.rs`**: which Folios a search looks through (`Reach`), and what it found in each (`FolioSearch`). The open one is searched on its own connection. For the others the app gets an `Errand`, reads them with `Look` and reports with `ChatView::search_answer`. A result in another Folio is left for the app (`take_clicked`), which opens it between `carry_searches` and `go_on`. Never say which Folio was skipped, and never take along what was found in an encrypted one
- **`score.rs`**, **`search_highlight.rs`**, **`split_button.rs`**

**`inforno_folio/src/image.rs`**: a whole Folio as bytes, for everything that is in memory. Rust ends the program if an ordinary copy (`to_vec`) gets no memory, and the text with it. So use `borrow`, which lends the image without a copy, or `encode`, which returns an error. `is_memory` recognizes it, and `view::why` puts it into words. SQLite holds at most `MAX_SIZE` in memory

Neither crate may depend on Realms, FUSE, vaultorno, tokio, ollama-rs or openrouter-rs.

`inforno_core/src` (no egui in it; re-exports `inforno_folio`'s types, `db` and `parsing`):

**`common.rs`**
- `ChatQue`, `ChatStreamEvent`, `FileOp` / `FileOpMsg`: `run_chat_stream_router` sends a query to the backend its preset's `ChatRouter` names. A `Manual` preset sends nothing anywhere
- Conversions to the Ollama and OpenRouter message types (`WireRole`, `WireMessages`); note cells never reach a model

**`db/mod.rs`**: where Folios live on disk, and opening them (`connect_folio_db`, which refuses every `.rni`). `read_folio_db` opens one only for reading: it creates nothing, and refuses a file that SQLite has to repair first (`InterruptedFolio`)

**`db/protected.rs`**: encrypted `.rni` Folios. `Protected::open` decrypts into an in-memory connection; `save` writes complete containers atomically and refuses with `Conflict` if another program replaced the file; `new_code`, `new_recovery` and `apply` replace credentials only once stored. They stay in the same container; only `copy_with_new_keys` makes another one. `save_as` after a conflict takes over new credentials, but never the other list of saves. `known_to` compares a file that was just opened with what the device remembers, and `older` says if it is an older or separate version. Then `save` and `apply` refuse with `Older` until `continue_here`. `watch` notices what others save, `newer` reads it without a code, and `go_on` switches to it if nothing is unsaved (`go_on` in `protect.rs`). The first bytes of a file decide what it is, never its name (`is_collection`). `Identity` is the container ID, which stays, and the locators of the credentials that open the file. Both are readable without any. `Protected::locator` names the credential that was used or replaced last. `role` is what the person may do, `nickname` what they are called. For a reader, `save` and `save_as` refuse with `ReadOnly`. `standing` says what a newer file means for someone with unsaved text. `save_as` refuses with `Ended` or `Coauthors` when it would bring back a member list with someone who was removed, but never because the file is gone or damaged. For the owner, `Ended` is `Damaged`, because nobody can remove them. `inforno_web/RNI.md` has the rules, `inforno_rni/FORMAT_RNI.md` the format

**`db/migrate.rs`**
- Converts older Folios (version 2, and development builds of version 3) to the current format

**`db/cache.rs`**
- Separate cache database for model metadata
- Stores available Ollama and OpenRouter models
- Populated asynchronously at startup

**`openr.rs`**
- OpenRouter API integration using `openrouter-rs` crate
- Streaming chat with abort capability
- Sends a saved key only to the hosts saved with it (`api_keys::check_host`). There are no custom endpoints: `OPENROUTER_API_URLS` is no longer read, and a preset that still names one is refused, never sent to OpenRouter instead
- Model fetching and caching

**`ollama.rs`**
- Ollama API integration using `ollama-rs` crate
- Local model streaming with same interface as OpenRouter
- Assumes Ollama running on default port (http://localhost:11434)

**`realm.rs`, `realm_vfs.rs`, `realm_mount.rs`, `realm_spawn.rs`**
- Realms: their config (`realm2.yml`), duties and powers, path resolution that never leads out of the project (`resolve_filepath`), the FUSE view of a Realm, and running commands inside it

**`scripting.rs`**: Rhai scripts of note cells (`run_rhai`). A script reaches only Realms that list its Folio with the duty it asks for (`realm::folio_may_use`)

**`api_keys.rs`**: API keys in vaultorno (see API Keys)

**`db/versions.rs`**: which versions of encrypted Folios this device has seen, for each file and each container (section 6 of `inforno_rni/FORMAT_RNI.md`). `Memory` is the file `folio_versions.json`. Every state is remembered only once it is stored. The rules themselves are in `inforno_rni/src/seen.rs`, for the Web too

**`device_unlock.rs`**: access codes and recovery keys of encrypted Folios saved on this device (see One-Click Unlock)

**`security_report.rs`**: what on this machine puts saved keys at risk

`inforno_gui/src`:

**`main.rs`**
- Entry point: `api_keys::startup()`, then the Tokio runtime, CLI arguments, the vault, and which Realm and Folio to open
- Configures fonts (Noto Sans Living, Historical and CJK, and Noto Color Emoji, as fallbacks; a `monochrome` family without color emoji)

**`state.rs`**
- `State`: the `ChatView` (`view`), the cache connection, streaming state, and the windows' states
- `MyAppPermanent`: what survives a Folio reload (runtime handle, vault, language)
- `MyApp`: its `eframe::App::ui()` is the frame loop: file operations, stream events, then the panels and panes
- `THEME_COLORS` and its color helpers

**`chat_host.rs`**
- `DesktopHost`: the desktop's `ChatHost`. Code blocks with file, merge and inline-diff buttons, ComfyUI workflows, running Rhai, the editor and merge panes, saving scores

**Panels**: `top_panel.rs`, `side_panel.rs` (chat list), `bottom_panel.rs` (prompt, talkers, `submit_prompt`)

**Windows**: `key_manager.rs`, `model_preset_editor.rs`, `talker_config.rs`, `realm_config.rs`, `workflow_editor.rs` (ComfyUI workflows), `folio_convert.rs`, `security_report.rs`

**`protect.rs`**: encrypted Folios. `State::protection` is `Some` while an `.rni` is unlocked; its connection is in memory, so nothing reaches the file until `tick` (at the end of each frame) or `flush` saves it. `State::reload` flushes first. Opening an encrypted candidate from the Folio menu keeps the current State until validation and a second flush succeed. Explicit Lock still reloads into a blank locked State; `State::unlocked` builds a State around an unlocked connection. Whatever writes the file is a `Work`, one at a time on a thread (`begin`, `collect`): autosave, Save As, Save a Copy and the plain copy. The last three wait in `asked`. Never lock `Protection::folio` on the UI thread while a job runs: `path` and `identity` have copies. Before anything replaces the State, `flush` waits for all of it, and returns an error if a copy that was asked for failed. While `local()` is true, because the person may only read or their access has ended (`Cut`), nothing is saved, and `local_banner` leads to a copy of their own. A reader is in the reading mode, unless they had unsaved text when they became one: then they can go on typing in memory, and `flush` refuses while something would be lost (`unsaved`). `Work::Own` writes a plain copy, and `go_on_in` goes on there with the same tabs and typed text. `stand` applies what a newer file says about the person, `dropping` replaces their changes with the file. The apps say "coauthor", never "member"

**`reading.rs`**: the reading mode: starting and stopping it, the button in the bar and the switch in the Folio menu. For a reader, `tick` starts it as soon as nothing here is their own. It belongs to the file, so `State::reload` keeps it only for the same one, and every way to go on in a copy ends it. What else has to ask `view.is_reading()`: `side_panel.rs`, `bottom_panel.rs`, `talker_config.rs`, `model_preset_editor.rs`, `workflow_editor.rs`, `top_panel.rs` and `chat_host.rs`. `tests.rs` runs the whole app without a window and looks for each of them

**`device_unlock.rs`**: one-click unlock as the unlock dialog and the Folio menu show it (see One-Click Unlock)

**Helpers**: `image_guard.rs` (which local image files may load), `autocomplete.rs`

### Data Flow for Chat Interactions

1. `submit_prompt` (`bottom_panel.rs`) saves the user message (`mk_msg`) and maps it into the chat's talkers (`add_msg`)
2. Each talker that replies gets an empty assistant message, mapped to Omnis and to that talker, and a `ChatQue` with its preset and the messages it sees
3. The query runs on the Tokio runtime; `run_chat_stream_router` routes it to `openr.rs` or `ollama.rs` by its `ChatRouter`
4. Streaming response chunks sent via `mpsc::Sender<ChatStreamEvent>`, with a `wakeup` closure that repaints the GUI
5. `MyApp::ui()` receives the events and updates the streaming buffers and the message in `msg_pool`
6. On `Finished`, content and reasoning are saved with `mod_msg_content_reasoning`

### Talkers

- **Talker 0 ("Omnis")**: Hidden talker containing ALL messages (master history)
- **Talkers 1+**: User-visible talkers with selective message subsets
- Which messages each talker sees is stored in `rno_msg_map`. A message has one position (`pos`) in a chat, the same for every talker of that chat; order is `pos, msg_id`. A talker added later sees only what comes after it
- `Talker::msg_ids` mirrors the map: after adding, moving or removing messages, update it or call `reload_msg_ids`
- A message can be in several chats, with its own place in each. It's deleted only when no talker anywhere has it (`remove_msg`)
- Note cells (`MsgRole::Cell`) are never sent to a model
- Talkers can have independent presets and be muted/hidden
- Maximum 127 talkers per chat (`bottom_panel.rs`); the streaming state flags them in a `u128`
- Chats can sit under other chats (`parent`); deleting a chat deletes the chats under it (`plan_delete_chat` says what would go, for asking first)

### Database Schema

- **Version**: `CURRENT_FOLIO_VERSION = 3`
- **Tables**: `rno_msg`, `rno_chat`, `rno_talker`, `rno_msg_map`, `rno_model_preset`, `rno_schema_version`. Inforno's own tables, triggers and views all start with `rno_`. Anything else in the file belongs to the user and is left alone, even by Clear Folio (`reset_folio_db`)
- **Ids**: from `new_id()`, the creation time in Unix microseconds, always increasing. Nothing uses SQLite's own numbering. None is larger than 2^53 - 1 (`MAX_ID`), so that JSON keeps it exactly. A Folio with a larger one is refused (`FolioIds`)
- **Foreign Keys Enabled**: Cascading deletes maintain referential integrity; a message still mapped to a talker can't be deleted
- **Preset Snapshots**: Embedded in messages/talkers as JSON to preserve exact parameters
- **Timestamps**: `rno_chat.ts_modified` kept current by a trigger
- **Version Checking**: `connect_folio_db` refuses a Folio in another format before writing anything to it (`LegacyFolio`, `OutdatedFolio`, `FolioVersionMismatch`); `migrate::convert_legacy_folio` converts old ones

## Key Implementation Details

### Async Runtime
- `inforno_core::api_keys::startup()` must stay the very first thing in `main()`, before the Tokio runtime or anything else starts a thread. It changes the environment and makes the process non-dumpable (`vaultorno/DESIGN.md` §13), which is why `main()` builds the runtime by hand instead of using `#[tokio::main]`
- Tokio runtime created in `main()` with `_enter` guard kept alive
- Async tasks spawned via `tokio::spawn` using the runtime handle
- Streaming uses `std::sync::mpsc` channels for GUI updates

### Code Block Rendering
- `parse_chunks()` (`inforno_folio/src/parsing.rs`) splits a message into markdown and fenced code blocks. `chat/content.rs` draws the code blocks itself, through `ChatHost::code_block` (on the desktop with file, merge and inline-diff buttons), and Rhai and ABC scores; only the markdown goes to egui_commonmark, its tables through `chat/table.rs`
- Fences are found by `fenced_blocks()`, as in CommonMark: 3 or more backticks or tildes, and a block closes only on a fence of the same character, at least as long as the opening one, with nothing after it. So a block fenced with four backticks shows the triple-backtick blocks inside it as code. Unlike CommonMark, a fence may be indented any amount (LLMs indent them in list items). A block that is never closed (a reply still streaming) is left to egui_commonmark
- Anything else that looks for fences must use `fenced_blocks()`. A regex can't pair a closing fence with its opening one
- `normalize_code_blocks()` (`inforno_folio/src/db.rs`) takes the indentation off each block's own fences (indented, CommonMark draws them as a squeezed box), and pads tables, display math and blockquotes so egui_commonmark renders them as blocks. Fenced blocks and inline code are shielded from those changes. Applied when:
  - Loading messages from database (`fetch_chat`)
  - Creating new messages (`mk_msg`)
  - Saving an edited note (`ChatMsg::set_source`)
- This is stored in DB verbatim; fix applied only at read time. A reply being streamed is drawn from the raw buffer until the chat is loaded again

### API Keys
- Saved in vaultorno's `api_keys` locker through `inforno_core::api_keys` (`vaultorno/DESIGN.md` §15), or set for the session only in the key manager. Never read from environment variables or `.env`.
- The vault is opened once in `main()` (`KeyStore`) and kept in `MyAppPermanent` across sandbox reloads.
- Each saved key carries the hosts it may be sent to. Call `api_keys::check_host` before sending a key anywhere, and never send a saved key to a URL taken from configuration or the environment.
- When vaultorno refuses for reasons about the machine (`vaultorno_client::Error::Unavailable`: `ptrace_scope` too low, or no Yama), Inforno stays strict. It never falls back to `Local` or any weaker store. `vault_notices` in `main.rs` tells the user what to raise and that everything without keys keeps working (`KeysError::platform_reason`).

### One-Click Unlock
- `inforno_core::device_unlock` keeps one record for all Folios in the `folio_unlock` locker (`vaultorno/DESIGN.md` §15). The locker is declared in three places, which tests compare: `dev_statement` in `api_keys.rs`, `MEMBERS` in `xtask/src/main.rs`, and `packaging/inforno/inforno.json`. Never give it to `autorno`
- An entry belongs to a container ID and a locator (section 6 of `inforno_rni/FORMAT_RNI.md`), so versions with different codes each have one. Only what was typed is saved, an access code or a recovery key (`Credential`), and the note under the box says which
- Save only after the credential has opened the Folio, with `Protected::locator` from that moment. For a new one, write the `.rni` first and the record second. The old entry stays for older versions, unless "Keep one-click unlock" was switched off
- `forget` removes all entries of a container, because with an old copy an old code leads to the later versions. `forget_one` is for the list
- Call `find` with the file's `Identity`. It returns only what opens that file, so never try anything else. `OtherVersion` means that there is something for another version, and the dialog asks
- Every call may take long. `inforno_gui/src/device_unlock.rs` runs them on their own threads (`Device::start`), and a saved credential never reaches the UI state
- Offer it only after `check`, which seals and unseals for real without the daemon. An open vault doesn't prove that saving works
- The button that opens a Folio must not take the keyboard focus (`Sense::CLICK`), so a held Enter can't open it after Lock
- `State::build` and `protect::open_candidate` create the same `UnlockPrompt`, so there is one dialog to change
- `SavedList` lists everything that is saved in the key manager (`key_manager.rs`), the only place to forget a single code or key, or a file that is gone
- `News` shows a line at the edge of the window. Prefer it, or a remark beside the button, to a confirmation popup

### Localization
- Uses `rust-i18n` crate with files in `locales/` directories: `inforno_render`'s for the chat view, `inforno_gui`'s for the rest. `set_locale` is for both
- Supported languages: English (default), Russian
- Set via CLI arg `--la ru` or persisted in app storage
- Macro `rust_i18n::t!("key")` for translations

### Theme Handling
- egui native Light/Dark themes
- Global `THEME_COLORS` (`state.rs`) synchronized from egui visuals each frame, in `MyApp::ui()`
- Theme, zoom and the score paper mode are saved in eframe storage; `--theme` overrides the saved theme
- Helper functions: `cloud_color()`, `local_color()`, `text_color()`, etc.
- Cloud services (OpenRouter) render in hyperlink color, local (Ollama) in strong text color

### File Operations
- **Open Folio** (`FileOp::Open`): Load existing `.rno` file
- **Save As** (`FileOp::SaveAs`): save to a new file and continue there
- **Save Copy** (`FileOp::SaveCopy`): save a copy and stay in this Folio
- `size_remark` says beside them that some devices may not open a large Folio (`image::LARGE`)
- Neither changes, moves or removes the old file (`save_folio.rs`). `protected::copy_plain` copies a plain Folio from disk to disk on a thread, through a temporary file beside the new one. Never `fs::rename` (it fails between drives) or `fs::copy` (it empties a file that is copied onto itself)
- `watch.rs`: shows what another window wrote to the same plain Folio (`db::watch::Watch`, `ChatView::reload_changed`, which keeps unsaved text), and a banner when the file was replaced, moved or deleted
- `folios_panel.rs`: the tab "Folios" of the side panel. The folders and recent Folios are in `<data_dir>/folio_list.json` (`db::shelf`), not in eframe's storage, which two windows overwrite. It only lists names: never open a Folio for it, and never mark encrypted ones
- `folio_search.rs`: reads the Folios that a search looks through and that aren't open, on a thread and read-only (`db::shelf::look_into`)
- Names that Inforno makes up come from `inforno_folio::names`, never those a person types
- Also `Clear` (Clear Folio), `Attach` (files for the prompt), `ExportChat` (Markdown), `ExportNotebook` (`.ron`), and `OpenEditor` / `OpenMerge` with their `...Right` variants for the right pane
- `OwnCopy` (`protect.rs`): "Go on in my own copy…", for whoever can't save into the open `.rni`. `is_beside` finds out whether it would go beside the shared file, unencrypted
- `SavePlainCopy` and `SaveEncryptedCopy` (`protect.rs`). With an `.rni` open, `SaveEncryptedCopy` is "Save a copy with new keys". For an unlocked `.rni`, `SaveAs`, `SaveCopy` and `Clear` work on the in-memory Folio instead of the file
- Uses `egui-file-dialog` crate for file dialogs (`state.file_dialog`)
- File ops sent as `FileOpMsg` via channel (`op_tx`) to avoid blocking UI thread

## Common Patterns

### Adding New LLM Parameters
1. Add field to `ModelOptions` in `inforno_folio/src/types.rs`
2. Update preset editor UI: `render_common_options` in `src/model_preset_editor.rs`
3. Apply in the request builders: `build_chat_request` in `inforno_core/src/openr.rs`, `build_options` in `inforno_core/src/ollama.rs`
4. Ensure JSON serialization works, also for presets and snapshots saved before the field existed (test with preset import/export)

### Creating Database Entities
- Use `mk_*` functions, which take an id from `new_id()` and update the struct's `id` field after insertion
- Multi-row operations go through `atomic()`, a savepoint, so they nest inside a caller's transaction
- Call functions in correct order: chat (`mk_chat` saves its talkers too) → messages (`mk_msg`) → map them into talkers (`add_msg`, `insert_msg_after`)

### Streaming Pattern
- Create abort flag: `Arc<AtomicBool>`
- Spawn async task on the runtime handle (`state.perma.rt.spawn`)
- Send chunks via `Sender<ChatStreamEvent>` (`emit_text`), then `Finished` or `Error`
- Check abort flag in loop: `abort_flag.load(Ordering::Relaxed)`
- GUI updates via the `wakeup` closure passed in, which calls `ctx.request_repaint()`

## Dependencies Notes

- **egui / eframe 0.37.0**: Immediate mode GUI framework; **egui_tiles 0.18.0** for the pane layout
- **egui_commonmark 0.26.0**: Markdown rendering with syntax highlighting. Its `fetch` feature, and `egui_extras`' `http`, must never come back: `cargo xtask check` fails the build if either is on (`../BUILDING.md`)
- **rusqlite 0.44.0**: SQLite with bundled library
- **ollama-rs 0.3.4**: Ollama API client with streaming
- **openrouter-rs 0.10.0**: OpenRouter API client
- **tokio 1.52.3**: Async runtime with full features
- **typst 0.14.2 / mitex 0.2.4**: Math rendering (LaTeX to SVG)
- **rhai 1.25.1**: Note cell scripts
- **egui-file-dialog 0.16.0**: File dialogs
- Uses Rust edition 2024, `rust-version = "1.95"` (workspace `Cargo.toml`)
