# .rni encrypted Folios

An `.rno` file is an ordinary SQLite Folio and stays the default for local
work. An `.rni` file holds the same complete SQLite image, compressed and
encrypted, in the [RNI format](../inforno_rni/FORMAT_RNI.md). Encrypt a Folio
when the file will be stored somewhere else, or when several people work on it. Opening and saving an `.rni` file never requires a
manual plaintext export.

A file can have several **coauthors**: its owner, editors and readers. The format
document calls them members. The apps can't add any yet. What the Desktop does for those who
aren't the owner is [below](#coauthors-on-the-desktop). The first bytes of a file decide what it is, never its
name. An `.rni` can also be a collection of Folios. Both apps say that they can't
open one yet, before they ask for a code. The earlier format `.rne` can't be
opened any more.

## What encryption protects

It is for remote storage and for working together, and not there to protect the computer
where Inforno runs. [DESIGN.md](../DESIGN.md#what-encryption-is-for) says why, and what
follows from it. Whoever controls a computer can read memory, capture what is typed or
replace the program.

"Remember on this device" in the browser and "Unlock with one click on this
device" on the desktop make an encrypted Folio about as safe as the user
account or browser profile on that device. Say this plainly in the UI.

## Credentials

Nobody chooses a passphrase. Creating or encrypting a Folio generates:

- an access code for daily unlocking, 14 characters such as `7KQ3XRMV9HW2PD`,
- a recovery key, shown both as an `rnikey1…` code and as 24 words.

Either one unlocks. The access code is only shorter to type. Inforno never sends
them to inforn.ing or anyone else, and saves one on the device only if the user
chooses that. Both are shown once, hidden until
the user reveals them, with copy buttons and an explicit text file download.
While hidden, the page holds only placeholders, so the values cannot be read from the
screen, a screenshot or the document. Copying and saving work without
revealing them. The user must
confirm that they stored them before the Folio is created. Losing every
copy of both means losing the Folio. A new access code or recovery key can
be generated while unlocked. The old one still opens earlier copies.

Neither is enough if someone else may have seen the old one. Whoever has an
earlier copy and its access code can get the owner's secret from it, and with
that open later versions of the same file. After a lost device, use "Save a
copy with new keys" on the desktop. It makes a new container with its own ID,
secrets, access code and recovery key. Then delete the old file and its copies.
Whoever already has an old copy can still read that copy.

Never let a passkey, hardware key, device secret or Vaultorno locker become
the only way to open a Folio. The recovery key always works offline, in any
browser and on any domain.

## Web

- Encryption runs in a dedicated worker with its own small WASM module,
  `inforno_rni_web`, downloaded the first time an encrypted Folio is
  created, opened or unlocked. Plain `.rno` users never download it. The
  access code, recovery key and all other keys never enter the main module.
- IndexedDB stores only the container for an encrypted Folio, including
  drafts. Its record keeps a plaintext nickname and no navigation. A record
  marked as encrypted refuses unencrypted bytes in the same transaction that
  checks the revision.
- The nickname defaults to the file name or the name typed when creating.
  The original file name is not stored. The tab title stays "Inforno Web".
- Reloading always starts locked. "Remember on this device" stores the
  credential wrapped by a non-extractable WebCrypto key in IndexedDB, so
  unlocking takes one click. It is a convenience, not a backup. Beside it is the
  [locator](../inforno_rni/FORMAT_RNI.md#saved-codes-and-keys) of the credential.
  If the stored container hasn't got it, for example because the file was changed
  elsewhere, there is no button, the credential is not tried, and the locked screen
  says that it belongs to another version. Looking for it loads the encryption
  module, but only if something is remembered for this Folio.
- What is remembered belongs to one record in this browser. When its access code or
  recovery key is replaced here, the new one takes the place of the old one.
- The browser's own password manager may offer to save the access code or
  recovery key and may sync it to an online account. Inforno cannot prevent
  that. The fields are not marked as a login, and the dialog warns first.
- Lock saves first and refuses if saving fails. It closes the database and
  ends the worker. Fragments of the decrypted Folio may remain in the tab's
  memory until the tab closes.
- A conflict copy stays encrypted. It takes over newer codes first, so a
  stale tab cannot restore an access code changed elsewhere. It doesn't take
  over the other tab's list of saves, because it hasn't got those changes.
- There is no fixed limit for the size, for plain Folios either. From 64 MiB on, a remark
  beside the download says that some devices or browsers may not open the Folio. Saving is
  never refused because of the size. In memory, a Folio can have just under 2 GiB, and the
  browser often has room for less ([section 3.3](../inforno_rni/FORMAT_RNI.md#33-limits)).
- If a tab ends while it opens a Folio, the next start doesn't open that one by itself. It
  says that the Folio may be too large for this device, and "Try again" opens it.
  `static/opening.js` keeps the note about it.
- If memory runs out, the Folio that is open stays open, and the page says so. If it runs
  out in the encryption worker, the page starts another worker.
- This browser remembers which versions it has seen, for each record and each file
  in a folder ([section 6](../inforno_rni/FORMAT_RNI.md#6-what-a-device-remembers) of the
  format). An older or separate version opens with a remark, and nothing is saved in
  it until "Continue from this version". A picked file is stored as it is.
- If the encryption worker stops, the code brings the keys back. A copy made after
  that doesn't claim to follow what another tab has saved meanwhile.
- A download is the stored container, not a save of its own. Otherwise it
  would have a save that no later version knows.
- A record of the earlier format `.rne` stays in the list until it is deleted.
  It can't be opened, and the app starts without it.
- Converting a plain Folio creates an encrypted copy. The plain browser copy
  stays until deleted. Earlier downloads and backups stay readable.
- Exporting an unencrypted `.rno` always asks first.
- The browser copy is not a backup, and keys alone cannot restore a lost
  Folio. The credentials dialog says so and suggests downloading the
  `.rni` after changes. After a new access code or recovery key, it says
  that earlier downloads don't open with the new one. The locked screen
  says that the copy lives in this browser, unless the Folio is a file in
  an opened folder. The credentials text file
  says that it holds keys, not notes. The app never claims that a
  download was kept or is current.
- An `.rni` file in an opened folder is saved into that file, and only as a
  complete container. The browser's copy is just as encrypted, and goes once
  the file is written and another Folio is opened. A remembered credential
  stays. If the file changes elsewhere and nothing is unsaved, the Folio goes on
  with the new version, and needs no code for that. It locks if the file isn't a
  later version of the one that is open. If there are edits, it keeps them for a
  copy. New encrypted
  Folios are made in the browser. Download them into the folder.

## Desktop

`inforno_core::db::protected` opens an `.rni` file into an in-memory SQLite
connection. Its journal is in memory and `temp_store=MEMORY` keeps sorts,
temporary tables and VACUUM there too. `connect_folio_db` refuses any `.rni`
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
- Desktop writers guard the file while checking which save it has
  and replacing the container. Each save has 24 new bytes for that, the nonce
  of its list of saves. An overlapping writer, another save or a
  missing original stops autosave. Save As to another name keeps both
  versions on conflict. Opening a file skips active temporary files.
  These checks coordinate local Inforno instances. Other editors and
  remote filesystems may ignore locks.
- Another window or device that saves the file shows up within a second or two, if
  nothing here is unsaved. No code is needed, also if the code was changed. If the
  file isn't a later version of the open one, the open one stays and counts as not
  saved.
- `inforno_core::db::versions` remembers which versions this device has seen, in
  `folio_versions.json` in Inforno's data folder ([section
  6](../inforno_rni/FORMAT_RNI.md#6-what-a-device-remembers) of the format). It has paths,
  container IDs and signed save records, but no keys, codes or text. An older or separate
  version opens with a remark, and nothing is saved in it until "Continue from this
  version". If the record is missing or damaged, there is nothing to compare.
- Reloading, opening another Folio, switching Realms and locking save first
  and stay if saving fails. Closing the window waits for the last save. If
  it fails, a dialog offers to retry, Save As or quit without saving.
- Clear Folio keeps working on the in-memory connection and saves.
- Save As, Save a Copy and the plain copy are written on a background thread, like autosave,
  one after the other. Typing goes on, and what is typed during Save As goes into the new
  file. Locking, opening another Folio and closing the window wait for them. If a copy
  fails then, the Folio stays open and the app says so.
- An encrypted Folio is in memory, so it can have just under 2 GiB. If it can't grow any
  more, a new note stays in its field, with the reason.
- Save As writes the current state with the same credentials and continues
  there. The old file stays, as last saved. Both have the same container ID,
  like copies made by any other program. If an
  access code or recovery key was changed elsewhere, the new file takes over
  the changed one and a notice says so. It keeps its own list of saves. An earlier version of the file, for
  example one restored by a sync service, doesn't bring an old one back.
- New access codes and recovery keys take effect only once a container
  saved with them is stored. Cancelling changes nothing.
- "Save a plain copy" asks first. "Save an encrypted copy" encrypts a plain
  Folio into a new `.rni` and opens it, leaving the plain file unchanged.
- "Save a copy with new keys" encrypts an open `.rni` into a new container
  that shares no key with the old one, and continues there. The old file
  stays, and the notice says to delete it. The open Folio's own file is
  refused as the destination. The contents go from memory straight into the
  new container.
- The Home Folio stays `.rno`. Opening a downloaded `.rni` keeps it
  encrypted unless the user chooses a plain copy.
- The decrypted Folio can be swapped to disk like any memory of the app.
  Drafts that are not yet notes are not saved, as with `.rno` files.

### Coauthors on the Desktop

- **Everyone but the owner** has no "New access code…" and "New recovery key…". Instead of
  a copy with new keys there is "Save an encrypted copy of your own…". It is the same
  thing: a container with one member, its owner.
- **A reader** is always in the [reading mode](#the-reading-mode-on-the-desktop). A strip under the menu bar has
  "Go on in my own copy…" and "Save an encrypted copy of your own…" ([section
  5.7](../inforno_rni/FORMAT_RNI.md#57-what-someone-can-do-who-may-only-read)). There is no
  Save As. Save a Copy copies the file as it is.
- **"Go on in my own copy…"** saves the whole Folio as an ordinary `.rno` and goes on there. The
  shared `.rni` stays as it is. The suggested name has the nickname, `notebook_vera.rno`, and
  the suggested folder is Inforno's own. There is no popup, only the remark beside the
  button. If someone picks the folder of the shared file, or one below it, Inforno says
  before it saves that the folder may be synced. (Not for its own folder, unless the
  shared file is in there.) They can still save there. The copy isn't
  one of a Realm's Folios, so an open Realm closes.
- **If the role changes** while the Folio is open and nothing is unsaved, it goes on with
  the new role. A reader who becomes an editor stays in the reading mode until they click.
  An editor with unsaved text who becomes a reader can go on typing in that window. Notes that
  the file hasn't got say "Only here", and the strip has "Drop my changes" too. After that
  they only read. If they become an editor again, that is a conflict, because the changes follow an
  older version. Save As keeps them.
- **If access has ended,** the text stays, and they can go on typing in that window. The strip
  offers both kinds of copy, and closing without one. Save As into the same container is
  refused, also by `inforno_core`. Nothing that this device remembers is deleted, and if the
  save that is open comes back into the file, everything goes on.
- Closing the window, locking or opening another Folio doesn't drop such changes
  silently. A plain copy of everything counts as saved. An exported chat doesn't, because the
  others may have changes too.
- For the owner, a file that looks as if their access had ended is damaged, because nobody
  can remove them.

### The reading mode on the Desktop

Anyone can open any Folio only for reading, plain or encrypted: to look at something from
someone else without running a script or changing something unnoticed. For readers it isn't
a choice.

- **How:** "Open for reading" in the menu of each Folio in the tab "Folios", "Only for
  reading" in the Folio menu for the open one, or `--read-only`. It isn't remembered for the
  next time. The bar says "Only for reading ✏", and a click on that starts editing.
- **Not there:** typing, Edit, message options, new chats, renaming, moving and deleting, the
  prompt and the talkers, Clear Folio, new access codes, ▶ Run, and the workflow editor.
  Presets can be looked at.
- **What stays:** reading, scrolling, folding, search, copying text, export and the copies.
  "Raw" shows the source of a note, where text can be selected and copied.
- **Files** that a code block names open in the same mode, in the file view and in the merge
  tool, and so does "Edit" in the top bar. Save and Merge aren't there. A file with changes
  from before can still be saved. The inline diff is off, because it looks into the file as
  soon as it is drawn.
- **Below the buttons,** SQLite itself refuses to write, and a plain Folio is open only for
  reading. A file without a Folio in it stays as it is. After a program stopped in the
  middle of writing, SQLite has to repair the file before anyone can read it. Then Inforno
  asks to open it once for editing.
- The mode belongs to the file. Whoever goes on in a copy, with Save As for example, can edit
  there.
- On the Web, it is the next step.

### Unlock with one click on this device

This is optional, off by default, and never opens anything by itself.
`inforno_core::device_unlock` keeps the record and
`inforno_gui/src/device_unlock.rs` shows it.

- The device stores what was typed, an access code or a recovery key, and never
  the other one too. A derived key would only look safer. The note under the box
  says which one it will be. Nothing about it goes into the file.
- It is saved only after it has opened the Folio. The entry belongs to the
  container ID and to the locator of the credential, which every file that it
  opens has. So Inforno knows without trying whether it fits. If not, there is no
  button, and the dialog says that another version of this Folio is saved and asks.
- Versions of a Folio with different codes can each be saved.
- Storage is the Vaultorno daemon, or without it `systemd-creds --user`
  (systemd 256 or newer) or Windows DPAPI. The dialog says which one and
  what it doesn't protect against. Before offering anything without the
  daemon, Inforno seals and unseals a test value. There is no storage on
  macOS yet.
- It has no time limit unless the user picks one. A credential past its limit is
  never used and is deleted at the next look at the record.
- When the saved access code or recovery key is replaced, the file is written
  first and the record second. After a crash in between, Inforno asks for the new
  one. The old one stays saved, because older versions of the file need it. If
  the user no longer wants one-click unlock, all of them are forgotten.
- "Forget on this device" is in the dialog and in the Folio menu. It works
  while the Folio is locked and while saving it fails, and removes what is saved for
  every version of this Folio. The API Keys window lists every saved code and key by
  file name, also after the file was deleted, and can forget a single one.
- It doesn't protect against someone at the unlocked computer or an
  administrator. Without the daemon, any program running as the user can
  read what is saved.

## Later slots

Consider a key file, YubiKey FIDO2 hmac-secret, WebAuthn PRF where
available, and local TPM 2.0 unlock. The format has room for other kinds of
slots, and programs that don't know one skip it. Passkeys belong to the website's domain, so they
must stay optional. Keep machine-bound material on that machine.
