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
3. **Stage 4.1.** [RNE draft 1](inforno_rne/FORMAT.md) has a shared codec
   and native and browser tests. Review before freezing v1. The SQLite
   schema stays the same inside both file formats.
4. **Stage 4.2.** [Encrypted Folios](inforno_web/RNE.md) are opt-in.
   Plain `.rno` stays the default, including the Home Folio. Open, edit,
   autosave, lock and download `.rne` Folios on web and desktop with a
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
5. **Stage 4.3.** [Optional desktop device unlock](inforno_web/RNE.md#unlock-with-one-click-on-this-device)
   opens a chosen encrypted Folio with one click. It works with the Vaultorno
   daemon, and with a plain warning without it on Linux and Windows. "Save a
   copy with new keys" replaces every key after a device was lost. The access
   code and the recovery key always work without either.

Stages 4.1 to 4.3 describe the `.rne` format. It is replaced by `.rni` before
RC1, see below.

## Next, in this order

1. **`.rni` design.** One container for a locked Folio or for a collection of
   Folios, with a code for each member, who can be root, editor or reader. The
   [draft](inforno_rne/FORMAT_RNI.md) needs approval.
2. **Search.** Add it to the Web, using the query and results view Desktop
   already has. Fix two faults in both: Russian text is only found with the same
   upper and lower case, and `%` and `_` act as wildcards.
3. **Chat tree.** Show and fold sub-chats in Desktop and Web. The database
   already has `parent`, and can move and delete whole branches. Add "Move to…",
   show the path in search results, and say next to Delete how many sub-chats go
   too.
4. **Folios.** One panel in both apps instead of file dialogs.
   - Show titles, not file names. The title is stored in the Folio, and each
     device remembers it. Until then show a tidied file name.
   - File and folder names use only `a`–`z`, `0`–`9` and `_`, such as
     `poezdka_v_rigu.rno`. Files with other names still open. See
     [the convention](inforno_rne/FORMAT_RNI.md#75-file-names).
   - Folders appear as groups. Several folders can be added. The full location
     is one click away.
   - Desktop shows a Home list, or in a Realm the Folios from `realm2.yml`. The
     list never gives a permission.
   - One Folio is open at a time. A second window can open another one.
   - Save a plain `.rno` in one step, as with encrypted files, so that a sync
     service never uploads half a file and a second window is noticed.
   - The Web can open a folder in Chrome and Edge. Firefox and Safari don't
     allow it.
5. **`.rni` in Desktop and Web.** First the codec, then opening and saving with
   one member, then managing members. `.rne` goes away without conversion.
6. **Discreet display.** Remove locks and "encrypted" badges from lists, tabs and
   titles, so that screenshots don't show where secrets are. The details of a
   file and the send dialog still say it.
7. **Outside review** of the format. Then RC1.

## After RC1

- **`index.rni`:** bookmarks and a word index for a folder, encrypted or not.
  Inforno looks for it first when it opens a folder. Search then also covers
  Folios that are locked or not on this device. Bookmarks survive a ZIP file and
  a move to Windows, because the Folio ID counts and the path is only a hint.
- **Cloud storage on the Web** for phones, Firefox and Safari. Start with Google
  Drive, the narrow `drive.file` scope, an in-memory token and explicit
  connection. With that scope Inforno sees only files it created or that the
  user picked once. Ask before adding Google Picker. Detect concurrent updates
  and keep local work on conflict or token expiry. Then Dropbox and others.
- **Secrets:** a table for small encrypted entries, for root and editors, or
  sealed for one outside service such as ComfyUI. Needs a schema change.
- **Note history** in tables of its own. Off by default, per Folio or chat, for
  90 days or forever. Needs a schema change.
- **Bundles:** several Folios in one `.rni` for sending, backup and automation.
- **AIs with their own key** through `autorno`: as reader, editor or root. A
  person's recovery key always opens such a Folio too. AIs get a locker of their
  own, `folio_unlock` stays Inforno's alone.
- **Stage 4.4,** hardware unlock, as another way to a member's own key. Test lost
  credentials, a second device and recovery without a daemon. Track
  [vaultorno_web](vaultorno/ROADMAP.md) separately so users can always work
  without an extension.
- **Merging** two versions that were edited at the same time.

## Smaller follow-ups

- Move math and score rendering into its own lazily loaded WASM module,
  like the encryption worker, so the first download shrinks.
- An unlock that asks for a fingerprint or a PIN.
- Hide sensitive details, such as file paths, behind a click to reveal,
  desktop first and web later. Chat titles stay visible.

Public deployment, release automation and signing changes require separate
approval. Completing a build does not authorize publication.
