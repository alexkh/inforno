# The .rni container

Alex has approved this design. The codec in this folder is complete (stage B). It
creates, opens and saves every container described here, changes its members, and
compares a file with what a device remembers. An independent reader in Python agrees
with it. Desktop and Web open and save containers with one member (stage C, complete).
[RNI.md](../inforno_web/RNI.md) says how both apps behave. Someone outside
the project reviews the format before RC1, and that may still change details.

**Contents:** 1 Overview · 2 What it protects · 3 Encrypted layout ·
4 Opening · 5 Changing members · 6 What a device remembers · 7 Collections
and bookmarks · 8 New tables in a Folio · 9 Libraries · 10 How the app looks ·
11 Rejected alternatives · 12 Tests · 13 Stages · 14 Open points

## 1 Overview

There are two file types. `.rne`, an earlier format, is gone.

| File | What it is |
|---|---|
| `.rno` | One Folio, not encrypted. An ordinary SQLite file, as today. |
| `.rni`, plain | A collection: bookmarks, a word index and files, each optional. An SQLite file. |
| `.rni`, encrypted | Either one Folio or one collection, inside the container of section 3. |

The first bytes decide, never the name: `SQLite format 3\0` or `RNI\0`.

**People.** An encrypted `.rni` has one **owner**, and any number of
**editors** and **readers** up to the limit. The list is flat. Only the owner adds,
removes and changes members. The owner has an access code and a recovery key. Every
other member has an access code, which the owner creates and passes on.

This document and the code say **member**. The apps say **coauthor** for the same
people, whatever their role: owner, editors and readers.

**The main idea.** Each member has a random *member secret*. Their access code
unseals it, and it unseals the *data key*. The owner keeps a sealed list of all
member secrets. To remove someone, the owner makes a new data key and seals it for
everyone who stays. Nobody else has to do anything or be asked for a code.

This is simpler than the key pair per member proposed earlier. A key pair is
only needed if someone who does *not* know a member's secret has to seal
something for them. Here only the owner does that, and the owner knows them all, because
the owner creates the codes. So the data key is protected by symmetric encryption
alone, as in version 1. That also holds up well against future quantum
computers, and it needs no new standard.

**Signatures** are needed for one thing: a reader has the data key, so without
signatures a reader could also write. Every save is signed by the member who
made it, and the member list is signed by the owner.

## 2 What it protects, and what it can't

| Who | Can't | Can |
|---|---|---|
| **Someone with only the file** (a finder, a thief) | Read it, change it unnoticed, learn nicknames or roles, except which slots are the owner's | See that it is encrypted, its size, the number of members, and which files are versions of the same container. The owner is the member with a recovery slot |
| **The cloud provider** | The same as above | Also see the file name, when it changes, and who uploads it. Delete it, or put back an old version |
| **A reader** | Save anything others accept, open the secrets of editors | Read and copy everything else. Pass on their code |
| **A removed member** | Open anything saved after the removal, or change the newer version unnoticed | Keep and read every version they had. See the limit below |
| **An editor who lies** | Add or remove members, sign as someone else | Change or delete any text, and write wrong text under their own name. Begin the list of saves anew, which only a device notices that knows an earlier save |
| **An owner who lies** | – | Everything. The owner knows all member secrets and could even sign as another member. A signature is proof between members, not proof against the owner |
| **Someone who saw the owner's code** | – | With any old copy, open every later version too. Only new keys help (section 5.4) |

