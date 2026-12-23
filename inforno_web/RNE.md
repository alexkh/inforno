# .rne encrypted Folios

An `.rno` file is an ordinary SQLite Folio and stays the default for local
work. An `.rne` file holds the same complete SQLite image, compressed and
encrypted with the [RNE codec](../inforno_rne/FORMAT.md). Encrypt a Folio
when it holds secrets, such as website logins, or when the file will be
stored somewhere else. Opening and saving an `.rne` file never requires a
manual plaintext export.

## What encryption protects

Encryption protects the file wherever it is copied: cloud storage, backups,
a lost drive or a downloaded copy. It does not protect a Folio from programs
or administrators that control the computer while the Folio is unlocked.
They can read memory, capture what is typed or replace the program.
"Remember on this device" makes an encrypted Folio about as safe as the
user account or browser profile on that device. Say this plainly in the UI.

## Credentials

Nobody chooses a passphrase. Creating or encrypting a Folio generates:

- an access code for daily unlocking, 14 characters such as `7KQ3XRMV9HW2PD`,
- a recovery key, shown both as an `rnekey1…` code and as 24 words.

Inforno never sends either one to inforn.ing or anyone else, and saves one on
the device only if the user chooses that. Both are shown once, hidden until
the user reveals them, with copy buttons and an explicit text file download.
While hidden, the page holds only placeholders, so the values cannot be read from the
screen, a screenshot or the document. Copying and saving work without
revealing them. The user must
confirm that they stored them before the Folio is created. Losing every
copy of both means losing the Folio. A new access code or recovery key can
be generated while unlocked. The old one still opens earlier copies.

Never let a passkey, hardware key, device secret or Vaultorno locker become
the only way to open a Folio. The recovery key always works offline, in any
browser and on any domain.

## Web

- Encryption runs in a dedicated worker with its own small WASM module,
  `inforno_rne_web`, downloaded the first time an encrypted Folio is
  created, opened or unlocked. Plain `.rno` users never download it. The
  access code, recovery key and data key never enter the main module.
- IndexedDB stores only the container for an encrypted Folio, including
  drafts. Its record keeps a plaintext nickname and no navigation. A record
  marked as encrypted refuses unencrypted bytes in the same transaction that
  checks the revision.
- The nickname defaults to the file name or the name typed when creating.
  The original file name is not stored. The tab title stays "Inforno Web".
- Reloading always starts locked. "Remember on this device" stores the
  credential wrapped by a non-extractable WebCrypto key in IndexedDB, so
  unlocking takes one click. It is a convenience, not a backup.
- The browser's own password manager may offer to save the access code or
  recovery key and may sync it to an online account. Inforno cannot prevent
  that. The fields are not marked as a login, and the dialog warns first.
- Lock saves first and refuses if saving fails. It closes the database and
  ends the worker. Fragments of the decrypted Folio may remain in the tab's
  memory until the tab closes.
- A conflict copy stays encrypted. It adopts newer key slots first, so a
  stale tab cannot restore an access code changed elsewhere.
- Converting a plain Folio creates an encrypted copy. The plain browser copy
  stays until deleted. Earlier downloads and backups stay readable.
- Exporting an unencrypted `.rno` always asks first.
- The browser copy is not a backup, and keys alone cannot restore a lost
  Folio. The credentials dialog says so and suggests downloading the
  `.rne` after changes. After a new access code or recovery key, it says
  that earlier downloads don't open with the new one. The locked screen
  says that the copy lives in this browser. The credentials text file
  says that it holds keys, not notes. The app never claims that a
  download was kept or is current.

## Desktop

`inforno_core::db::protected` opens an `.rne` file into an in-memory SQLite
connection. Its journal is in memory and `temp_store=MEMORY` keeps sorts,
temporary tables and VACUUM there too. `connect_folio_db` refuses any `.rne`
name or container, so SQLite never creates plaintext at that path.
`inforno_gui/src/protect.rs` holds the interface.

- Opening an encrypted file from the Folio menu keeps the current document
  until the new connection is ready. A failed unlock or cancellation returns
  to it. Startup with `--folio`, a Realm and explicit Lock show the locked
  banner and unlock prompt. Argon2id runs off the UI thread.
- Autosave notices changes through `total_changes()` and saves two seconds
  after the last one, on a background thread. A save writes a complete
  container to a temporary file beside the destination, syncs it, renames
  it over the file and syncs the folder. A new file is private to the user,
  a replaced one keeps its permissions. Leftover temporary files from an
  interrupted save are removed the next time the Folio opens.
- Desktop writers guard the file while checking the last payload nonce
  and replacing the container. An overlapping writer, changed nonce or
  missing original stops autosave. Save As to another name keeps both
  versions on conflict. Opening a file skips active temporary files.
  These checks coordinate local Inforno instances. Other editors and
  remote filesystems may ignore locks.
- Reloading, opening another Folio, switching Realms and locking save first
  and stay if saving fails. Closing the window waits for the last save. If
  it fails, a dialog offers to retry, Save As or quit without saving.
- Clear Folio keeps working on the in-memory connection and saves.
- Save As writes the current state with the same credentials and continues
  there. The old file is removed only if it still holds the last save. If an
  access code or recovery key was changed elsewhere, the new file takes over
  the changed one and a notice says so. An earlier version of the file, for
  example one restored by a sync service, doesn't bring an old one back.
- New access codes and recovery keys take effect only once a container
  saved with them is stored. Cancelling changes nothing.
- "Save a plain copy" asks first. "Save an encrypted copy" encrypts a plain
  Folio into a new `.rne` and opens it, leaving the plain file unchanged.
- The Home Folio stays `.rno`. Opening a downloaded `.rne` keeps it
  encrypted unless the user chooses a plain copy.
- The decrypted Folio can be swapped to disk like any memory of the app.
  Drafts that are not yet notes are not saved, as with `.rno` files.

## Later slots

Consider a key file, YubiKey FIDO2 hmac-secret, WebAuthn PRF where
available, and local TPM 2.0 unlock. Each needs its own container format
version with a slot table. Passkeys belong to the website's domain, so they
must stay optional. Keep machine-bound material on that machine.
