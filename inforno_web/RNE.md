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
"Remember on this device" in the browser and "Unlock with one click on this
device" on the desktop make an encrypted Folio about as safe as the user
account or browser profile on that device. Say this plainly in the UI.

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

Neither changes the data key, which encrypts the contents. Someone who has
an earlier copy and its access code can get that key, and with it read later
versions of the same file. After a lost device, use "Save a copy with new
keys" on the desktop. It makes a new container with its own ID, data key,
access code and recovery key. Then delete the old file and its copies.
Whoever already has an old copy can still read that copy.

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
  says that the copy lives in this browser, unless the Folio is a file in
  an opened folder. The credentials text file
  says that it holds keys, not notes. The app never claims that a
  download was kept or is current.
- An `.rne` file in an opened folder is saved into that file, and only as a
  complete container. The browser's copy is just as encrypted, and goes once
  the file is written and another Folio is opened. A remembered credential
  stays. If the file changes elsewhere, the Folio locks and shows the new
  version, or keeps your edits for a copy if there are any. New encrypted
  Folios are made in the browser. Download them into the folder.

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
  there. The old file stays, as last saved. If an
  access code or recovery key was changed elsewhere, the new file takes over
  the changed one and a notice says so. An earlier version of the file, for
  example one restored by a sync service, doesn't bring an old one back.
- New access codes and recovery keys take effect only once a container
  saved with them is stored. Cancelling changes nothing.
- "Save a plain copy" asks first. "Save an encrypted copy" encrypts a plain
  Folio into a new `.rne` and opens it, leaving the plain file unchanged.
- "Save a copy with new keys" encrypts an open `.rne` into a new container
  that shares no key with the old one, and continues there. The old file
  stays, and the notice says to delete it. The open Folio's own file is
  refused as the destination. The contents go from memory straight into the
  new container, never to disk unencrypted.
- The Home Folio stays `.rno`. Opening a downloaded `.rne` keeps it
  encrypted unless the user chooses a plain copy.
- The decrypted Folio can be swapped to disk like any memory of the app.
  Drafts that are not yet notes are not saved, as with `.rno` files.

### Unlock with one click on this device

This is optional, off by default, and never opens anything by itself.
`inforno_core::device_unlock` keeps the record and
`inforno_gui/src/device_unlock.rs` shows it.

- The device stores the access code itself. A derived key would only look
  safer. A recovery key is never stored. Nothing about it goes into the
  file, so the format and the Web app know nothing of it.
- The code is saved only after it was typed and has opened the Folio. It is
  tied to the container ID and the salt of the access code. A copy with
  another access code says so and asks. Inforno never tries a saved code on
  a file it doesn't belong to.
- Storage is the Vaultorno daemon, or without it `systemd-creds --user`
  (systemd 256 or newer) or Windows DPAPI. The dialog says which one and
  what it doesn't protect against. Before offering anything without the
  daemon, Inforno seals and unseals a test value. There is no storage on
  macOS yet.
- It has no time limit unless the user picks one. A code past its limit is
  never used and is deleted at the next look at the record.
- When the access code changes, the file is written first and the record
  second. A crash in between leaves a code that no longer matches, so
  Inforno asks for the new one.
- "Forget on this device" is in the dialog and in the Folio menu. It works
  while the Folio is locked and while saving it fails. The API Keys window
  lists every saved Folio by file name, also after the file was deleted.
- It doesn't protect against someone at the unlocked computer or an
  administrator. Without the daemon, any program running as the user can
  read the code.

## Later slots

Consider a key file, YubiKey FIDO2 hmac-secret, WebAuthn PRF where
available, and local TPM 2.0 unlock. Each needs its own container format
version with a slot table. Passkeys belong to the website's domain, so they
must stay optional. Keep machine-bound material on that machine.
