# Inforno roadmap

Stage 3 is the baseline. The web app edits ordinary SQLite `.rno` Folios,
autosaves in IndexedDB and supports local import and download. These copies
are plaintext. No cloud provider, hardware unlock or extension is required.

## Immediate goals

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
6. **Stage 4.4.** Add optional browser hardware unlock. Test lost
   credentials, a second device and recovery without a daemon. Track
   [vaultorno_web](vaultorno/ROADMAP.md) separately so users can always work
   without an extension.

## Smaller follow-ups

- Move math and score rendering into its own lazily loaded WASM module,
  like the encryption worker, so the first download shrinks.
- Later for encrypted Folios: a "Who can access this file?" view, an unlock
  that asks for a fingerprint or a PIN, and separate keys per person. The
  last one needs a format change.
- Hide sensitive details, such as file paths, behind a click to reveal,
  desktop first and web later. Chat titles stay visible.

## Stage 5 and beyond

Start Google Drive only after protected saves pass interoperability tests.
Use the narrow drive.file scope, an in-memory token and explicit connection.
Let the user choose per file between an encrypted `.rne` and a plain `.rno`
upload. Consider keeping a local `.rno` and encrypting only on upload.
Detect concurrent updates and retain local work on conflict or token
expiry. Ask before adding Google Picker. Evaluate other
providers such as Dropbox after the Drive path works.

Public deployment, release automation and signing changes require separate
approval. Completing a build does not authorize publication.
