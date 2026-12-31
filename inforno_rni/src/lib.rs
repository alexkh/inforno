//! The codec of encrypted `.rni` containers, sections 3 to 5 of
//! FORMAT_RNI.md, and the comparison of section 6. No files, no network and no
//! clock: the caller brings bytes, and the time as a note. Check a decrypted
//! Folio with `inforno_folio::image::decode` before use.
use zeroize::Zeroizing;

pub mod credential;
mod contents;
mod crypto;
mod layout;
mod members;
mod seen;

pub use layout::{Kind, Locator, MAX_ACTIVE, MAX_RECORDS, Member, Overview, Record, Role, inspect};
pub use members::{Change, NewKeys};
pub use seen::{Compared, Older, Seen};
use crypto::{derive, fresh, fresh_key, hash, public_key, seal, sign, stretch, unseal, unseal_with_nonce, verify};
use layout::{Access, MAX_ACCESS, RECORD, SAVES, SIGNATURE, START, Slot, Start, array};

pub type Key = Zeroizing<[u8; 32]>;
type Bytes = Zeroizing<Vec<u8>>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("not an encrypted .rni file")]
    Format,
    #[error("this .rni file needs a newer version")]
    Unsupported,
    #[error("incomplete file, or an invalid or excessive size")]
    Size,
    #[error("not an access code or recovery key")]
    Credential,
    #[error("wrong code, or no longer a member")]
    Locked,
    #[error("damaged or forged file")]
    Damaged,
    #[error("saved by someone who may not save")]
    Author,
    #[error("readers can't save")]
    ReadOnly,
    #[error("only the owner can change members")]
    NotOwner,
    #[error("no such active member, or not possible for them")]
    Member,
    #[error("too many members")]
    Full,
    #[error("the list or its saves changed meanwhile, so make this change again")]
    Changed,
    #[error("access to this container has ended")]
    Ended,
    #[error("an older member list, or another one with the same number")]
    OldList,
    #[error("another container, for example after new keys")]
    Other,
    #[error("invalid Zstandard frame or compression failure")]
    Compression,
    #[error("not a SQLite image")]
    Image,
    #[error("not a nickname, already taken, or too similar to `owner`")]
    Name,
    #[error("secure randomness unavailable")]
    Random,
    #[error("unable to derive a key")]
    Derivation,
}

