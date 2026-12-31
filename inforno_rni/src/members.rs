//! Changing members, section 5 of the format. Only the owner can. Every change
//! makes a new data key and seals it for everyone who stays, so nobody else is
//! asked for anything.
use crate::{
    Bytes, Error, Holder, Key, Result, Session, Unlock, credential,
    crypto::{derive, fresh, fresh_key, public_key, unseal_with_nonce},
    inspect,
    layout::{Access, FIXED, MAX_ACTIVE, Member, Role, START, Slot, Start, array, is_nickname},
    member_tag, seal_slot,
};
use zeroize::Zeroizing;

/// A change of members that is in no file yet. New codes become valid when the
/// bytes from `save` are stored, so dropping it before changes nothing.
pub struct Change {
    next: Session,
    /// Fingerprint of the list that it changes.
    list: [u8; 32],
    /// The highest save number that was tried.
    tried: u64,
}

/// New keys for everyone. The codes and the recovery key exist only here.
pub struct NewKeys {
    pub change: Change,
    pub recovery: Key,
    /// Everyone's new code, the owner first.
    pub codes: Vec<(Member, Zeroizing<String>)>,
}

impl Change {
    /// The bytes of the file. `session` is the one that the change was made
    /// from, as it is now: it may have saved while a new code was on the
    /// screen. If storing the bytes fails, call it again.
    ///
    /// `Error::Changed` means that this change no longer fits, because the
    /// session took over a newer file. Then make it again. The same code will do.
    pub fn save(&mut self, session: &Session, image: &[u8], now: i64) -> Result<Vec<u8>> {
        if session.list != self.list {
            return Err(Error::Changed);
        }
        // After new keys, the list of saves starts from zero.
        if session.start == self.next.start {
            // Whoever leaves without a save isn't in the list. They may have
            // saved after this change was made.
            let known = |id| self.next.members.iter().any(|m| m.id == id);
            if !session.records.iter().all(|record| known(record.author())) {
                return Err(Error::Changed);
            }
            self.next.records.clone_from(&session.records);
            self.next.id = session.id;
        }
        let file = self.next.save_above(self.tried, image, now)?;
        self.tried = self.next.records.last().map_or(0, |record| record.number());
        Ok(file)
    }

    /// Everyone in the new list, for example to find a new member's ID.
    pub fn members(&self) -> &[Member] {
        self.next.members()
    }

    /// The session to go on with, once the file is stored.
    pub fn stored(self) -> Session {
        self.next
    }
}

/// The active member with this ID. The owner comes first and is none of them.
fn find(holders: &mut [Holder], id: [u8; 16]) -> Result<&mut Holder> {
    holders[1..].iter_mut().find(|h| h.member.id == id).ok_or(Error::Member)
}

/// Whether a member can get this nickname. No two active ones have the same.
fn check_name(holders: &[Holder], name: &str) -> Result<()> {
    if is_nickname(name) && holders.iter().all(|h| h.member.name != name) { Ok(()) } else { Err(Error::Name) }
}

impl Session {
    /// Everyone active, the owner first, with the secrets from the owner's store.
    fn holders(&self) -> Result<Vec<Holder>> {
        let me = self.me();
        if me.role != Role::Owner {
            return Err(Error::NotOwner);
        }
        let access = Access::walk(&self.access)?;
        let store = unseal_with_nonce(
            &derive(&self.secret, &self.start, &[b"RNI1/store"]),
            &[b"RNI1/store", &self.start.0, access.head],
            access.store,
        )?;
        let holder = |member: &Member, secret: Key| {
            let tag = member_tag(&secret, &self.start);
            let slots = access.slots.iter().filter(|slot| slot.tag() == tag).map(|slot| slot.0.to_vec()).collect();
            Holder { member: member.clone(), secret, slots }
        };
        let mut holders = vec![holder(me, self.secret.clone())];
        for member in self.members.iter().filter(|m| m.left.is_none() && m.id != me.id) {
            let line = store.as_chunks::<48>().0.iter().find(|line| line[..16] == member.id).ok_or(Error::Damaged)?;
            let secret = Zeroizing::new(array(&line[16..]));
            if public_key(&secret, &self.start) != member.key {
                return Err(Error::Damaged);
            }
            holders.push(holder(member, secret));
        }
        Ok(holders)
    }

