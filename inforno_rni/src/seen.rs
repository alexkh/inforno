//! What a device remembers about a container, section 6 of the format.
use crate::{Error, Result, Session, layout::{MAX_RECORDS, RECORD, Record, array}};

const VERSION: u8 = 1;
const SEEN: usize = 53 + RECORD;

/// One state of a container that this device has seen: its member list and its
/// newest save. No key, no code and no text, so it may be stored as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    container: [u8; 16],
    list_number: u32,
    list: [u8; 32],
    save: Record,
}

impl Seen {
    pub fn container_id(&self) -> [u8; 16] {
        self.container
    }

    /// The save to name when it is missing.
    pub fn save(&self) -> &Record {
        &self.save
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        [&[VERSION][..], &self.container, &self.list_number.to_le_bytes(), &self.list, &self.save.0].concat()
    }

    /// Bytes from another version count as nothing remembered.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != SEEN || bytes[0] != VERSION {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            container: array(&bytes[1..17]),
            list_number: u32::from_le_bytes(array(&bytes[17..21])),
            list: array(&bytes[21..53]),
            save: Record(array(&bytes[53..])),
        })
    }
}

/// How a file compares with what the device remembers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    /// The same or newer, as far as anyone can tell. Remember its state.
    Fine,
    /// An older member list, or another one with the same number. An open
    /// session never goes on with this file.
    OldList,
    /// The save that the device remembers isn't part of this file.
    Missing,
    /// Another container, for example after new keys.
    Other,
}

/// What makes a file an older or a separate version. It opens read-only, until
/// the person continues from it. Then remember it like any other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Older {
    /// When the save was made that this version lacks, in Unix seconds, by the
    /// clock of whoever saved. Only a note.
    pub lacks: i64,
    /// The member list is an older one too, or another one with the same number.
    /// Older codes still open this version, also for whoever has been removed.
    pub old_list: bool,
}

impl Session {
    /// The state to remember. After `save`, ask only once the file is stored.
    /// Otherwise the device would miss a save that was never in any file.
    pub fn seen(&self) -> Seen {
        Seen {
            container: self.container_id(),
            list_number: self.list_number,
            list: self.list,
            save: self.records.last().expect("saved or opened").clone(),
        }
    }

    pub fn compare(&self, seen: &Seen) -> Compared {
        if seen.container != self.container_id() {
            return Compared::Other;
        }
        if seen.list_number > self.list_number || seen.list_number == self.list_number && seen.list != self.list {
            return Compared::OldList;
        }
        let known = &seen.save;
        // A later save of the same sitting has replaced the one that was seen.
        // Only its author can do that, or an editor could hide someone's save.
        let replaced = |record: &Record| {
            record.number() > known.number()
                && record.session() == known.session()
                && record.author() == known.author()
                && record.previous() == known.previous()
        };
        // So many sittings ago that the container has forgotten it.
        let forgotten = self.records.len() == MAX_RECORDS && known.number() < self.records[0].number();
        if forgotten || self.records.iter().any(|record| record == known || replaced(record)) {
            Compared::Fine
        } else {
            Compared::Missing
        }
    }
    /// Whether the opened file is an older or a separate version, for this
    /// device. `own` is what it remembers of the file at this place, and
    /// `newest` are the newest saves of its container in any file, as `newest`
    /// keeps them. A file that the device knows is compared only with itself, so
    /// copies that went different ways, or have an older member list, raise no
    /// alarm. One at an unknown place has to go on from one of the newest.
    pub fn judge(&self, own: Option<&Seen>, newest: &[Seen]) -> Option<Older> {
        let lacks = |seen: &Seen| match self.compare(seen) {
            Compared::Fine | Compared::Other => None,
            compared => Some(Older { lacks: seen.save.time(), old_list: compared == Compared::OldList }),
        };
        let here = |seen: &&Seen| seen.container == self.container_id();
        if let Some(own) = own.filter(here) {
            return lacks(own);
        }
        let known = newest.iter().filter(here);
        if known.clone().any(|seen| lacks(seen).is_none()) {
            return None;
        }
        lacks(known.max_by_key(|seen| (seen.list_number, seen.save.number()))?)
    }

    /// The newest saves of this container, one for each version that has gone its
    /// own way, now that the device has seen this one too. `saved` means that it
    /// was just stored here. A file that was only opened may be an older version
    /// that the device knows, and doesn't count then.
    pub fn newest(&self, known: &[Seen], saved: bool) -> Vec<Seen> {
        let known = known.iter().filter(|seen| seen.container == self.container_id());
        let mut newest: Vec<_> = known.clone().filter(|seen| self.compare(seen) != Compared::Fine).cloned().collect();
        if saved || newest.is_empty() || newest.len() < known.count() {
            newest.push(self.seen());
        }
        newest
    }

    /// The document that this session goes on with is from the save `seen`, not
    /// from the file that the session was opened with. That happens when the keys
    /// were lost, but not the document, and someone has saved meanwhile. The next
    /// save then doesn't claim to follow saves whose changes it hasn't got. The
    /// members, codes and keys stay the newer ones. An error changes nothing.
    pub fn back_to(&mut self, seen: &Seen) -> Result<()> {
        let kept = 1 + self.records.iter().position(|record| *record == seen.save).ok_or(Error::Changed)?;
        // Nobody could open a shorter list without its beginning.
        if kept < self.records.len() && self.records[0].previous() != [0; 32] {
            return Err(Error::Changed);
        }
        self.records.truncate(kept);
        Ok(())
    }
}