The computer where Inforno runs isn't in this table, because encryption isn't there to
protect it. [DESIGN.md](../DESIGN.md#what-encryption-is-for) says what it is for.

### Say this plainly in the app

1. Whoever was a member can keep and read every version they had. Removing
   them protects only what is saved afterwards.
2. Removing someone here doesn't remove them from the shared Drive or Dropbox
   folder. There they can still delete or replace the file.
3. Someone with access to the folder can put back an older version. A device
   notices this only if it has already seen a newer one.
4. **A removed editor can also write new text into an old copy** and sign it
   validly, because in that copy they are still a member. A device that has
   seen the removal opens it read-only and says so. A new device can't tell. Nothing inside a file
   can change that, because the old copy really was valid. A removed *reader*
   can't do this.
5. Two people who edit at the same time still get a conflict. Merging is a
   separate project. The list of saves (3.4) records where two versions parted,
   which merging will need.
6. If you remove an editor, also replace the API keys they could open, at the
   provider.

## 3 Encrypted layout

Integers are unsigned little-endian unless stated otherwise. All randomness
comes from the operating system or the browser. If it is unavailable, stop.

| Part | Length | Changes |
|---|---|---|
| Start | 64 | Lengths with every save, the first 40 bytes never |
| Access block | A | Only when the owner changes the members |
| Saves block | S | With every save |
| Contents | C | With every save |

The file is exactly `64 + A + S + C` bytes long. A is at most 1 MiB. S is
`42 + 256 × n`, for `n` records from 1 to 512. C is never zero, and every block in
it has at least one byte besides its tag.

### Building blocks

| Name | Construction |
|---|---|
| `seal(k, n, aad, m)` | XChaCha20-Poly1305 with a 24-byte nonce, 16-byte tag appended |
| `H(m)` | SHA-512/256 (FIPS 180-4), 32 bytes |
| `K(secret, label)` | HKDF-SHA-512 (RFC 5869), salt = container ID, info = label, 32 bytes unless stated |
| `stretch(code)` | Argon2id v19, 65,536 KiB, 3 passes, 4 lanes, 32 bytes, with the salt of the file, as in version 1 |
| `sign` | Ed25519 (RFC 8032). The seed is `K(member secret, "RNI1/sign")`. Verify strictly: refuse small-order keys and non-canonical values |

Labels are ASCII without a terminator. `F` below means the first 40 bytes of
the file, and `‖` joins bytes.

A strict check of a public key needs two steps. The library refuses small-order
keys, but it accepts keys that aren't written in their canonical form. So write the
decoded key again and compare the bytes.

### 3.1 Start (64 bytes)

| Bytes | Contents |
|---|---|
| 0..4 | `RNI\0` |
| 4 | Format version, 1 |
| 5 | Kind: 1 one Folio, 2 a collection |
| 6 | Key stretching, 1 = Argon2id as above. A file never sets its own costs |
| 7 | Algorithms, 1 = everything in the table above |
| 8..24 | Random container ID |
| 24..40 | Random salt, for the whole life of the container |
| 40..44 | A, length of the access block |
| 44..48 | S, length of the saves block |
| 48..56 | C, length of the contents (64 bits) |
| 56..64 | Zero |

### 3.2 Access block

| Contents | Length |
|---|---|
| List number, 1 for the first and one higher after each change | 4 |
| Number of slots, 1..=1024 | 2 |
| Number of entries (members), 1..=256 | 2 |
| **Slots**, one per credential | 128 each |
| **Entries**, one per member | 168 each |
| Length of the owner's store, sealed | 4 |
| **Owner's store:** nonce, sealed bytes | 24 + n + 16 |
| Length of the sealed member list | 4 |
| **Member list:** nonce, sealed bytes | 24 + n + 16 |

`P` means everything in the access block before the length of the member list.
`P8` means its first 8 bytes.

**Slot.** Leads from a credential to a member secret. The owner has two, everyone
else one.

| Bytes | Contents |
|---|---|
| 0 | Kind: 1 access code, 2 recovery key. Others are reserved |
| 1..4 | Zero |
| 4..8 | Length of this slot, 128 for kinds 1 and 2 |
| 8..24 | Member tag, `K(member secret, "RNI1/owner")`, 16 bytes |
| 24..56 | Locator, `K(x, "RNI1/locator")` |
| 56..80 | Nonce |
| 80..128 | Member secret, sealed with `K(x, "RNI1/slot")`, associated data `"RNI1/slot" ‖ F ‖ slot[0..56]` |

`x` is `stretch(code)` for kind 1 and the 32 bytes of the recovery key for
kind 2. The text forms stay as in version 1, except that the recovery key now
starts with `rnikey1` instead of `rnekey1`.

- The **locator** finds the right slot without trying each one. It also ties
  the ciphertext to one key, which XChaCha20-Poly1305 alone doesn't do. Everyone with
  the file can read it. A device uses that to know whether a saved credential fits
  (section 6).
- **A slot doesn't change when others come or go.** It must therefore not say
  where the member stands in the list. An earlier version of this draft did,
  and every removal would have locked out the people who stayed.
- **Unknown kinds are skipped,** using the length (24 to 4096 and a multiple
  of 8). So a hardware key, or a recovery key of which only the public half is
  known, can be added later without a new format version. Older programs keep
  opening the file with a code.
- The label `RNI1/owner` means whoever the slot belongs to, not the owner of the
  container. Every member's tag is made with it.
- Bytes 8..24 are the member tag in every kind, because the owner must find all slots
  of a member who leaves. Bytes 1..4 must be zero only in kinds 1 and 2.
- When the owner changes the members, the slots of everyone who stays are copied byte for
  byte, unknown kinds too. Slots with any other member tag are left out.

**Entry.** Leads from a member secret to the keys of this version.

| Bytes | Contents |
|---|---|
| 0..16 | Member tag, as in the slot |
| 16..40 | Nonce |
| 40..168 | Sealed with `K(member secret, "RNI1/entry")`, associated data `"RNI1/entry" ‖ F ‖ P8 ‖ tag`: data key (32), editors' key (32), the owner's public signing key (32), member ID (16) |

For a reader, the editors' key is 32 zero bytes. From outside all entries look
the same. A member trusts exactly the public key in their own entry. Nobody
else can swap it, because only the owner and the member can make that entry.

**Owner's store.** Sealed with `K(the owner's member secret, "RNI1/store")`, associated
data `"RNI1/store" ‖ F ‖ P8`. For each member except the owner: member ID (16) and
member secret (32). It never holds a code or the recovery key. So the sealed
store has exactly `40 + 48 × (entries − 1)` bytes.

**Member list.** Sealed with `K(data key, "RNI1/list")`, associated data
`"RNI1/list" ‖ F ‖ P8`. Inside: the number of entries (2), the entries, then
the owner's signature (64) over `"RNI1/access" ‖ F ‖ H(P) ‖ list`, where `list` is
everything before the signature. Each entry:

| Contents | Length |
|---|---|
| Random member ID | 16 |
| Role: 1 owner, 2 editor, 3 reader | 1 |
| Status: 1 active, 2 former | 1 |
| Zero | 2 |
| List number at which they joined | 4 |
| List number at which they left, 0 = active | 4 |
| Public signing key | 32 |
| Length of the nickname, and the nickname in ASCII | 2 + n |

- Exactly one active entry is the owner. Its public signing key is the one that all
  entries of the access block name.
- As many entries are active as the access block has. No member ID comes twice.
- Members joined and left at list numbers from 1 to the present one, and left
  later than they joined. The bytes after the last entry are the owner's signature.
- **Former members** stay in the list only as long as a save of theirs is in the
  saves block, so that it can still be checked. Whoever never saved isn't kept at
  all. Only the owner can write the list, so when an old save drops out of the saves
  block, its author stays until the next change of members. A program that opens the
  file accepts that, up to 1,024 former members.
- **Changing a role** ends the entry and starts a new one with a new member ID
  and the same member secret. The member keeps their code.
- **Changing a nickname** keeps the member ID, so earlier saves show the new one.
- **Nicknames.** The owner's is always `owner`. Everyone else's has 1 to 60 characters:
  `a`–`z`, `0`–`9` and `_`, which stands only between two others. No two active members
  have the same. None may look like the owner's: leave out every `_`, then read `0` as
  `o`, `3` as `e` and `vv` as `w`. The result must not contain `owner`. A list that
  breaks these rules is refused. A nickname only helps people to tell members apart. It
  proves nothing, and nobody checks who someone really is.
- The order of slots, entries and lines means nothing. The owner need not come first.

### 3.3 Limits

| | Format | App for now |
|---|---|---|
| Active members | 256 | 64 |
| Access block | 1 MiB | – |
| Records in the saves block | 512 | 512 |
| Contents | 64-bit length | No fixed limit. In memory just under 2 GiB, see below |

The access block has 653 bytes for one person, 4.2 KiB for 10 members and 26 KiB
for 64, with short nicknames. That is about 0.4 KiB per member.

**In memory.** A plain `.rno` on the Desktop is never in memory as a whole. Every other open
Folio is: encrypted ones, and all of them on the Web. There, SQLite keeps the Folio in one
block of memory, and never asks for one larger than 2,147,483,391 bytes. So such a Folio
can have **just under 2 GiB**, which is the only bound that Inforno can't lift. (SQLite's
own limit for this is 1 GiB. Inforno raises it.) A larger Folio can't be opened or encrypted. A note
that no longer fits stays in its field, and the app says why.

**On the Web,** a Folio is in memory several times: in the app, in the encryption
worker and on the way between them. The whole tab needs about 3 to 5 times the size of a
plain Folio, and 6 to 10 times that of an encrypted one. Chromium on a computer with 8 GiB
managed 800 MiB of a plain Folio and 512 MiB of an encrypted one. A phone may end the tab
much earlier, and every phone is different. So there is **no fixed limit.** Instead, for
plain Folios too:

- Inforno tries to open every Folio. A browser module can use at most 4 GiB, and a
  browser may give it less.
- From 64 MiB on, a short remark says that some devices or browsers may not open the
  Folio. It stands beside the buttons that make a file for elsewhere, also on the
  Desktop, and nothing asks for a confirmation.
- **A phone often doesn't report that memory ran out. It just ends the tab.** So before
  Inforno opens a Folio, it stores a note about that in the browser, and removes it once
  the Folio is open, or can't be opened for an ordinary reason such as a wrong code. The
  note comes before the Folio is read, which is the first large step, also for an
  encrypted one that only shows the locked screen.
- If the note is still there at the next start, Inforno doesn't open this Folio by itself,
  because that could end the tab every time. It says that the Folio may be too large for
  this device, with a button to try again. If it was another Folio than the last one,
  Inforno says so once and starts as always.
- A note of another tab that is still opening its Folio doesn't count. Each tab holds a
  lock for that, which the browser frees when the tab ends. Without such locks, every note
  counts: one click too many is better than a tab that ends every time.
- The note has only the key of a record that the browser has anyway. If there is no
  record yet, it doesn't say which file it was.
- Saving is never refused because a Folio has grown. If the browser reports that memory
  ran out, the text stays open and the app says so.
- A Folio can still grow until saving ends the tab. Autosave keeps that loss small. It
  waits longer after a slow save, up to half a minute, but not when someone leaves the page.
- The browser's storage has bounds of its own. In a private window, for example, Chromium
  took 400 MiB, but not 512. If it refuses, the app says that the Folio is only in memory,
  and to download it.

### 3.4 Saves block

A nonce (24), then sealed with `K(data key, "RNI1/saves")`, associated data
`"RNI1/saves" ‖ F ‖ H(access block)`: the number of records (2), and the
records from the oldest to the newest. One record has 256 bytes:

| Bytes | Contents |
|---|---|
| 0..8 | Save number, higher than in every earlier record |
| 8..24 | Random session ID, new each time a Folio is opened |
| 24..40 | Member ID of whoever saved |
| 40..48 | Time in Unix seconds, signed, by the clock of whoever saved. Only a note |
| 48..52 | List number at that moment |
| 52 | Compression: 0 none, 1 Zstandard |
| 53..56 | Zero |
| 56..88 | `H(access block)` |
| 88..120 | `H(record before)`, 32 zero bytes for the first save |
| 120..152 | `H(contents)`, over the encrypted bytes |
| 152..184 | Random contents nonce |
| 184..192 | N, uncompressed length of the contents |
| 192..256 | Signature over `"RNI1/save" ‖ F ‖ record[0..192]` |

**One record per session.** Autosave runs seconds after a change. If the newest
record comes from the same session and the same member, a save replaces it, with
a higher save number and the same "record before". So the list grows by one per sitting and
not by one per autosave. After 512 records the oldest is dropped. The full
block takes 128 KiB, which is the most it can add to a save.

**Nobody can cut off the beginning.** If there are fewer than 512 records, the first
must be the very first save, with 32 zero bytes as its "record before". Otherwise a
reader, who can seal this block but not sign, could remove the oldest records.

**Time decides nothing.** Clocks can be wrong by years, so no file is refused
because of a time, and none ever expires. The order comes from the save numbers and
the "record before". If storing a save fails, the next one takes a new number, so the
numbers may have gaps.

Compression 0 may be read, but Inforno always writes 1. From one record to the
next, the list number never falls.

This gives "who saved, and when", for the last 512 sittings.

### 3.5 Contents

The SQLite image, compressed as the record says, then cut into blocks of 65,536
bytes. Each block is sealed separately (the last one may be shorter), as in the
STREAM construction that `age` uses:

- key: `K(data key, "RNI1/content" ‖ contents nonce)`
- nonce: 15 zero bytes, the block number as 8 bytes **big-endian**, then 1 for
  the last block and 0 for the others
- no associated data

If the bytes end exactly with a block, that block is the last one. No empty block
follows. The frame may ask for a window of at most 8 MiB, or it could claim
memory that the image doesn't need.

Blocks remove the limit of 256 GiB that a single nonce would have, and nothing
has to be handed on before it has been checked. The whole file is still written
on each save.

### 3.6 Codes as text

These forms are not in the container. Every program must read them the same way.

**The access code** has 14 characters out of these 32:
`ABCDEFGHJKMNPQRSTUVWXYZ123456789`. I, L, O and 0 are missing. It comes from 70
random bits, five for each character, the most significant bit first. When someone
types it, ignore spaces and hyphens, read small letters as capitals, and I and L as
1. Any other character or length is not an access code. Argon2id gets the 14
characters in ASCII and nothing else.

**The recovery key** is 32 random bytes. It has two spellings, and Inforno shows
both. Either one unlocks.

- Code: Bech32m (BIP-350) with the prefix `rnikey`, in small letters, 65 characters
  in all. Accept capitals too, but no mix, and ignore spaces and hyphens. The bytes
  `20 21 … 3f` are written
  `rnikey1yqsjygeyy5nzw2pf9g4jctfw9ucrzv3nxs6nvdec8yark0pa8cls7nq00c`.
- Words: the 24 English words of BIP-39 for these 32 bytes. They are only a
  spelling, so never make a BIP-39 seed from them. Accept capitals and the first four
  letters of each word.

A text that starts with `rnikey` is a recovery key, and so are 24 words that fit.
Everything else is an access code. A typing error is reported before
Argon2id runs.

## 4 Opening

The order matters. Everything slow or large comes after the cheap checks.

1. Read the start. Refuse a wrong marker, an unknown version or kind, non-zero
   reserved bytes, lengths outside the limits, and any file that isn't exactly
   `64 + A + S + C` bytes long. A claim is compared with the real file before
   any memory is reserved.
2. Walk through the access block and check every count and length.
3. **Only now** run Argon2id, once. With a recovery key it isn't needed.
4. Find the slot by its locator. None: "wrong code, or no longer a member".
5. Unseal the member secret, then the entry, then the member list. Check the owner's
   signature with the public key from the entry. The member must be active.
6. Unseal the saves block. For each record check the signature, the order, the
   link to the record before, and that the author was the owner or an editor at that
   list number. A list of fewer than 512 must begin with the first save.
7. The newest record must name this access block and this list number, and its
   fingerprint must match the contents.
8. Unseal the blocks. Decompress with memory growing as real data arrives,
   never beyond N. Require one ordinary Zstandard frame without a dictionary.
9. Check the SQLite marker and call `inforno_folio::image::decode`. It also refuses ids
   above 2^53 - 1 (see [DESIGN.md](../DESIGN.md#ids)).
10. Compare with what the device remembers (section 6). This never prevents
    reading, and it needs the records, so it comes last.

Measured in December 2026 on one computer with two cores. The browser is Chromium
159, with the module built for size, as Inforno Web builds it. The large Folios were
mostly noise, like pictures, which compresses badly. Times are for the whole step in
the worker, with copying.

| | Native | Browser | Memory of the worker |
|---|---|---|---|
| Argon2id, once | 0.09 s | 0.12 s | 65 MiB |
| Checking 512 signatures | 23 ms | 60 ms | – |
| Folio of 1 MiB, text: save, open | 6 ms, 2 ms | 10 ms, 7 ms | – |
| 64 MiB: save, open | 0.26 s, 0.20 s | 0.74 s, 0.70 s | 193 MiB |
| 128 MiB: save, open | 0.52 s, 0.41 s | 1.5 s, 1.4 s | 385 MiB |
| 256 MiB: save, open | 1.0 s, 0.80 s | 3.0 s, 2.8 s | 754 MiB |
| 512 MiB: save, open | 2.1 s, 1.7 s | 6.0 s, 5.7 s | 1.5 GiB |

So every record is checked at each opening, and no device has to skip any. A phone is
slower and hasn't been measured yet.

## 5 Changing members

Common to every change: Inforno prepares everything in memory, makes a **new
data key and a new editors' key**, raises the list number, signs the list and
writes one complete file. On Desktop that is `atomic_write` as today: a
temporary file beside the original, sync, rename. On the Web it is one
IndexedDB transaction. There is no moment with half a change.

The file with the change is also an ordinary save by the owner, and it has the whole
contents, because they need the new data key.

**Time passes between preparing and writing,** for example while a new code is on the
screen, and autosave goes on. So the list of saves and the contents are taken when the
file is written, not before. The change is made again, with the same code, if by then
the member list is another one, or someone has saved for whom the prepared list has no
entry. The second can happen when the owner removes an editor who had never saved. Without
this check, nobody could open the file.

Once there are secrets (section 8), and an editor is removed or becomes a reader,
the owner's program also seals all of them again with the new editors' key.

**In memory,** an unlocked Folio holds the member secret, data key, editors' key,
access block and records, but no code. The owner's session unseals the owner's store only
while changing members. Everything is wiped when the Folio is locked. On the Web
all of it stays in the encryption worker. The `.rni` file itself is only ever a complete
container.

### 5.1 Add a member

1. The owner enters a nickname and a role.
2. Inforno creates the member ID, member secret and access code, and runs
   Argon2id once. The code is shown, not yet valid.
3. "Done" writes the file. Only then does the code work.
4. The owner passes on the code. The app says once that a chat keeps messages.

A code that already opens this container is refused, here and wherever the owner replaces a
code. Two slots with the same locator would lead to the wrong member, or an old code
would go on working.

### 5.2 Remove a member

1. The owner presses "Remove" next to the name.
2. Slots and entry disappear. If a save of theirs is in the saves block, the list
   keeps them as a former member, only so that it can be checked (3.2). Otherwise they
   disappear from the list at once, as readers usually do.
3. The new data key is sealed for everyone who stays, using the owner's store.
4. The file is written.

Nobody else notices anything. Their codes and their saved codes keep working.

So the owner can't look up in the file who once had access without ever changing anything.
Someone like that has left nothing to check and nothing to merge.

### 5.3 Give a member a new code

This is a real replacement: new member ID, new member secret, new code, and the
old entry ends, as in 5.2. So the old code opens nothing saved afterwards, even with an
old copy. A member can't do this alone, because only the owner can sign the list.

A new role or a new nickname needs no new code. Section 3.2 says what changes in the list.

### 5.4 The owner's own code

There are two cases, and the app must keep them apart:

- **Forgotten:** the owner opens the Folio with the recovery key and gets a new
  code. Only the slot is replaced. The old code stops working for new versions.
  In the same way, the owner can replace **only a lost recovery key**.
- **Someone else may have seen the code or the recovery key:** the first case is
  **not enough**. With it and an old copy, that person has the owner's member secret and
  through the owner's store everyone else's. Only **new keys** help: a new container ID, new
  secrets for everyone, a new code *and* a new recovery key, and new codes for
  all members.

**After new keys, everything starts anew:** list number 1, no former members, new
member IDs, and no earlier saves, because their signatures belong to the old container
ID. The old file still has the old list of saves. Nicknames and roles stay. Argon2id runs
once for each member. For 64 members that is about 8 seconds in the browser of section 4,
and longer on a phone.

If the owner is the only member, new keys cost nothing extra and are written in
place. In a shared file they mean that everyone gets a new code. Changing the owner
works the same way.

### 5.5 What if…

| Situation | Result |
|---|---|
| **Power fails while preparing** | Old file. The code that was shown is worthless, nothing else happened |
| **…while writing the temporary file** | Old file. The leftover is removed at the next opening, as today |
| **…after the rename** | New file, complete |
| **Someone saved in the meantime** | With unsaved edits here: conflict, nothing is written. Inforno reads the newer file and applies the change to *its* list |
| **The owner changes members on two devices at once,** through a sync service | Two files with the same list number but different lists. Whichever device has seen one refuses the other. The owner is shown both. Suggested result: whoever was removed in either stays removed, whoever was added in either is added. Number = higher one plus 1. The codec doesn't combine lists: that waits for stage D, where the owner sees both |
| **A removed member still has the Folio open** | Their save finds a changed file and stops. The new file doesn't open for them, with or without unsaved text. They read: "Your access to this Folio has ended. Your unsaved text is still here." They can go on in a plain copy of their own, or in an encrypted one in a container of its own. A copy in the same container is refused: it would have the old list, and open with their code |
| **An editor with unsaved text becomes a reader** | No conflict that a copy in the same container could solve. What they typed stays, and they can go on typing in that window until it is in a copy of their own or dropped (5.7) |
| **A copy is saved after someone in it was removed** | The owner, or an editor, has a save by someone in their list of saves whom the newer member list doesn't know. The newer list can't be taken over then, and the old one would open for whoever was removed. So a copy in the same container is refused, and the other two are offered |
| **Another member has it open** | Their session takes the new access block from the newer file, after checking the owner's signature, and gets the new data key (5.6). It never writes an older list. This replaces `adopt_slots` and `replaced` |
| **Another member has it open, and the owner made new keys** | It is another container, so their session can't go on with it. They need their new code. Their unsaved text is still there |

### 5.6 Going on with a newer file

An open session has the member secret, so it can open a newer file without a code. It
follows section 4 from step 1, without steps 3 and 4, and also requires:

1. The same first 40 bytes. Otherwise it is another container.
2. A list number that isn't lower, and with the same number the same fingerprint of the
   list (section 6). Otherwise it is an older or a rival list.
3. The same public signing key of the owner as before. The owner never changes in a container.

It must also follow the state that is open (section 6), or it is an older or a separate
version. An error changes nothing in the session. If all is well, the sitting goes on with the
new keys. The session ID stays, and the member ID may be a new one after a change of
role.

The apps do this by themselves while nothing here is unsaved. With unsaved edits, it is a
conflict. An older version, a rival list or another container never replaces what is open.

**A copy with edits that the newer file doesn't have** is another case, for example "Save
As" after a conflict. The session then takes over only the newer access block, with its
members, codes and keys, and keeps its own list of saves. So the copy never brings back a
code that was replaced, and a device that knows the other saves notices that they are
missing. With the newer list of saves, the copy would claim to follow changes that it
doesn't have. Everyone who saved must be in the newer member list. If they aren't, or if whoever
saves the copy isn't in it themselves, there is no copy in this container (5.5). An older
or a rival list changes nothing, and the copy keeps the list it has. The same goes for a
file that is gone, damaged or another container, so that the edits can still be rescued.

**If the session is lost but the document isn't,** for example because the encryption
worker of a browser stopped, the code brings the keys back from the newest stored file. If
someone has saved meanwhile, the session goes back in the list of saves to the state that is
open, and keeps the newer access block. So its next save doesn't claim changes that it
doesn't have. If the list has already dropped its beginning, that is impossible, and only a
plain copy can keep the edits.

**"Your access has ended"** means: the list number is higher, and there is no entry for
this member. The member has no key for that file, so nobody can prove it to them.
Anyone who can write to the folder can make a file that looks like this. So
the app only says it, keeps the text, and never deletes anything because of it, such as
a saved code or what the device remembers. If the save that is open comes back into the
file, everything goes on as before.

**The owner's access never ends.** Nobody can remove the owner from their own container,
so a file that looks like this to the owner is damaged or forged. The app treats it like
any other damaged file, and the owner can still save a copy in the same container.

**With unsaved text,** an app can't go on with the newer file, but it looks at it all the
same, because the role in it may be another one, or none.

### 5.7 What someone can do who may only read

A reader sees the Folio in the **reading mode**, like `gvim -R`. Nothing can be changed by
mistake, and nothing runs: no typing, no scripts, no prompts. They can read, search, copy
text and export. The bar says "Only for reading". An app offers the same mode to anyone,
for any Folio, and then one click leads back to editing.

- **To change something, they go on in a copy of their own.** That is an ordinary `.rno` with
  everything that they see, or an encrypted copy in a container of their own. The shared
  file stays as it is. The app suggests a name with their nickname, `notebook_vera.rno`, and
  a folder that isn't the one of the shared file. It says that the `.rno` isn't encrypted.
- **To pass it on,** they send that copy to someone who may edit. Combining copies comes later.
  An editor can make a copy of their own too.
- **The file as it is** can be copied by anyone whom it still opens for.

Some people have unsaved text when they lose the right to save: an editor who becomes a
reader, or someone whose access ends. For them:

- They can go on typing in that window. Nothing of it goes into the file, and each note that
  the file hasn't got is marked. The app must say so where they work, without a popup.
- Their text goes into the copy of their own, also what isn't a note yet.
- **While there are such changes,** the window doesn't go on with a newer file by itself. It
  says that there is one, and "Drop my changes" shows it, in the reading mode.
- Such changes never go silently when the window closes, locks or opens another Folio.

## 6 What a device remembers

A **state** is what a device has seen of one file: the container ID, the list number and
its fingerprint, and the newest record. It has no key and no code. The device keeps:

- **For each file, its state.** A file is a path on Desktop, and a record or a file in a
  folder on the Web.
- **For each container, the newest saves.** Usually that is one. If versions have gone
  different ways, it is one for each of them. A new save takes the place of those that it
  follows.

"Save As", "Save a Copy" and copies made by the OS leave several files with the same
container ID, which then go different ways. That is normal and raises no alarm. On
Desktop this is a small file in Inforno's data folder, on the Web it is in IndexedDB.

The fingerprint of the list is `H("RNI1/access" ‖ F ‖ H(P) ‖ list)`, over exactly
what the owner signs. `H(access block)` won't do: an editor can seal the same list again,
and then an unchanged list would look like another one.

**A file follows a state** if its list number isn't lower, with the same number the
fingerprint is the same, and it has the record of the state, or a later one of the same
sitting. That is one with a higher save number and the same
session ID, member ID and "record before". Autosave makes these. The member ID
matters, or an editor could make someone else's save disappear by claiming their
session. If a file has 512 records, all with higher numbers than the one of the state, it
counts as following too. That record may have been dropped, and nobody can tell.

| The file is… | It is compared with… |
|---|---|
| at a place that the device knows | only its own state there. So an older version that the device knows stays writable, also with an older member list |
| at an unknown place, or another container than before | the newest saves of its container. Following one of them is enough, for example after it was moved |
| of a container that the device has never seen, for example after new keys | nothing |

**If it follows, it opens normally,** and the device remembers its state. If it was only
opened and follows none of the newest saves, it isn't one of them.

**If not, it is an older or a separate version.** It may be a restored backup, an old file
in place of a newer one, or a copy that went on elsewhere. Inforno opens it, says so calmly,
and saves nothing into the file:

- "This is an older or separate version. It lacks a save from *time* that this device
  knows." If there are several, the one with the highest list number and save number.
- With an older member list, or another one with the same number: "Older codes still open
  it, also for someone who has been removed since."
- "Continue from this version" makes it a version like any other. One click is enough, and
  it saves nothing by itself. What was typed before that waits in memory. "Save As" or
  "Save a copy" keeps it in another file instead.
- New codes wait too, because they are saved in the file.

**When to remember.** A state is remembered only once it is stored, because a save that
never reached a file would be missing in every later version. The state of an older or
separate version is remembered only after "Continue". A copy that the app makes is known
at once. A file that someone picks on the Web is kept as it is: a save of its own would
make a version that nobody meant, and later ones from elsewhere would lack it.

**It can** notice an old or forged version on a device that has seen the newer
one. **It can't** help on a new device, after the browser data was cleared, or
if every device was offline during the removal. And an older version that the device knows
is trusted like any other: someone who was removed later can still write into it, if they
can reach that file.

### Saved codes and keys

If the user wants that, a device also keeps the credential that they typed, so that a
click unlocks the Folio. On Desktop `inforno_core::device_unlock` has one record for this,
apart from the one above, because it holds secrets. Record format 2: container ID and
locator → kind (`code` or `recovery`), credential, file name, limit, and when it was
first saved and last changed. The times only help people to tell entries apart, and an
entry may lack them.

- **The locator says which files a credential opens.** If a slot of the file has it, the
  credential fits. Otherwise Inforno asks, and never tries it. This works for a recovery
  key too, and after a member was removed.
- **One entry for each container ID and locator,** so two versions of a Folio with
  different codes can both be saved. After a new code, the entry of the old one stays for
  the older versions, until someone forgets it. A recovery key opens every version since
  it was made, so one entry is enough for all of them.
- Only what was typed is saved, never both. If both were typed at different times, either
  opens the file.
- "Forget" for a Folio removes every entry of its container. With an old copy, an old code
  leads to the later versions too (5.4), so none may be left behind. A list shows each
  entry, where a single one can be removed.
- On the Web, each record of a Folio in the browser has a remembered credential of its own.
  It has the locator too.
- A record of format 1 had no locators. It is deleted and not converted. A record with
  a higher format stays, because a newer Inforno may have written it.

Anyone can write a locator into a file. A saved credential may then be tried on a forged
file, which doesn't open and learns nothing.

## 7 Collections and bookmarks

A collection is an SQLite database with these tables. All parts are optional.
The table names are a proposal. Numbers used as IDs follow the rule in
[DESIGN.md](../DESIGN.md#ids): none is larger than 2^53 - 1.

| Table | Contents |
|---|---|
| `rni_info` | Format number |
| `rni_bookmark` | ID, kind (Folio, collection, group), container ID (`.rni` only), title in this collection, parent group, position, pinned, time changed, time deleted |
| `rni_place` | For a bookmark, one or more places to look, in order |
| `rni_unit` | Bookmark ID, chat ID and message ID for each entry of the word index |
| `rni_word` | FTS5 word index without the text itself |
| `rni_indexed` | Which state of which Folio is in the index |
| `rni_file` | ID, name, whole file as a blob, its `H` |

### 7.1 `index.rni`

- Inforno looks for `index.rni` first when it opens a folder. If there is none,
  it lists the files and creates one with the first new Folio.
- **The files count, not the index.** Where Inforno can read the folder, it adds
  new files and greys out missing ones. If the index is lost or locked, the file
  names are still there.
- Automatically it adds only Folios from its own folder and below. Everything
  else is added by hand. In a shared folder a remark says that everyone with the
  folder will see it.
- A bookmark never opens by itself and gives no permission. In a Realm, only
  `realm2.yml` counts, and `index.rni` isn't visible there.
- If two devices change it, entries are combined one by one, and the later
  change wins. That includes "conflicted copy" files and two files of the same
  name in Google Drive.
- It never holds access codes.

### 7.2 How a place is stored

**A path starts at the index, never at the root of a drive.** A project that was
zipped, sent and unpacked on Windows still has to find its Folios. A plain
`.rno` has no ID: anyone could copy or forge it, and a Folio's meaning depends on
the context.

| Kind | Value | Works after moving the whole folder |
|---|---|---|
| `rel` | Path relative to the folder of the index | Yes |
| `drive` | File ID in Google Drive | Only in the same Drive |

Places that exist on only one computer, such as `/home/alex/notes.rno`, are
never written into `index.rni`. They stay in the device's own list, because they
mean nothing elsewhere and often contain a user name.

**Rules for `rel`:**

- Names are separated by `/`, on Windows too. No drive letter, no leading `/`,
  no `\`, no `.` or `..`, no empty names.
- Stored as UTF-8 in Unicode form NFC. macOS often delivers another form.
- A path that breaks these rules is ignored and never followed.

**How a Folio is found:**

1. The exact path.
2. The same path, ignoring upper and lower case and Unicode form, if exactly one
   file matches.
3. The same file name in the folder of the index and below. An encrypted `.rni`
   is found by its container ID instead, in its first 24 bytes, so it may have
   been renamed too.
4. Exactly one found: correct the path. None: show it grey, and offer "Find…".
   Several: list them all and never pick one silently.

| What can go wrong | What helps |
|---|---|
| Unpacked in another place or on another drive | `rel` starts at the index |
| An unpacking tool garbles Cyrillic names | Names made by the convention have none. For other files: "Find…" |
| Windows doesn't allow `: ? * " < > \|`, names like `CON`, or a dot or space at the end | The naming convention (7.5) never produces them. For typed names: "Find…" |
| `Notes.rno` and `notes.rno` collide on Windows and macOS | The convention knows only lower case, and step 2 finds the one that is left |
| Very long paths on Windows | Names made by the convention have at most 60 characters plus the ending |
| Google Drive's file ID is lost | `rel` is tried first |
| The index was left out of the ZIP | The files count: it is rebuilt from the folder |

