# RNE draft 1 — encrypted Inforno Folios (.rne)

Stage 4.1 interoperability target. Review before using for irreplaceable
documents. A container holds one complete SQLite Folio. There is no
unencrypted variant. The existing .rno schema and version remain separate.

All ranges are half-open. Integers are unsigned little-endian. Each sealed
value uses XChaCha20-Poly1305 with its 16-byte tag appended. Generate each
key, ID, salt and nonce independently using the OS or browser CSPRNG.
Abort if randomness is unavailable. Never use predictable test values.

| Bytes | Contents |
|---|---|
| 0..4 | ASCII RNE and a zero byte |
| 4..8 | Four bytes, all 1, for version, Zstandard, AEAD and slot profile |
| 8..24 | Random container ID |
| 24..40 | Passphrase salt |
| 40..64 | Passphrase nonce |
| 64..112 | Data key sealed with the passphrase key |
| 112..136 | Recovery nonce |
| 136..184 | Same data key sealed with the independent recovery key |
| 184..188 | Uncompressed SQLite length N |
| 188..192 | Compressed length C, excluding the tag |
| 192..216 | Payload nonce |
| 216..240 | Header nonce |
| 240..256 | Authentication tag for an empty message under the data key |
| 256..272+C | Compressed SQLite image sealed under the data key |

## Exact inputs

Data and recovery keys are independent 32-byte random values. The
recovery key is a bearer secret stored separately by the user. Never put
it in the container, URL or server logs. Either slot unlocks the same
document. Neither slot requires the other.

Profile 1 fixes Argon2id v19 at 65,536 KiB, 3 passes, 4 lanes, 32 output
bytes and the 16-byte salt above. Passphrases are 1 through 1024 UTF-8
bytes, with no trimming or normalization. Inforno never asks people to
choose one. It generates an access code and passes its canonical form,
below, as the passphrase. Future cost profiles require explicit support.
Do not accept file-supplied memory or work factors.

## Credential text

These forms are not stored in the container. Desktop and web must parse
them identically.

The access code is 14 characters from the 32-symbol alphabet
`ABCDEFGHJKMNPQRSTUVWXYZ123456789`, with no I, L, O or 0. Generate it from
70 uniformly random bits, five bits per symbol, most significant bit first.
To canonicalize typed input, drop spaces and hyphens, convert ASCII letters
to upper case and read I and L as 1. Any other symbol, or any other length,
is not an access code. Argon2id receives the 14 canonical ASCII bytes.

The recovery key has two equally valid spellings of the same 32 bytes.
Show both. Either one unlocks.

- Code: Bech32m (BIP-350) with the human-readable part `rnekey` and the 32
  key bytes as data, written in lower case, 65 characters in total. Accept
  either case but not a mix, and ignore spaces and hyphens.
- Words: the 24-word BIP-39 English mnemonic whose entropy is the 32 key
  bytes. Use the words only as a spelling. Never derive a BIP-39 seed.
  Accept any case and the first four letters of each word.

Input with whitespace between words is read as words, otherwise as a code
starting with `rnekey1`, otherwise as an access code. A checksum failure is
reported as a typing error before any key derivation.

Let H be the header bytes. Associated data is the following ASCII label
without a terminator followed by the listed bytes in order.

| Operation | Label | Bytes |
|---|---|---|
| Passphrase wrap | RNE1/pass | H[0..40] |
| Recovery wrap | RNE1/recovery | H[0..24] |
| Header | RNE1/header | H[0..240] |
| Payload | RNE1/body | H[0..24], H[184..216] |

Reject unsupported values, N outside 512..=67108864, C outside
1..=68157440 or any length other than 272+C before key derivation.
Unwrap the selected slot, verify the whole header including the unused
slot, then authenticate the payload before parsing any compressed bytes.
Require a single ordinary dictionary-free Zstandard frame with content
size N. Use level 3 for writing. Bound the output to N and verify exact
length. Check the SQLite signature and pass the bytes to
`inforno_folio::image::decode` before installing a connection.
Authentication does not establish that an arbitrary database is safe.

## Lifecycle

Each save uses fresh payload and header nonces. An unlocked session holds
the data key and wrapped slots so autosaves require no passphrase.
A passphrase change verifies the old file and replaces only the passphrase
slot and header nonce/tag. An unlocked session can also derive a new
session with a replaced passphrase or recovery slot. Keep using the old
session until a container saved by the new one is stored. A session opened
before such a change still holds the old slots. Before it saves again, it
adopts the slots of the newer container after verifying that container's
header under its own data key and container ID.
If a key is exposed, create a new container with new credentials. Earlier
copies may remain readable. This format cannot detect rollback to a
complete old version. It exposes lengths and links saves via the ID.

For Stage 4.2, validate the new image before switching. On desktop write
a temporary ciphertext file beside the destination, sync, atomically
replace and sync the directory where supported. In IndexedDB check the
revision and replace ciphertext in one transaction. Keep the old document
on failure. Never automatically export plaintext or overwrite the last
good file after a failed unlock.
