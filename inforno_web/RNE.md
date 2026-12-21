# .rne encrypted Folios

Stage 4.1 implements the [draft 1 codec](../inforno_rne/FORMAT.md)
and a test-only Web Worker. The editor still saves plaintext .rno files.
Stage 4.2 will add protected editing, autosave and recovery prompts. An
`.rne` file must be encrypted. An `.rno` file remains ordinary SQLite.
Opening and saving a protected document should never require a manual
plaintext export.

## Portable core

The shared `inforno_rne` crate has native and wasm tests. Keep
storage, device drivers, the UI and Vaultorno outside the crate. Use
maintained cryptographic libraries. Before freezing v1, review the wire
format and [interoperability vector](../inforno_rne/tests/vector.hex).

- Preserve the complete SQLite image, including unknown user tables.
  Compress with Zstandard before authenticated encryption. Benchmark
  level 3 on actual Folios for size, peak memory and save latency.
- Use XChaCha20-Poly1305 with a random 256-bit data key per Folio
  and fresh nonces for each encryption. Authenticate the format version,
  container identity, algorithm choices, payload and key slot metadata.
  Keep titles, chat names and other document metadata inside encryption.
  File sizes and external filenames may still disclose information.
- Start with an Argon2id passphrase slot and an independent high-entropy
  offline recovery slot. A slot wraps the data key. Distinct slots are
  alternative unlock paths. A policy requiring two factors must require
  both within one path. Clearly display every alternative, including
  recovery. Test that no single factor opens a two-factor slot.
- Specify byte order, lengths, authenticated fields, domain separation,
  KDF bounds, key rotation and crash-safe replacement before coding.
  Enforce bounds before allocation or expensive KDF work, authenticate
  before decompressing, cap decoded bytes and validate the SQLite image.
  Retain the last good file on errors. Reject unknown versions explicitly.

## Working documents

Perform expensive web work in a separate worker. Preserve the Stage 3
revision checks. Store ciphertext in IndexedDB, including saved drafts.
Keep decrypted work in memory while unlocked. Never silently downgrade
to plaintext when saving fails. Test lock, reload, lost storage, cancelled
unlock and interrupted saves. Converting an existing plaintext Folio must
explain that earlier copies and backups may remain.

Desktop must account for SQLite journals, temporary files and backups.
A passphrase change can rewrap a data key. A compromised key requires
rotation and re-encryption. Old provider revisions may still be readable.

## Later slots

Consider a key file, YubiKey FIDO2 hmac-secret, WebAuthn PRF where
available, and local TPM 2.0 unlock. Test native and browser credential
compatibility before promising portability. Keep machine-bound material
on that machine. Vaultorno may cache an optional disposable credential.
Never depend on a single locker or device for recovery.