    /// Change the active members. `edit` gets the new list number too.
    fn change(&self, edit: impl FnOnce(&mut Vec<Holder>, u32) -> Result<()>) -> Result<Change> {
        let mut holders = self.holders()?;
        let number = self.list_number.checked_add(1).ok_or(Error::Size)?;
        edit(&mut holders, number)?;
        // Former members stay only as long as a save of theirs has to be
        // checked. So there are never more of them than saves.
        let former = self.members.iter()
            .filter(|m| holders.iter().all(|h| h.member.id != m.id))
            .filter(|m| self.records.iter().any(|record| record.author() == m.id))
            .map(|m| Member { left: m.left.or(Some(number)), ..m.clone() })
            .collect();
        let next = Session::begin(self.start, number, &holders, former, self.locator)?;
        Ok(Change { next, list: self.list, tried: 0 })
    }

    /// A slot for a new credential. One that already opens this container
    /// would lead to the wrong member, or keep working after its replacement.
    fn new_slot(&self, unlock: Unlock<'_>, secret: &Key) -> Result<Vec<u8>> {
        let slot = seal_slot(unlock, secret, &self.start)?;
        let new = Slot(&slot);
        let access = Access::walk(&self.access)?;
        if access.slots.iter().any(|old| old.kind() == new.kind() && old.locator() == new.locator()) {
            return Err(Error::Credential);
        }
        Ok(slot)
    }

    /// Add an editor or a reader. `name` is a nickname, section 3.2, and `code`
    /// comes from `credential::access_code`.
    pub fn add_member(&self, name: &str, role: Role, code: &str) -> Result<Change> {
        self.change(|holders, number| {
            check_name(holders, name)?;
            if role == Role::Owner {
                return Err(Error::Member);
            }
            if holders.len() >= MAX_ACTIVE {
                return Err(Error::Full);
            }
            let secret = fresh_key()?;
            let slot = self.new_slot(Unlock::Code(code), &secret)?;
            holders.push(Holder::new(name, role, number, secret, vec![slot], &self.start)?);
            Ok(())
        })
    }

    /// Everyone else keeps their code. Whoever leaves keeps the versions they
    /// have, and the app says so.
    pub fn remove_member(&self, id: [u8; 16]) -> Result<Change> {
        self.change(|holders, _| {
            find(holders, id)?;
            holders.retain(|h| h.member.id != id);
            Ok(())
        })
    }

    /// Make an editor a reader, or a reader an editor. They keep their code.
    pub fn set_role(&self, id: [u8; 16], role: Role) -> Result<Change> {
        self.change(|holders, number| {
            let holder = find(holders, id)?;
            if role == Role::Owner || role == holder.member.role {
                return Err(Error::Member);
            }
            // A new entry, so that saves from before are still checked by the
            // role of that time.
            (holder.member.id, holder.member.role, holder.member.joined) = (fresh()?, role, number);
            Ok(())
        })
    }

    /// Change someone's nickname. Earlier saves of theirs then show the new one.
    /// The owner is always `owner`.
    pub fn rename_member(&self, id: [u8; 16], name: &str) -> Result<Change> {
        self.change(|holders, _| {
            check_name(holders, name)?;
            find(holders, id)?.member.name = name.to_owned();
            Ok(())
        })
    }

    /// Replace a member's code and secret. The old code opens nothing that is
    /// saved afterwards, even with an old copy. For the owner, that takes new keys.
    pub fn renew_member(&self, id: [u8; 16], code: &str) -> Result<Change> {
        self.change(|holders, number| {
            let holder = find(holders, id)?;
            let secret = fresh_key()?;
            let slot = self.new_slot(Unlock::Code(code), &secret)?;
            let Member { name, role, .. } = &holder.member;
            *holder = Holder::new(name, *role, number, secret, vec![slot], &self.start)?;
            Ok(())
        })
    }

    /// Another credential for the owner's own secret, in place of the old one.
    fn replace_own(&self, unlock: Unlock<'_>) -> Result<Change> {
        let mut locator = self.locator;
        let mut change = self.change(|holders, _| {
            let owner = &mut holders[0];
            let slot = self.new_slot(unlock, &owner.secret)?;
            locator = Slot(&slot).locator();
            owner.slots.retain(|old| old[0] != slot[0]);
            owner.slots.push(slot);
            Ok(())
        })?;
        change.next.locator = locator;
        Ok(change)
    }