### 7.3 Word index

- Whole words, found by their beginning, using SQLite's own FTS5. It is already
  part of the SQLite in both Desktop and Web. It ignores upper and lower case in
  Russian too.
- Measured with 48 MiB of artificial text: 4.7 MiB, under 1 ms per search. An
  index for any part of a word took 80 MiB, so it is rejected.
- It is updated after a sitting, not at every autosave.
- **A plain collection never holds words or titles of encrypted Folios.** A word
  index gives away much of the text. Secrets are never indexed anywhere.
- Text that is deleted for good also disappears from the index.
- If two devices changed it, the newer file stays, and each device adds the
  Folios again that it had changed itself.

### 7.4 Files in a collection

For sending, backup and automation. A `.rno` is stored uncompressed and opens
about as fast as a separate file (0.4 ms instead of 0.3 ms for 1 MiB).

- An encrypted `.rni` can itself be a file in a plain collection. It then keeps
  its own members, but its name is visible.
- SQLite limits one blob to about 1 GB by default. Larger Folios can't be put
  into a collection.
- Whoever receives a collection doesn't trust it: sizes are checked before
  unpacking, names follow the rules above, and nothing runs by itself.
- Not for daily work: every change would upload everything.

### 7.5 File names

One convention for the names of `.rno` and `.rni` files that Inforno makes up
itself, and for folders that it creates: **`a`–`z`, `0`–`9` and `_`, nothing
else.** Words are separated by one underscore. No capitals, spaces or dashes.

