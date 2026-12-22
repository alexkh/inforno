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

Inforno keeps neither. Both are shown once, hidden until the user reveals
them, with copy buttons and an explicit text file download. The user must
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
  The original file name is not stored. The tab title stays "Inforno".
- Reloading always starts locked. "Remember on this device" stores the
  credential wrapped by a non-extractable WebCrypto key in IndexedDB, so
  unlocking takes one click.
- Lock saves first and refuses if saving fails. It closes the database and
  ends the worker. Fragments of the decrypted Folio may remain in the tab's
  memory until the tab closes.
- A conflict copy stays encrypted. It adopts newer key slots first, so a
  stale tab cannot restore an access code changed elsewhere.
- Converting a plain Folio creates an encrypted copy. The plain browser copy
  stays until deleted. Earlier downloads and backups stay readable.
- Exporting an unencrypted `.rno` always asks first.

## Desktop

Stage 4.2.3 opens `.rne` files into an in-memory SQLite connection with
`temp_store=MEMORY`, saves complete containers atomically beside the
destination and never creates plaintext at an `.rne` path. The Home Folio
stays `.rno`. "Save an encrypted copy" and "Save a plain copy" convert
explicitly. Opening a downloaded `.rne` keeps it encrypted unless the user
chooses a plain copy.

## Later slots

Consider a key file, YubiKey FIDO2 hmac-secret, WebAuthn PRF where
available, and local TPM 2.0 unlock. Each needs its own container format
version with a slot table. Passkeys belong to the website's domain, so they
must stay optional. Keep machine-bound material on that machine.
