# Inforno roadmap

Stage 3 is the baseline. The web app edits ordinary SQLite `.rno` Folios,
autosaves in IndexedDB and supports local import and download. These copies
are plaintext. No cloud provider, hardware unlock or extension is required.

## Done so far, and stage 4

1. **Stage 4.** Build a release-only static site for a privately managed VPS.
   Test at the origin root and under a directory. Keep deployment manual
   until approved. See [the deployment guide](BUILDING.md#vps-deployment).
2. **Stage 4.0.1.** The [standalone server](inforno_server/README.md) embeds
   the site and supports configurable ports, offline hosting and automatic
   HTTPS. Validate public certificate issuance and renewal before rollout.
3. **Stage 4.1.** `.rne`, the first encrypted format, had a shared codec
   and native and browser tests. The SQLite schema stays the same inside an
   encrypted file.
4. **Stage 4.2.** [Encrypted Folios](inforno_web/RNI.md) are opt-in.
   Plain `.rno` stays the default, including the Home Folio. Open, edit,
   autosave, lock and download encrypted Folios on web and desktop with a
   generated access code and an offline recovery key. Load encryption in
   the browser only when needed. Verify both directions on real desktop
   fixtures. Require explicit consent for plaintext export.
   **Stage 4.2.4** adds [repeatable release checks](BUILDING.md#stage-424-interoperability-tests)
   for Chromium and Firefox, desktop credential changes, custom SQLite
   objects, concurrent writers, interrupted saves and recovery. Keep
   visual desktop review and power-loss testing separate.
   **Stage 4.2.5** prepares a tester preview. Notes in the credentials
   dialog and on the locked screen say that keys alone cannot restore a
   lost Folio and that a download is a separate copy. Small screens get a
   menu button that opens all controls as one scrollable list.
5. **Stage 4.3.** [Optional desktop device unlock](inforno_web/RNI.md#unlock-with-one-click-on-this-device)
   opens a chosen encrypted Folio with one click. It works with the Vaultorno
   daemon, and with a plain warning without it on Linux and Windows. "Save a
   copy with new keys" replaces every key after a device was lost. The access
   code and the recovery key always work without either.

Stages 4.1 to 4.3 began with the `.rne` format. `.rni` has replaced it, without
conversion, see below.

## Next, in this order

1. **`.rni` design** (done). One container for a locked Folio or for a collection of
   Folios, with a code for each member, who can be owner, editor or reader. The
   [design](inforno_rni/FORMAT_RNI.md) is approved.
2. **Search** (done). One field and one results view in both apps. It finds
   chat titles and messages in the open Folio. Upper and lower case don't matter
   in any language, `е` also finds `ё`, and `%` and `_` are ordinary characters.
3. **Chat tree** (done). Both apps show sub-chats and fold them. Everything
   starts folded, nothing about it is remembered, and an opened sub-chat unfolds
   the way to itself. "Move to…" and "New chat under this one" are in each chat's
   menu. Search results show the path, and a remark next to Delete says how many
   sub-chats go too. On small screens, the Web opens the list over the notes.
4. **Folios.** One panel in both apps instead of file dialogs.
   - Show file names, tidied. A Folio has no title and no ID of its own, because
     its meaning depends on the context. `index.rni` can later call it something
     else in each collection.
   - Names that Inforno makes up itself use only `a`–`z`, `0`–`9` and `_`, such as
     `poezdka_v_rigu.rno` (done on the Desktop). A name that a person types is
     never changed. See
     [the convention](inforno_rni/FORMAT_RNI.md#75-file-names).
   - Folders appear as groups. Several folders can be added. The full location
     is one click away (done, in the tab "Folios" beside "Chats").
   - Desktop shows Home, its own folder, the added ones and recent Folios, or in a
     Realm the Folios from `realm2.yml`. The list never gives a permission, never
     opens a file to look inside, and shows no difference between plain,
     encrypted and damaged ones (done).
   - One Folio is open at a time. A second window can open another one (done).
   - A plain `.rno` is read from and written to the disk directly, by SQLite, and
     never kept in memory as a whole. Save As and Save a Copy never touch the old
     file (done).
   - A second window on the same plain Folio shows changes within about a second.
     If another program replaces, moves or deletes the file, a remark says so
     (done).
   - The Web can open a folder in Chrome and Edge. Firefox and Safari don't
     allow it. Changes go into the files themselves. The browser keeps a copy
     until the file is written, and a file changed elsewhere is never
     overwritten. A browser tells a page only a folder's name, not where it is
     (done).
   - **Search in several Folios** (done). Search looks through the open Folio
     alone, unless others are chosen in the menu beside the search field. The
     menu has everything this panel shows, "Recent" too, and in a Realm only the
     Folios from `realm2.yml`. There is no index. Folios that can't be searched
     are counted, without a reason, so that a screenshot doesn't show where
     secrets are. Nothing is unlocked for a search, even if this device remembers
     the code. The results stay when a result opens another Folio, except those
     from an encrypted one.
5. **`.rni` in Desktop and Web.** First the codec (done: it creates, opens and saves
   containers and changes their members), then opening and saving with one member
   and saved codes that know which file they open (done), what a device remembers
   and going on with a newer file (done), then no size limit on the Web (done). Now
   coauthors: what editors and readers can do on the Desktop (done) and on the Web, then
   managing them, then new keys for a shared Folio. Readers have a
   [reading mode](inforno_web/RNI.md#the-reading-mode-on-the-desktop), which anyone can
   use for any Folio (done on the Desktop, except in the workflow editor).
6. **Discreet display.** Remove locks and "encrypted" badges from lists, tabs and
   titles, so that screenshots don't show where secrets are. The details of a
   file and the send dialog still say it.
7. **Outside review** of the format. Then RC1.

## After RC1

- **`index.rni`:** bookmarks and a word index for a folder, encrypted or not.
  Inforno looks for it first when it opens a folder. Search then also covers
  Folios that are locked or not on this device. Bookmarks survive a ZIP file and
  a move to Windows, because paths start at the index, and a moved Folio is also
  looked for by its file name.
  The index has to treat `е` and `ё` as one letter, as search does. SQLite's own
  tokenizer doesn't. It finds only the beginnings of words, search any part.
- **Search by meaning (RAG),** not before `index.rni` works. A table of vectors
  can be added without a new format. Each set belongs to one model and is made
  again for another. Vectors are much larger than a word index and give away
  text just as it does. So keep them in a cache on each device, never those of
  an encrypted Folio in a plain file, and prefer a local model, because the
  model sees all the text.
- **Cloud storage on the Web** for phones, Firefox and Safari. Start with Google
  Drive, the narrow `drive.file` scope, an in-memory token and explicit
  connection. With that scope Inforno sees only files it created or that the
  user picked once. Ask before adding Google Picker. Detect concurrent updates
  and keep local work on conflict or token expiry. Then Dropbox and others.
- **Secrets:** a table for small encrypted entries, for the owner and editors, or
  sealed for one outside service such as ComfyUI. Needs a schema change.
- **Note history** in tables of its own. Off by default, per Folio or chat, for
  90 days or forever. Needs a schema change.
- **Bundles:** several Folios in one `.rni` for sending, backup and automation.
- **AIs with their own key** through `autorno`: as reader, editor or owner. A
  person's recovery key always opens such a Folio too. AIs get a locker of their
  own, `folio_unlock` stays Inforno's alone.
- **Stage 4.4,** hardware unlock, as another way to a member's own key. Test lost
  credentials, a second device and recovery without a daemon. Track
  [vaultorno_web](vaultorno/ROADMAP.md) separately so users can always work
  without an extension.
- **Combining copies,** or two versions that were edited at the same time. Chats and notes
  keep their IDs in a copy, so Inforno can show what is new or different. To tell who
  changed what, it also has to know which version a copy started from. That needs a place
  in the Folio, so a schema change.
- **Who wrote what, across copies.** An `.rno` has no signatures, and whoever takes over notes
  from it saves them under their own key. A reader could sign a proposal for the owner
  with the key that they already have. Think about it together with combining and history.
- **Importing `.ron`.** The notebook export is meant to come back in. That is its difference
  from Markdown. Only the export exists.
- **A working file for an open `.rni`.** It could be an `.rno` on the disk instead of in memory:
  no limit of 2 GiB, and nothing lost in a crash. [The purpose](DESIGN.md#what-encryption-is-for)
  allows it. Still open: where it is, how Inforno finds it after a crash, when it is
  deleted, and two windows on one Folio.
- **The same in the browser.** SQLite could work on a private file of the browser (OPFS).
  That probably needs SQLite in a worker of its own, which would rebuild the Web app's
  data access. Check it before planning anything.

## Smaller follow-ups

- Move math and score rendering into its own lazily loaded WASM module,
  like the encryption worker, so the first download shrinks.
- A reading mode for the workflow editor. Until then, it can't be opened in that mode.
- An unlock that asks for a fingerprint or a PIN.
- Hide sensitive details, such as file paths, behind a click to reveal,
  desktop first and web later. Chat titles stay visible.

Public deployment, release automation and signing changes require separate
approval. Completing a build does not authorize publication.