**A file name that a person types is never changed,** Cyrillic included. A Folio has
no title inside: its file name is its only name, except where an index gives it
another one.

Inforno makes the name from a text such as the title of a chat, in this order:

1. Lower case. Cyrillic is written in Latin letters: `ж` zh, `х` kh, `ц` ts, `ч`
   ch, `ш` sh, `щ` shch, `ы` y, `й` y, `э` e, `ё` yo, `ю` yu, `я` ya, `ъ` and `ь`
   nothing. Ukrainian and Belarusian: `і` i, `ї` yi, `є` ye, `ґ` g, `ў` u. Accents
   are dropped.
2. Every other run of characters becomes one `_`. None at the start or end.
3. At most 60 characters. If nothing is left, the name is `folio`.
4. Names that Windows reserves get `_folio` added.
5. If the name is taken, `_2`, `_3` and so on.

| Text | File |
|---|---|
| Поездка в Ригу | `poezdka_v_rigu.rno` |
| Щи да каша: рецепты №2 | `shchi_da_kasha_retsepty_2.rno` |
| Kārlis & Žanna | `karlis_zanna.rno` |
| Notes 2026-12-25 | `notes_2026_12_25.rno` |
| 日記 | `folio.rno` |

- Renaming a chat later doesn't rename the file.
- **Files with other names still work.** They are listed and opened, and never
  renamed on their own.