    /// The owner forgot the code. If someone else may have seen it, this isn't
    /// enough: with an old copy it leads to the owner's secret. Use `new_keys`.
    pub fn replace_code(&self, code: &str) -> Result<Change> {
        self.replace_own(Unlock::Code(code))
    }

    /// The owner lost the recovery key. The same warning as for `replace_code`.
    pub fn replace_recovery(&self) -> Result<(Change, Key)> {
        let recovery = fresh_key()?;
        Ok((self.replace_own(Unlock::Recovery(&recovery))?, recovery))
    }

    /// A new container with the same members and nothing else from the old one:
    /// new secrets, codes and recovery key. The old file still opens with the
    /// old codes. This runs Argon2id once for each member.
    pub fn new_keys(&self) -> Result<NewKeys> {
        let old = self.holders()?;
        let start = Start::new(self.start.kind(), fresh()?, fresh()?);
        let recovery = fresh_key()?;
        let (mut holders, mut codes) = (Vec::new(), Vec::new());
        for Holder { member, .. } in &old {
            let (secret, code) = (fresh_key()?, credential::access_code()?);
            let mut slots = vec![seal_slot(Unlock::Code(&code), &secret, &start)?];
            if member.role == Role::Owner {
                slots.push(seal_slot(Unlock::Recovery(&recovery), &secret, &start)?);
            }
            let holder = Holder::new(&member.name, member.role, 1, secret, slots, &start)?;
            codes.push((holder.member.clone(), code));
            holders.push(holder);
        }
        let locator = Slot(&holders[0].slots[0]).locator();
        let next = Session::begin(start, 1, &holders, Vec::new(), locator)?;
        Ok(NewKeys { change: Change { next, list: self.list, tried: 0 }, recovery, codes })
    }

    /// Go on with a newer file of the same container, without a code: someone
    /// else saved, or the owner changed the members. The result is the same sitting
    /// with the new data key, and the image of that file. An error changes
    /// nothing, and this session can still save a copy.
    ///
    /// `Error::Ended` means that this member isn't in the file any more. Anyone
    /// with access to the folder can write a file that looks like this, so it
    /// is no proof of what the owner did. Never delete anything because of it.
    ///
    /// The list of saves isn't compared. Ask the result to `compare` itself with
    /// what this session has `seen`, to notice a version that isn't in the file.
    pub fn take_over(&self, file: &[u8], max_image: usize) -> Result<(Session, Bytes)> {
        let overview = inspect(file, file.len() as u64)?;
        if file[..FIXED] != self.start.0 {
            return Err(Error::Other);
        }
        let access = Access::walk(&file[START..START + overview.access])?;
        if access.list_number < self.list_number {
            return Err(Error::OldList);
        }
        let (next, image) = Self::open_as(file, &overview, &access, self.start, self.secret.clone(), self.locator, max_image)
            .map_err(|e| match e {
                Error::Locked if access.list_number == self.list_number => Error::OldList,
                Error::Locked => Error::Ended,
                e => e,
            })?;
        if next.list_number == self.list_number && next.list != self.list {
            return Err(Error::OldList);
        }
        // Nobody becomes the owner later. That takes a new container.
        if next.owner().key != self.owner().key {
            return Err(Error::Damaged);
        }
        Ok((Session { id: self.id, ..next }, image))
    }

    /// Before this session saves a copy: take over the members, codes and keys
    /// of a newer file, but not its list of saves. So the copy never brings
    /// back a code that was replaced, and it doesn't claim to follow saves
    /// whose changes it hasn't got. Whoever has seen those is told that they
    /// are missing. Returns whether the member list is a newer one.
    ///
    /// An older list, or another one with the same number, changes nothing.
    /// Nor does an error. `Error::Changed` means that someone has saved here
    /// whom the newer list doesn't know. That takes several members.
    pub fn take_members(&mut self, file: &[u8], max_image: usize) -> Result<bool> {
        let overview = inspect(file, file.len() as u64)?;
        if file[..FIXED] != self.start.0 {
            return Err(Error::Other);
        }
        if Access::walk(&file[START..START + overview.access])?.list_number <= self.list_number {
            return Ok(false);
        }
        let (next, _) = self.take_over(file, max_image)?;
        if !self.records.iter().all(|record| next.members.iter().any(|m| m.id == record.author())) {
            return Err(Error::Changed);
        }
        *self = Session { records: std::mem::take(&mut self.records), ..next };
        Ok(true)
    }
}
