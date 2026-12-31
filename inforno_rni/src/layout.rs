//! The bytes of sections 3.1 to 3.4. Reading here means checking counts and
//! lengths only. Nothing is decrypted, and no memory is reserved because a
//! file claims a size.
use crate::{Error, Result, crypto::{NONCE, TAG}};

pub(crate) const START: usize = 64;
pub(crate) const FIXED: usize = 40;
pub(crate) const SLOT: usize = 128;
pub(crate) const ENTRY: usize = 168;
pub(crate) const RECORD: usize = 256;
pub(crate) const SIGNATURE: usize = 64;
/// Contents are sealed in blocks of this size.
pub(crate) const BLOCK: usize = 65536;
/// What a nonce and a tag add to sealed bytes.
pub(crate) const SEALED: usize = NONCE + TAG;
/// The saves block without its records.
pub(crate) const SAVES: usize = SEALED + 2;

pub(crate) const MAX_ACCESS: usize = 1 << 20;
pub(crate) const MAX_SLOTS: usize = 1024;
pub(crate) const MAX_MEMBERS: usize = 256;
/// Active members that Inforno makes. It reads up to `MAX_MEMBERS`.
pub const MAX_ACTIVE: usize = 64;
pub(crate) const MAX_FORMER: usize = 1024;
/// The longest nickname.
pub(crate) const MAX_NAME: usize = 60;
/// The owner's nickname, always.
pub(crate) const OWNER: &str = "owner";
/// Sittings that a container remembers.
pub const MAX_RECORDS: usize = 512;

const MAGIC: &[u8; 4] = b"RNI\0";

/// What an encrypted `.rni` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folio = 1,
    Collection = 2,
}

/// The first 40 bytes, `F` in the format. They never change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Start(pub [u8; FIXED]);

impl Start {
    pub fn new(kind: Kind, id: [u8; 16], salt: [u8; 16]) -> Self {
        let mut bytes = [0; FIXED];
        bytes[..4].copy_from_slice(MAGIC);
        bytes[4..8].copy_from_slice(&[1, kind as u8, 1, 1]);
        bytes[8..24].copy_from_slice(&id);
        bytes[24..].copy_from_slice(&salt);
        Self(bytes)
    }

    /// `inspect` or `new` made sure that it is one of the two.
    pub fn kind(&self) -> Kind {
        if self.0[5] == Kind::Collection as u8 { Kind::Collection } else { Kind::Folio }
    }

    pub fn id(&self) -> [u8; 16] {
        array(&self.0[8..24])
    }

    pub fn salt(&self) -> [u8; 16] {
        array(&self.0[24..40])
    }
}

/// What anyone can read at the start of a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overview {
    pub kind: Kind,
    /// Stays the same for the life of the container.
    pub id: [u8; 16],
    pub(crate) access: usize,
    pub(crate) saves: usize,
}

impl Overview {
    /// How many bytes at the beginning of the file `locators` needs. At most
    /// 1 MiB and 64 bytes.
    pub fn head(&self) -> usize {
        START + self.access
    }

    /// The locator of every access code and recovery key that opens the file,
    /// readable without any of them. `file` is its beginning, at least `head`
    /// bytes. Anyone may have written them, so they only say which credential
    /// is worth trying.
    pub fn locators(&self, file: &[u8]) -> Result<Vec<Locator>> {
        Ok(Access::walk(file.get(START..self.head()).ok_or(Error::Size)?)?.locators())
    }

    /// Where the file has 24 bytes that are new with each save. With them, a
    /// program can tell two saves apart without a key.
    pub fn stamp(&self) -> std::ops::Range<usize> {
        self.head()..self.head() + NONCE
    }
}

/// Bytes whose length was checked before.
pub(crate) fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    bytes.try_into().expect("checked length")
}

/// Step 1 of opening. `start` is the beginning of the file, 64 bytes or more,
/// and `length` the real length of the whole file. So a program can refuse a
/// file before it reads the rest.
pub fn inspect(start: &[u8], length: u64) -> Result<Overview> {
    if !start.starts_with(MAGIC) {
        return Err(Error::Format);
    }
    let start: &[u8; START] = start.first_chunk().ok_or(Error::Size)?;
    let kind = match start[5] {
        1 => Kind::Folio,
        2 => Kind::Collection,
        _ => return Err(Error::Unsupported),
    };
    if start[4] != 1 || start[6..8] != [1, 1] || start[56..64] != [0; 8] {
        return Err(Error::Unsupported);
    }
    let access = u32::from_le_bytes(array(&start[40..44])) as usize;
    let saves = u32::from_le_bytes(array(&start[44..48])) as usize;
    let contents = u64::from_le_bytes(array(&start[48..56]));
    let records = saves.checked_sub(SAVES).ok_or(Error::Size)?;
    // Every block has a tag and at least one byte.
    let last = contents % (BLOCK + TAG) as u64;
    if access > MAX_ACCESS
        || !records.is_multiple_of(RECORD)
        || !(1..=MAX_RECORDS).contains(&(records / RECORD))
        || contents == 0
        || (1..=TAG as u64).contains(&last)
        || contents.checked_add((START + access + saves) as u64) != Some(length)
    {
        return Err(Error::Size);
    }
    Ok(Overview { kind, id: array(&start[8..24]), access, saves })
}