- Save dialogs suggest the Folio's own name, with `_2` if it's taken, or `_new`
  for new keys. Only the Home Folio gets its name from the chat in front. An
  encrypted copy of it is called `folio`, so the name says nothing.
- `poezdka_v_rigu.rno` is shown as "Poezdka v rigu". A title from `index.rni`
  replaces it. A group for a folder can have a title of its own in the index.
- One function does this, `inforno_folio::names`, with the table above as its
  test. On the Web the user types the name, so `fileName` keeps it.

## 8 New tables in a Folio

**Not approved yet. I ask again before any change to the schema.** Existing
tables stay as they are, and none of them points to a new one. Without these
tables a Folio works as before, and it only gets one when it is needed. Current
versions of Inforno already accept extra tables.

| Table | Contents | Stage |
|---|---|---|
| `rno_setting` | Name and value: defaults for history. Never a title or an ID | History |
| `rno_secret` | ID, name, who can open it, sealed bytes | Secrets |
| `rno_history` | ID, chat, message, old text, time, member ID | History |

**Secrets.** An entry is sealed either with `K(editors' key, "RNI1/secret")`, for
the owner and editors in an encrypted `.rni`, or for the public key of a named outside
service such as a helper next to ComfyUI. The second kind works in a plain `.rno`
too. The ID of the entry and of the container are part of the associated data, so
an entry can't be moved unnoticed. A plain `.rno` has no such ID, so there an entry
can be copied into another Folio. The layout is fixed in that stage.