/// Each credential works on its own. Neither is ever kept in a session.
pub enum Unlock<'a> {
    /// An access code in its canonical form.
    Code(&'a str),
    Recovery(&'a [u8; 32]),
}

/// An unlocked container. Drop it on lock. Never persist or log it.
pub struct Session {
    start: Start,
    /// The member secret of whoever unlocked it.
    secret: Key,
    data_key: Key,
    /// The access block as it is in the file.
    access: Vec<u8>,
    list_number: u32,
    /// Fingerprint of what the owner signed.
    list: [u8; 32],
    me: [u8; 16],
    members: Vec<Member>,
    records: Vec<Record>,
    /// The session ID for the records of this session.
    id: [u8; 16],
    /// See `Session::locator`.
    locator: Locator,
}

/// A container that is in no file yet. Its codes become valid when the bytes
/// from `save` are stored, so dropping it before changes nothing.
pub struct Prepared(Session);

/// One active member with everything that only the owner knows.
struct Holder {
    member: Member,
    secret: Key,
    /// Their sealed credentials, whole and of any kind.
    slots: Vec<Vec<u8>>,
}

impl Holder {
    /// Someone who joins at this list number.
    fn new(name: &str, role: Role, joined: u32, secret: Key, slots: Vec<Vec<u8>>, start: &Start) -> Result<Self> {
        let key = public_key(&secret, start);
        let member = Member { id: fresh()?, role, joined, left: None, name: name.to_owned(), key };
        Ok(Self { member, secret, slots })
    }
}

fn is_sqlite(image: &[u8]) -> Result<()> {
    if image.starts_with(b"SQLite format 3\0") { Ok(()) } else { Err(Error::Image) }
}

fn member_tag(secret: &Key, start: &Start) -> [u8; 16] {
    *derive(secret, start, &[b"RNI1/owner"])
}

/// The kind of slot that a credential opens, and its key material `x`.
fn material(unlock: Unlock<'_>, start: &Start) -> Result<(u8, Key)> {
    Ok(match unlock {
        Unlock::Code(code) => {
            if credential::canonical_code(code).is_none_or(|canonical| *canonical != code) {
                return Err(Error::Credential);
            }
            (Slot::CODE, stretch(code, &start.salt())?)
        }
        Unlock::Recovery(key) => (Slot::RECOVERY, Zeroizing::new(*key)),
    })
}

/// A slot that leads from a credential to `secret`.
fn seal_slot(unlock: Unlock<'_>, secret: &Key, start: &Start) -> Result<Vec<u8>> {
    let (kind, x) = material(unlock, start)?;
    let mut slot = vec![kind, 0, 0, 0];
    slot.extend_from_slice(&(layout::SLOT as u32).to_le_bytes());
    slot.extend_from_slice(&member_tag(secret, start));
    slot.extend_from_slice(&*derive::<32>(&x, start, &[b"RNI1/locator"]));
    let nonce = fresh()?;
    let mut sealed = Vec::with_capacity(32 + crypto::TAG);
    sealed.extend_from_slice(&**secret);
    seal(&derive(&x, start, &[b"RNI1/slot"]), &nonce, &[b"RNI1/slot", &start.0, &slot], &mut sealed)?;
    slot.extend_from_slice(&nonce);
    slot.extend_from_slice(&sealed);
    Ok(slot)
}

/// An access block with new keys for these active members, the owner first.
struct Sealed {
    block: Vec<u8>,
    data_key: Key,
    /// Of what the owner signed.
    fingerprint: [u8; 32],
    /// Everyone in the list, as a reader finds them there.
    members: Vec<Member>,
}

fn seal_access(start: &Start, list_number: u32, holders: &[Holder], former: Vec<Member>) -> Result<Sealed> {
    let (data_key, editors_key) = (fresh_key()?, fresh_key()?);
    let owner = &holders[0];
    let mut block = list_number.to_le_bytes().to_vec();
    let slots: usize = holders.iter().map(|h| h.slots.len()).sum();
    if slots > layout::MAX_SLOTS {
        return Err(Error::Size);
    }
    block.extend_from_slice(&(slots as u16).to_le_bytes());
    block.extend_from_slice(&(holders.len() as u16).to_le_bytes());
    let head = block.clone();
    for slot in holders.iter().flat_map(|h| &h.slots) {
        block.extend_from_slice(slot);
    }
    for Holder { member, secret, .. } in holders {
        let tag = member_tag(secret, start);
        let mut plain = Zeroizing::new(data_key.to_vec());
        plain.reserve_exact(96);
        plain.extend_from_slice(if member.role == Role::Reader { &[0; 32] } else { &*editors_key });
        plain.extend_from_slice(&owner.member.key);
        plain.extend_from_slice(&member.id);
        block.extend_from_slice(&tag);
        block.extend(crypto::seal_with_nonce(
            &derive(secret, start, &[b"RNI1/entry"]),
            &[b"RNI1/entry", &start.0, &head, &tag],
            &plain,
        )?);
    }
    let mut store = Zeroizing::new(Vec::with_capacity(48 * holders.len()));
    for holder in &holders[1..] {
        store.extend_from_slice(&holder.member.id);
        store.extend_from_slice(&*holder.secret);
    }
    let store = crypto::seal_with_nonce(
        &derive(&owner.secret, start, &[b"RNI1/store"]), &[b"RNI1/store", &start.0, &head], &store)?;
    block.extend_from_slice(&(store.len() as u32).to_le_bytes());
    block.extend_from_slice(&store);

    let members: Vec<_> = holders.iter().map(|h| h.member.clone()).chain(former).collect();
    let mut list = layout::write_list(&members);
    let signed = hash(&[&block]);
    let message: [&[u8]; 4] = [b"RNI1/access", &start.0, &signed, &list];
    let (fingerprint, signature) = (hash(&message), sign(&owner.secret, start, &message));
    list.extend_from_slice(&signature);
    let list = crypto::seal_with_nonce(
        &derive(&data_key, start, &[b"RNI1/list"]), &[b"RNI1/list", &start.0, &head], &list)?;
    block.extend_from_slice(&(list.len() as u32).to_le_bytes());
    block.extend_from_slice(&list);
    if block.len() > MAX_ACCESS {
        return Err(Error::Size);
    }
    Ok(Sealed { block, data_key, fingerprint, members })
}

/// Step 6 of opening. Every record is checked, not only the newest.
fn check_records(records: &[Record], members: &[Member], start: &Start) -> Result<()> {
    // A reader can seal this block, but not sign. So a shorter list must begin
    // with the very first save, or a reader could cut off the oldest.
    if records.len() < MAX_RECORDS && records.first().is_none_or(|first| first.previous() != [0; 32]) {
        return Err(Error::Damaged);
    }
    let mut before: Option<&Record> = None;
    for record in records {
        let author = members.iter().find(|m| m.id == record.author()).ok_or(Error::Author)?;
        if record.compression() > contents::ZSTANDARD {
            return Err(Error::Unsupported);
        }
        if record.reserved() != [0; 3] {
            return Err(Error::Damaged);
        }
        if !author.may_save(record.list_number()) {
            return Err(Error::Author);
        }
        verify(&author.key, &[b"RNI1/save", &start.0, record.body()], &record.signature())?;
        if before.is_some_and(|before| {
            record.previous() != hash(&[&before.0])
                || record.number() <= before.number()
                || record.list_number() < before.list_number()
        }) {
            return Err(Error::Damaged);
        }
        before = Some(record);
    }
    Ok(())
}

impl Session {
    /// A new container whose only member is its owner, and the only copy of the
    /// recovery key. `code` comes from `credential::access_code`.
    pub fn create(kind: Kind, code: &str) -> Result<(Prepared, Key)> {
        let start = Start::new(kind, fresh()?, fresh()?);
        let (secret, recovery) = (fresh_key()?, fresh_key()?);
        let slots = vec![
            seal_slot(Unlock::Code(code), &secret, &start)?,
            seal_slot(Unlock::Recovery(&recovery), &secret, &start)?,
        ];
        let locator = Slot(&slots[0]).locator();
        let owner = Holder::new(layout::OWNER, Role::Owner, 1, secret, slots, &start)?;
        Ok((Prepared(Self::begin(start, 1, &[owner], Vec::new(), locator)?), recovery))
    }

    /// The owner's session with a new access block and no saves yet.
    fn begin(
        start: Start, list_number: u32, holders: &[Holder], former: Vec<Member>, locator: Locator,
    ) -> Result<Self> {
        let Sealed { block, data_key, fingerprint, members } = seal_access(&start, list_number, holders, former)?;
        Ok(Self {
            start,
            secret: holders[0].secret.clone(),
            data_key,
            access: block,
            list_number,
            list: fingerprint,
            me: holders[0].member.id,
            members,
            records: Vec::new(),
            id: fresh()?,
            locator,
        })
    }

    /// Open a container, in the order of section 4. An image longer than
    /// `max_image` is refused, before any memory is reserved for it.
    pub fn open(file: &[u8], unlock: Unlock<'_>, max_image: usize) -> Result<(Self, Bytes)> {
        // Steps 1 and 2: the cheap checks.
        let overview = inspect(file, file.len() as u64)?;
        let start = Start(array(&file[..layout::FIXED]));
        let access = Access::walk(&file[START..START + overview.access])?;
        // Steps 3 and 4: Argon2id at most once, and the slot.
        let (kind, x) = material(unlock, &start)?;
        let locator: Locator = *derive(&x, &start, &[b"RNI1/locator"]);
        let slot = access.slots.iter()
            .find(|slot| slot.kind() == kind && slot.locator() == locator)
            .ok_or(Error::Locked)?;
        let secret = unseal(
            &derive(&x, &start, &[b"RNI1/slot"]),
            &array(&slot.0[56..80]),
            &[b"RNI1/slot", &start.0, &slot.0[..56]],
            &slot.0[80..],
        )?;
        Self::open_as(file, &overview, &access, start, Zeroizing::new(array(&secret)), locator, max_image)
    }

    /// Steps 5 to 9, for whoever has this member secret.
    fn open_as(
        file: &[u8], overview: &Overview, access: &Access<'_>, start: Start, secret: Key, locator: Locator,
        max_image: usize,
    ) -> Result<(Self, Bytes)> {
        let tag = member_tag(&secret, &start);
        let entry = access.entries.iter().find(|entry| entry[..16] == tag).ok_or(Error::Locked)?;
        let entry = unseal_with_nonce(
            &derive(&secret, &start, &[b"RNI1/entry"]),
            &[b"RNI1/entry", &start.0, access.head, &tag],
            &entry[16..],
        )?;
        let data_key: Key = Zeroizing::new(array(&entry[..32]));
        let owner_key: [u8; 32] = array(&entry[64..96]);
        let me: [u8; 16] = array(&entry[96..112]);

        let list = unseal_with_nonce(
            &derive(&data_key, &start, &[b"RNI1/list"]), &[b"RNI1/list", &start.0, access.head], access.list)?;
        let (list, signature) = list.split_last_chunk::<SIGNATURE>().ok_or(Error::Damaged)?;
        let signed = hash(&[access.signed]);
        let message: [&[u8]; 4] = [b"RNI1/access", &start.0, &signed, list];
        verify(&owner_key, &message, signature)?;
        let members = layout::read_list(list, access.list_number, access.entries.len())?;
        let active = |m: &&Member| m.left.is_none();
        let owner = members.iter().filter(active).find(|m| m.role == Role::Owner);
        let own = members.iter().filter(active).find(|m| m.id == me).ok_or(Error::Locked)?;
        if owner.is_none_or(|owner| owner.key != owner_key) || own.key != public_key(&secret, &start) {
            return Err(Error::Damaged);
        }

        let (access_bytes, rest) = file[START..].split_at(overview.access);
        let (saves, sealed) = rest.split_at(overview.saves);
        let fingerprint = hash(&[access_bytes]);
        let saves = unseal_with_nonce(
            &derive(&data_key, &start, &[b"RNI1/saves"]), &[b"RNI1/saves", &start.0, &fingerprint], saves)?;
        let (count, saves) = saves.split_first_chunk().ok_or(Error::Damaged)?;
        let records: Vec<_> = saves.as_chunks().0.iter().map(|record| Record(*record)).collect();
        if usize::from(u16::from_le_bytes(*count)) != records.len() {
            return Err(Error::Damaged);
        }
        check_records(&records, &members, &start)?;

        // Step 7. `inspect` made sure that there is a record.
        let newest = records.last().ok_or(Error::Damaged)?;
        if newest.list_number() != access.list_number
            || newest.access() != fingerprint
            || newest.contents() != hash(&[sealed])
        {
            return Err(Error::Damaged);
        }
        let size = usize::try_from(newest.size()).ok().filter(|size| *size <= max_image).ok_or(Error::Size)?;
        let image = contents::read(&data_key, &start, &newest.nonce(), newest.compression(), size, sealed)?;
        is_sqlite(&image)?;
        let session = Self {
            start,
            secret,
            data_key,
            access: access_bytes.to_vec(),
            list_number: access.list_number,
            list: hash(&message),
            me,
            members,
            records,
            id: fresh()?,
            locator,
        };
        Ok((session, image))
    }

    /// The bytes of the next file, with `now` in Unix seconds as a note in the
    /// list of saves. The caller makes sure that nobody else saved meanwhile.
    /// If storing the bytes fails, just save again. An error changes nothing.
    pub fn save(&mut self, image: &[u8], now: i64) -> Result<Vec<u8>> {
        self.save_above(0, image, now)
    }

    /// Save with a number higher than `tried` too.
    fn save_above(&mut self, tried: u64, image: &[u8], now: i64) -> Result<Vec<u8>> {
        if self.me().role == Role::Reader {
            return Err(Error::ReadOnly);
        }
        is_sqlite(image)?;
        // One record per sitting: autosave replaces its own last record.
        let mut records = self.records.clone();
        let (number, previous) = match records.last() {
            None => (1, [0; 32]),
            Some(last) => {
                let number = last.number().max(tried).checked_add(1).ok_or(Error::Size)?;
                if last.session() == self.id && last.author() == self.me {
                    let previous = last.previous();
                    records.pop();
                    (number, previous)
                } else {
                    (number, hash(&[&last.0]))
                }
            }
        };
        if records.len() == MAX_RECORDS {
            records.remove(0);
        }

        let access = START + self.access.len();
        let saves = SAVES + RECORD * (records.len() + 1);
        let mut file = Vec::with_capacity(access + saves + image.len() / 4);
        file.extend_from_slice(&self.start.0);
        file.resize(START, 0);
        file.extend_from_slice(&self.access);
        file.resize(access + saves, 0);
        let nonce: [u8; 32] = fresh()?;
        contents::write(&self.data_key, &self.start, &nonce, image, &mut file)?;
        let (head, sealed) = file.split_at_mut(access + saves);

        let fingerprint = hash(&[&self.access]);
        let mut record = [0; RECORD];
        record[..8].copy_from_slice(&number.to_le_bytes());
        record[8..24].copy_from_slice(&self.id);
        record[24..40].copy_from_slice(&self.me);
        record[40..48].copy_from_slice(&now.to_le_bytes());
        record[48..52].copy_from_slice(&self.list_number.to_le_bytes());
        record[52] = contents::ZSTANDARD;
        record[56..88].copy_from_slice(&fingerprint);
        record[88..120].copy_from_slice(&previous);
        record[120..152].copy_from_slice(&hash(&[sealed]));
        record[152..184].copy_from_slice(&nonce);
        record[184..192].copy_from_slice(&(image.len() as u64).to_le_bytes());
        let signature = sign(&self.secret, &self.start, &[b"RNI1/save", &self.start.0, &record[..RECORD - SIGNATURE]]);
        record[RECORD - SIGNATURE..].copy_from_slice(&signature);
        records.push(Record(record));

        let mut plain = (records.len() as u16).to_le_bytes().to_vec();
        records.iter().for_each(|record| plain.extend_from_slice(&record.0));
        let sealed_saves = crypto::seal_with_nonce(
            &derive(&self.data_key, &self.start, &[b"RNI1/saves"]),
            &[b"RNI1/saves", &self.start.0, &fingerprint],
            &plain,
        )?;
        head[40..44].copy_from_slice(&(self.access.len() as u32).to_le_bytes());
        head[44..48].copy_from_slice(&(saves as u32).to_le_bytes());
        head[48..56].copy_from_slice(&(sealed.len() as u64).to_le_bytes());
        head[access..].copy_from_slice(&sealed_saves);
        self.records = records;
        Ok(file)
    }

    pub fn container_id(&self) -> [u8; 16] {
        self.start.id()
    }

    /// Names the credential that this session was opened with, or the one that
    /// it was created with or replaced last. For a new container that is the
    /// access code, not the recovery key. Whoever saves the credential saves this
    /// too, and a file that hasn't got it among its `locators` isn't opened by it.
    pub fn locator(&self) -> Locator {
        self.locator
    }

    /// Every credential that opens the file, as `Overview::locators` finds them.
    pub fn locators(&self) -> Vec<Locator> {
        Access::walk(&self.access).expect("checked when opening").locators()
    }

    /// The list number, one higher after each change of members.
    pub fn list_number(&self) -> u32 {
        self.list_number
    }

    /// Everyone in the list, former members too.
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// Whoever unlocked the container.
    pub fn me(&self) -> &Member {
        self.members.iter().find(|m| m.id == self.me).expect("checked when opening")
    }

    fn owner(&self) -> &Member {
        self.members.iter().find(|m| m.role == Role::Owner && m.left.is_none()).expect("checked when opening")
    }

    /// Who saved and when, from the oldest to the newest.
    pub fn saves(&self) -> &[Record] {
        &self.records
    }
}

impl Prepared {
    /// The bytes of the file. If storing them fails, call it again.
    pub fn save(&mut self, image: &[u8], now: i64) -> Result<Vec<u8>> {
        self.0.save(image, now)
    }

    /// The session, once the file is stored.
    pub fn stored(self) -> Session {
        self.0
    }
}

#[cfg(test)]
mod tests;