/// The next `n` bytes of `rest`.
fn take<'a>(rest: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (bytes, after) = rest.split_at_checked(n).ok_or(Error::Size)?;
    *rest = after;
    Ok(bytes)
}

fn take_u16(rest: &mut &[u8]) -> Result<usize> {
    Ok(u16::from_le_bytes(array(take(rest, 2)?)).into())
}

fn take_u32(rest: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(array(take(rest, 4)?)))
}

/// Names one credential of one container, section 3.2. It is visible in the
/// file and says nothing about the credential.
pub type Locator = [u8; 32];

/// One slot, whole. Those of an unknown kind have other lengths, and only
/// their kind and member tag mean anything here.
pub(crate) struct Slot<'a>(pub &'a [u8]);

impl<'a> Slot<'a> {
    pub const CODE: u8 = 1;
    pub const RECOVERY: u8 = 2;

    pub fn kind(&self) -> u8 {
        self.0[0]
    }

    /// Of a kind that this version knows.
    pub fn is_known(&self) -> bool {
        matches!(self.kind(), Self::CODE | Self::RECOVERY)
    }

    /// Whose slot it is. Every kind has this.
    pub fn tag(&self) -> &'a [u8] {
        &self.0[8..24]
    }

    /// Only in the kinds that this version knows.
    pub fn locator(&self) -> Locator {
        array(&self.0[24..56])
    }
}

/// The access block, section 3.2.
pub(crate) struct Access<'a> {
    pub list_number: u32,
    /// `P8` in the format: list number and counts.
    pub head: &'a [u8],
    /// All of them, unknown kinds too.
    pub slots: Vec<Slot<'a>>,
    pub entries: &'a [[u8; ENTRY]],
    /// The sealed owner's store.
    pub store: &'a [u8],
    /// `P` in the format: everything that the owner signs besides the list.
    pub signed: &'a [u8],
    pub list: &'a [u8],
}

impl<'a> Access<'a> {
    /// Step 2 of opening.
    pub fn walk(block: &'a [u8]) -> Result<Self> {
        let rest = &mut &*block;
        let head = take(rest, 8)?;
        let list_number = u32::from_le_bytes(array(&head[..4]));
        let slot_count = usize::from(u16::from_le_bytes(array(&head[4..6])));
        let members = usize::from(u16::from_le_bytes(array(&head[6..8])));
        if list_number == 0 || !(1..=MAX_SLOTS).contains(&slot_count) || !(1..=MAX_MEMBERS).contains(&members) {
            return Err(Error::Size);
        }
        let mut slots = Vec::new();
        for _ in 0..slot_count {
            let start = rest.first_chunk::<8>().ok_or(Error::Size)?;
            let length = u32::from_le_bytes(array(&start[4..])) as usize;
            // Every kind has a member tag, or the owner couldn't remove its slots.
            if !(24..=4096).contains(&length) || !length.is_multiple_of(8) {
                return Err(Error::Size);
            }
            let bytes = take(rest, length)?;
            let slot = Slot(bytes);
            if slot.is_known() {
                if start[1..4] != [0; 3] {
                    return Err(Error::Damaged);
                }
                if length != SLOT {
                    return Err(Error::Size);
                }
            }
            slots.push(slot);
        }
        let (entries, _) = take(rest, members * ENTRY)?.as_chunks();
        // The owner's store has 48 bytes for each member except the owner.
        if take_u32(rest)? as usize != SEALED + 48 * (members - 1) {
            return Err(Error::Size);
        }
        let store = take(rest, SEALED + 48 * (members - 1))?;
        let signed = &block[..block.len() - rest.len()];
        if take_u32(rest)? as usize != rest.len() {
            return Err(Error::Size);
        }
        Ok(Self { list_number, head, slots, entries, store, signed, list: rest })
    }

    pub fn locators(&self) -> Vec<Locator> {
        self.slots.iter().filter(|slot| slot.is_known()).map(Slot::locator).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Owner = 1,
    Editor = 2,
    Reader = 3,
}

/// One line of the member list, now or in the past.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: [u8; 16],
    pub role: Role,
    /// The list number at which they joined.
    pub joined: u32,
    /// The list number at which they left, `None` while active.
    pub left: Option<u32>,
    /// `owner` for the owner, and another nickname for everyone else.
    pub name: String,
    /// Checks their signatures.
    pub(crate) key: [u8; 32],
}

impl Member {
    /// Whether they could save under this list.
    pub(crate) fn may_save(&self, list_number: u32) -> bool {
        self.role != Role::Reader
            && self.joined <= list_number
            && self.left.is_none_or(|left| list_number < left)
    }
}