**History.** Inforno writes it itself, without triggers, because the Web refuses
Folios with unknown triggers on `rno_` tables. Off by default, switched on per
Folio or chat, for 90 days or forever.

## 9 Libraries

| Crate | For | Version | Licence | Reviews | New? |
|---|---|---|---|---|---|
| `chacha20poly1305` | Encryption | 0.11.0 | Apache-2.0 or MIT | NCC Group 2020, an older version, no significant findings | In use |
| `argon2` | Access codes | 0.6.0 | MIT or Apache-2.0 | None found | In use |
| `zeroize`, `getrandom`, `bech32`, `bip39`, `zstd` | As today | – | – | – | In use |
| **`ed25519-dalek`** | Signatures | 3.0.0 | BSD-3-Clause | Quarkslab 2019, an older version, only a brief look at this crate | Approved |
| **`sha2`** | `H` | 0.11.3 | MIT or Apache-2.0 | None found | Approved |
| **`hkdf`** | `K` | 0.13.0 | MIT or Apache-2.0 | None found | Approved |

- `ed25519-dalek` uses `curve25519-dalek`. Up to 5.0.0 it can calculate wrongly
  with AVX-512 (RUSTSEC-2026-0620, November 2026). Inforno's builds don't switch
  that on, and the lockfile has 5.1.1.
