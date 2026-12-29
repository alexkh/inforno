//! What a device remembers about a container, section 6 of the format.
use crate::{Error, Result, Session, layout::{MAX_RECORDS, RECORD, Record, array}};

const VERSION: u8 = 1;
const SEEN: usize = 53 + RECORD;

/// The newest state of a container that this device has seen. No key, no code
/// and no text, so it may be stored as it is.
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
    /// An older member list, or another one with the same number. Never save
    /// into this file, and don't remember its state.
    OldList,
    /// The save that the device remembers isn't part of this file. Read-only,
    /// until the person continues from this version.
    Missing,
    /// Another container, for example after new keys.
    Other,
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
}