/// `a`–`z`, `0`–`9` and single underscores between them. Nothing that looks
/// like the owner's nickname: nobody else may seem to be the owner.
pub(crate) fn is_nickname(name: &str) -> bool {
    let word = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let looks = name.replace('_', "").replace('0', "o").replace('3', "e").replace("vv", "w");
    name.len() <= MAX_NAME && name.split('_').all(word) && !looks.contains(OWNER)
}

pub(crate) fn write_list(members: &[Member]) -> Vec<u8> {
    let mut out = (members.len() as u16).to_le_bytes().to_vec();
    for m in members {
        out.extend_from_slice(&m.id);
        out.extend_from_slice(&[m.role as u8, if m.left.is_some() { 2 } else { 1 }, 0, 0]);
        out.extend_from_slice(&m.joined.to_le_bytes());
        out.extend_from_slice(&m.left.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&m.key);
        out.extend_from_slice(&(m.name.len() as u16).to_le_bytes());
        out.extend_from_slice(m.name.as_bytes());
    }
    out
}

/// Read the list of an access block with this list number and this many
/// entries. The owner's signature is checked before.
pub(crate) fn read_list(bytes: &[u8], list_number: u32, active: usize) -> Result<Vec<Member>> {
    let rest = &mut &*bytes;
    let mut members: Vec<Member> = Vec::new();
    for _ in 0..take_u16(rest)? {
        let line = take(rest, 60)?;
        let role = match line[16] {
            1 => Role::Owner,
            2 => Role::Editor,
            3 => Role::Reader,
            _ => return Err(Error::Damaged),
        };
        let number = |at: usize| u32::from_le_bytes(array(&line[at..at + 4]));
        let (joined, left) = (number(20), number(24));
        let left = match (line[17], left) {
            (1, 0) => None,
            (2, left) if joined < left && left <= list_number => Some(left),
            _ => return Err(Error::Damaged),
        };
        let length = take_u16(rest)?;
        let name = std::str::from_utf8(take(rest, length)?).map_err(|_| Error::Damaged)?.to_owned();
        let named = if role == Role::Owner { name == OWNER } else { is_nickname(&name) };
        if line[18..20] != [0, 0] || !(1..=list_number).contains(&joined) || !named {
            return Err(Error::Damaged);
        }
        members.push(Member { id: array(&line[..16]), role, joined, left, name, key: array(&line[28..60]) });
    }
    let current = || members.iter().filter(|m| m.left.is_none());
    let mut ids: Vec<_> = members.iter().map(|m| m.id).collect();
    ids.sort_unstable();
    let mut names: Vec<_> = current().map(|m| &m.name).collect();
    names.sort_unstable();
    if !rest.is_empty()
        || current().filter(|m| m.role == Role::Owner).count() != 1
        || current().count() != active
        || members.len() - active > MAX_FORMER
        || ids.windows(2).any(|two| two[0] == two[1])
        || names.windows(2).any(|two| two[0] == two[1])
    {
        return Err(Error::Damaged);
    }
    Ok(members)
}

/// One save, section 3.4. Kept as its bytes, because the next one names
/// their fingerprint.
#[derive(Clone, PartialEq, Eq)]
pub struct Record(pub(crate) [u8; RECORD]);

impl Record {
    pub fn number(&self) -> u64 {
        u64::from_le_bytes(array(&self.0[..8]))
    }
    /// New each time a Folio is opened.
    pub fn session(&self) -> [u8; 16] {
        array(&self.0[8..24])
    }
    /// The member ID of whoever saved.
    pub fn author(&self) -> [u8; 16] {
        array(&self.0[24..40])
    }
    /// Unix seconds, by the clock of whoever saved. Only a note: a clock may be
    /// wrong, so nothing is decided by it.
    pub fn time(&self) -> i64 {
        i64::from_le_bytes(array(&self.0[40..48]))
    }
    pub fn list_number(&self) -> u32 {
        u32::from_le_bytes(array(&self.0[48..52]))
    }
    pub(crate) fn compression(&self) -> u8 {
        self.0[52]
    }
    pub(crate) fn reserved(&self) -> &[u8] {
        &self.0[53..56]
    }
    pub(crate) fn access(&self) -> [u8; 32] {
        array(&self.0[56..88])
    }
    pub(crate) fn previous(&self) -> [u8; 32] {
        array(&self.0[88..120])
    }
    pub(crate) fn contents(&self) -> [u8; 32] {
        array(&self.0[120..152])
    }
    pub(crate) fn nonce(&self) -> [u8; 32] {
        array(&self.0[152..184])
    }
    /// The length of the SQLite image.
    pub fn size(&self) -> u64 {
        u64::from_le_bytes(array(&self.0[184..192]))
    }
    /// Everything that the author signs.
    pub(crate) fn body(&self) -> &[u8] {
        &self.0[..RECORD - SIGNATURE]
    }
    pub(crate) fn signature(&self) -> [u8; SIGNATURE] {
        array(&self.0[RECORD - SIGNATURE..])
    }
}

impl std::fmt::Debug for Record {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "save {} at {}", self.number(), self.time())
    }
}