- All three are maintained, and `cargo` offers these as current versions. The
  root lockfile already contains `sha2` 0.11, `hkdf` 0.13 and `ed25519-dalek`
  2.2 through other crates. For the Web lockfile they are new.
- `ed25519-dalek` before 2.0 had a flaw (RUSTSEC-2022-0093) that could reveal a
  private key if someone passed the wrong public key. Since 2.0 that isn't
  possible in the normal interface. We always derive the public key ourselves.
- **Size on the Web:** the encryption module is only downloaded for encrypted Folios.
  Compressed with gzip it has 271 KB. The one for `.rne` had 174 KB. Most of the growth
  is the arithmetic for signatures, and SHA-512.
- It is built for speed (`opt-level = 3`), and the main module for size. For 49 KB more,
  large Folios are saved and opened about 35 to 40 % faster. Argon2id hardly changes.
  The option `fast` of `ed25519-dalek` stays off, because signatures are fast enough.

**Not needed now: encryption for public keys.** It is needed later for sealed
messages to services, bundles for other machines, and a recovery key per Realm.
It should then be the hybrid of X25519 and ML-KEM-768. Its standard for HPKE is
still a draft (`draft-ietf-hpke-pq-05`, July 2026), and the Rust crate `x-wing`
is at 0.1.1. Waiting costs nothing, because slot kinds can be added without a
new format version.

## 10 How the app looks

**No locks.** Lists, tabs and window titles look the same for encrypted and
plain Folios. The 🔒 in lists and status, the badge on the Web and the separate
"Lock" button in its bar go away. Whether a Folio is encrypted appears only in
"About this file…", and as a remark when saving a copy or sending. This helps
with screenshots and screen sharing, not against someone who has the file.

```text
Who can access this file?

  owner       owner                            you
  boris       editor                           [New code…] [Remove]
  vera        reader                           [New code…] [Remove]

  Remove works from the next save on. They keep the versions they have.
  They also keep access to the shared folder. Remove them there too.

  [Add someone…]          Last saves ▸          [New keys for everyone…]
```

No confirmation popups. The remarks stand next to the buttons.

| Place | English | Russian (Desktop) |
|---|---|---|
| Menu | Who can access this file? | Кто имеет доступ к файлу? |
| Menu | About this file… | Об этом файле… |
| Roles | owner · editor · reader | владелец · редактор · читатель |
| Button | Add someone… | Добавить участника… |
| After adding | This code is shown once. Pass it on safely: chats keep messages. | Код показывается один раз. Передайте его надёжным способом: переписка сохраняется в чатах. |
| Next to Remove | Works from the next save on. They keep the versions they have. | Действует со следующего сохранения. Прежние версии у участника останутся. |
| Next to Remove | They also keep access to the shared folder. Remove them there too. | Доступ к общей папке у участника тоже останется. Закройте его отдельно. |
| After removing an editor | They may have copied API keys. Replace those at the provider. | Редактор мог скопировать API-ключи. Замените их у провайдера. |
| Button | New code… | Новый код… |
| The owner's code | I forgot my code | Я забыл(а) код |
| The owner's code | Someone may have seen my code | Мой код мог увидеть кто-то ещё |
| Next to New keys | Everyone needs a new code. The old file still opens with the old ones, so delete it. | Всем понадобятся новые коды. Старый файл по-прежнему открывается старыми, поэтому удалите его. |
| Error | Wrong code, or you are no longer a coauthor of this Folio. | Неверный код, или вы больше не соавтор этого Фолианта. |
| Error | Your access to this Folio has ended. Your unsaved text is still here. | Ваш доступ к этому Фолианту прекращён. Несохранённый текст остался здесь. |
| Error | This file has an older member list than you have already seen. Someone may have put back an old copy. | В этом файле более старый список участников, чем вы уже видели. Возможно, кто-то вернул старую копию. |
| Error | This version was saved by a coauthor who may only read. | Эту версию сохранил соавтор, которому разрешено только чтение. |
| Error | A version you saw on {date} is missing here. | Здесь нет версии от {date}, которую вы уже видели. |
| Reader, in the bar | Only for reading | Только для чтения |
| The same, for whoever may edit | Only for reading ✏ | Только для чтения ✏ |
| Unsaved text of a new reader | Your changes are only in this window, not in the file. | Ваши изменения есть только в этом окне, а не в файле. |
| Plain copy for anyone who can't save | Go on in my own copy… | Продолжить в своей копии… |
| Beside it | Not encrypted. In a synced folder, its provider can read it. | Не зашифрована. В синхронизируемой папке её сможет прочитать провайдер. |
| Copy for anyone but the owner | Save an encrypted copy of your own… | Сохранить свою зашифрованную копию… |
| Sending | Not encrypted. Anyone who gets this file can read it. | Файл не зашифрован. Его сможет прочитать любой, кто его получит. |

The Web uses the same texts with «фолио» instead of «Фолиант»: «к этому фолио»,
«этот фолио».

## 11 Rejected alternatives

| Idea | Why not |
|---|---|
| **A key pair per member** (HPKE, `age`) | Not needed while only the owner manages members, and weaker against future quantum computers unless ML-KEM is added. See section 1 |
| **Several owners, a tree of members** | Simplified with you: one owner and a flat list |
| **Several data keys for hidden chats** | Too complex. Use a second Folio |
| **One salt per member** | Up to 64 Argon2id runs per unlock. With one salt, a thief can test each guess against all members at once. A code has 70 random bits. 64 members lower that to 64 bits, each guess with a full Argon2id run, which is acceptable |
| **A MAC instead of signatures** | Whoever can check a MAC can also make one, so readers could write |
| **Without locators, trying every slot** | Works too, but one ciphertext could then be made to fit several keys |
| **A chain without the list of records** | If several saves happened in between, a device couldn't tell a newer version from a branch |
| **A real blockchain** | Agreement between computers needs a network. Here people decide |
| **SQLCipher or page encryption** | It protects single pages, not the state of the whole file, and adds a large dependency to the Web |
| **Saving only changed blocks** | Dropped with you. The layout doesn't prevent it later: blocks are already separate |
| **A plain format with its own small file system** | SQLite already does this |
| **Passing on ownership** | The old owner could always sign another list from an old copy. New keys are more honest |
| **An end date for members** | Dropped with you. It stops saving but not reading, and it makes every file depend on clocks. "Remove" does more |

## 12 Tests

Before the codec there was a throwaway model in Python (libsodium, libargon2) of the
layout above. It passes 29 checks and isn't part of the repository.

| Required test | In the model |
|---|---|
| Removed member with code, member secret, old data key and old copies opens nothing newer | Passed |
| Removed member builds a valid-looking file | Refused by every device that has seen the removal. **Accepted by a new device,** see section 2, point 4 |
| Removed member makes himself owner | Refused |
| Reader saves, or swaps contents under a genuine record | Refused |
| Editor changes the member list; old list with new contents | Refused |
| Two people save at once; the owner changes the list on two devices | Noticed |
| 372 changed bits; 700 truncated files; a claimed size of 1 EiB | Refused. The truncated and oversized files before Argon2id ran |
| One Argon2id run per unlock, none with the recovery key | Passed |
| A removed member still has the Folio open | Not in the model. In the crate below, on the Desktop, and on the Web in the next step of stage D |
| Removal interrupted at every step | Not in the model. In the crate below, and in the apps in stages C and D |

Your second test can't hold for *every* member, only for devices that have seen
the removal. I'd word it that way. The test that version 1 files still open and
save is dropped together with `.rne`.

**An independent writer and reader.** `tests/vector.py` is written from this document
alone and shares no code with the crate.

- It makes `tests/vector.hex`, which the crate must open.
- It opens 14 containers that the crate writes with `examples/interop.rs`: a new one,
  after every kind of change of members, with contents of one to four blocks, and with
  511 to 514 sittings. It follows section 4 up to the SQLite marker, and compares the
  image, the list, everyone's role and what a device would remember. Codes that were
  replaced must not open anything.
- It refuses these containers after a changed bit or a cut, at some 200 places in each.
- 14 errors planted in the crate, such as another label or a wrong order of bytes, were
  all noticed by the reader.

**In the crate** there are tests for:

| Test | Result |
|---|---|
| Two containers from Python: one member, and one with every kind of entry | Open with every code |
| Every single bit of both, changed | Refused |
| Both cut off at every length; claims of 1 EiB; wrong counts and lengths | Refused before Argon2id |
| Saves by a reader, a former member or a stranger | Refused |
| Records left out or in another order; other contents; a list not signed by the owner | Refused |
| Two frames, a frame without an end, a dictionary, a window of 16 MiB | Refused |
| Saves dated 1969, nine years ahead, and at the ends of the range | Open |
| 520 sittings; the beginning cut off, below 512 and at 512 | Open; refused |
| An old file put back; two people save at once | "Missing" on every device that saw the other version |
| Autosave; the same list sealed again; a save dropped after 512 sittings | No false alarm |
| An editor claims someone else's session to replace their save | "Missing" |
| Add, remove, change role, nickname or code | Works. Everyone else's slots stay byte for byte the same |
| A removed member with code, member secret and old data key; an old code after a new one | Open nothing newer |
| A former editor who is now a reader signs a save with his old ID or list number | Refused |
| The owner's code or recovery key replaced alone | The other one still works. The secret from an old copy still fits, as 5.4 says |
| New keys | Nothing from the old container opens the new one |
| An editor or a reader changes members | Refused |
| A session goes on with a newer file | Gets the new keys and role, without Argon2id |
| Nicknames that break the rules, look like the owner's, or are there twice | Refused |
| A copy after a conflict, with codes replaced elsewhere | Opens with the new codes only. A device that knows the other saves notices that they are missing |
| An older list, a rival list, a file with another owner | Refused, also by sessions that are open |
| A removed member still has the Folio open | "Ended", and his session is unchanged. What he saves into an old copy is refused by whoever has seen the removal |
| A removal is dropped, or its file cut off at any length | Everyone still opens the old file. Nobody opens the other or is told that access ended |
| Autosave, or someone's first save, while the owner prepares a change | Nothing is lost, or the change must be made again |
| 150 changes and saves in a row | The list always has exactly who it should |
| 64 members, 1,024 slots, 1 MiB, the last list number | Refused beyond that |
| Copies that go different ways; a file that was moved; a known copy with an older list | No remark |
| A backup, an old file in place of a newer one, a separate version | A remark, and nothing is saved until someone continues |
| A session goes back to its own save after someone else saved | The next save doesn't claim the other one. Impossible once the beginning of the list is gone |
| The locators in a file, and the one of the credential that was used or made | The same as worked out from the credential. Without any key, and without a second run of Argon2id |

## 13 Stages

- **B. Codec** (done): the crate `inforno_rni`. (1) Layout,
  creating and opening. (2) Saving, records, and what a device remembers. (3) Members
  and new keys. (4) An independent reader in Python, and measurements in the browser.
- **C. Desktop and Web open and save** `.rni` with one member. (1) Both apps switch, and
  `inforno_rne` is deleted (done). (2) The new record of saved codes, at the end of
  section 6 (done). (3) What a device remembers, and going on with a newer file (done). (4) No
  size limit on the Web, and the note of 3.3 (done).
- **D. Members.** (1) Being a member: on the Desktop (done), then on the Web. (2) The owner
  manages them on the Desktop. (3) The same on the Web. (4) New keys for a shared
  Folio, and two lists.
- **Outside review,** before RC1.
- Later: collections, secrets, history, `autorno`.

`.rne` is dropped without conversion, since nobody uses it.

## 14 Open points

**Decided by Alex**

1. `ed25519-dalek`, `sha2` and `hkdf` may be added.
2. Only the owner gives members a new code (5.3). In the simplest case the owner is the only
   user. An organization needs someone in charge anyway.
3. Nothing from `.rne` is kept: no files, no saved codes.
4. The recovery key starts with `rnikey1`.
5. File names that Inforno makes up follow 7.5.
6. A plain Folio has no title and no ID.
7. No end dates. Time is only a note, and no file ever expires.
8. A list of fewer than 512 saves must begin with the first one (3.4).
9. Devices accept a later save of the same sitting, and compare the part of the list
   that the owner signs (section 6).
10. Whoever leaves without a save in the file disappears from the list at once (3.2).
11. The owner may replace only a lost recovery key, with the same warning as for the code
    (5.4).
12. After new keys, the list of saves starts from zero (5.4).
13. Lists that the owner changed on two devices are combined in stage D, not by the codec
    (5.5).
14. No fixed limit for the size of a Folio, on the Web either. A remark says that some
    devices may not open a large one (3.3).
15. The one who manages members is called the owner, in the nickname too. Nicknames
    follow the convention for file names (3.2).
16. Saved codes have one entry for each container ID and locator, not only for each
    container ID. A recovery key can be saved like a code (section 6).
17. The newest save is remembered for each file, not only for each container. An older copy
    that the device knows stays writable, also with an older member list. An unknown one
    opens read-only until someone continues from it (section 6).
18. No ID that is a number is larger than 9,007,199,254,740,991 (2^53 - 1), so that it
    can go through JSON and back without being changed ([DESIGN.md](../DESIGN.md#ids)).
19. The apps call every member a coauthor, whatever their role (section 1).
20. A reader only reads, and goes on in a copy of their own: plain, or encrypted in a
    container of its own (5.7). Whoever had unsaved text when they became a reader, or when
    their access ended, can go on typing in that window until then.
21. What encryption is for: remote storage and working together, not protecting the
    computer where Inforno runs ([DESIGN.md](../DESIGN.md#what-encryption-is-for)).

**For an outside reviewer**

1. Is the path from code to member secret to entry to data key sound, with one
   salt for the file and the locator as commitment?
2. Does anything visible (member tags, locators, lengths) reveal more than
   section 2 says?
3. Is it enough that a member trusts the owner's public key only through their own
   entry?
4. Can a reader or removed editor combine genuine parts of different versions
   into a file that passes section 4?
5. Is replacing the newest record within a session safe for the check in
   section 6, with the four conditions given there?
6. Is there a better answer to the forged old copy without a server?
