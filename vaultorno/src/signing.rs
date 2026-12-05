//! Signing keys (design doc §5, §6, §8): the two key lists in the state
//! folder, `revoked_keys` and `successions`. SSHSIG verification and the key
//! fingerprints that name vaults live in `vaultorno_client::signature`
//! (feature `verify`), shared with build tools, and are re-exported here.

use std::collections::{HashMap, HashSet};
use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, Gid, Mode, OFlags, Uid, fchown, fstat, fsync, open, openat, renameat, unlinkat,
};
use ssh_key::PublicKey;
pub use vaultorno_client::signature::{
    KeyFingerprint, STATEMENT_NAMESPACE, SUCCESSION_NAMESPACE, SignedBy, parse_key_line,
    verify_signature,
};

/// Refused signing keys, one OpenSSH public key per line (§6).
pub const REVOKED_KEYS: &str = "revoked_keys";
/// Key rotations, one per line: the old key's fingerprint, then the new key
/// (§6, §8).
pub const SUCCESSIONS: &str = "successions";

/// Lines that carry content: not blank, not starting with `#` (§5). Numbered
/// from 1.
fn content_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'))
}

// ---------------------------------------------------------------------------
// Key lists

/// `revoked_keys` and `successions`, parsed.
#[derive(Debug, Default)]
pub struct KeyLists {
    revoked: HashSet<KeyFingerprint>,
    /// New key → the key it succeeded.
    predecessor: HashMap<KeyFingerprint, KeyFingerprint>,
}

impl KeyLists {
    /// Parses both files' text. Any line that doesn't parse is an error: the
    /// daemon then refuses everything rather than guess (§5).
    pub fn parse(revoked_keys: &str, successions: &str) -> Result<KeyLists, String> {
        let mut lists = KeyLists::default();
        for (n, line) in content_lines(revoked_keys) {
            let key = parse_key_line(line).map_err(|e| format!("{REVOKED_KEYS} line {n}: {e}"))?;
            lists.revoked.insert(KeyFingerprint::of(&key));
        }
        for (n, line) in content_lines(successions) {
            let bad = |what: &str| format!("{SUCCESSIONS} line {n}: {what}");
            let (from, to) = line
                .split_once(char::is_whitespace)
                .ok_or_else(|| bad("expected a fingerprint, then a public key"))?;
            let from = KeyFingerprint::parse(from)
                .ok_or_else(|| bad(&format!("{from:?} isn't a SHA256: fingerprint")))?;
            let to = KeyFingerprint::of(&parse_key_line(to).map_err(|e| bad(&e))?);
            if to == from {
                return Err(bad("a key can't succeed itself"));
            }
            match lists.predecessor.insert(to, from) {
                Some(earlier) if earlier != from => {
                    return Err(bad(&format!("{to} already succeeds {earlier}")));
                }
                _ => {}
            }
        }
        // Every line of successions must lead back to a first key.
        for start in lists.predecessor.keys() {
            lists
                .first_of(start)
                .ok_or_else(|| format!("{SUCCESSIONS} has a cycle through {start}"))?;
        }
        Ok(lists)
    }

    pub fn is_revoked(&self, key: &KeyFingerprint) -> bool {
        self.revoked.contains(key)
    }

    /// Every revoked key, sorted, for `vaultorno status` (§12).
    pub fn revoked(&self) -> Vec<KeyFingerprint> {
        let mut out: Vec<KeyFingerprint> = self.revoked.iter().copied().collect();
        out.sort_by_key(|k| k.0);
        out
    }

    /// Every recorded succession as (old key, new key), sorted.
    pub fn successions(&self) -> Vec<(KeyFingerprint, KeyFingerprint)> {
        let mut out: Vec<_> = self
            .predecessor
            .iter()
            .map(|(to, from)| (*from, *to))
            .collect();
        out.sort_by_key(|(from, to)| (from.0, to.0));
        out
    }

    /// The key `key` succeeded, if a succession is recorded for it.
    pub fn predecessor_of(&self, key: &KeyFingerprint) -> Option<KeyFingerprint> {
        self.predecessor.get(key).copied()
    }

    /// Whether `to` succeeding `from` fits the recorded lines (§8): `Ok(true)`
    /// if it can be added, `Ok(false)` if it's recorded already. A key
    /// succeeds at most one other, and no line may close into a cycle.
    pub fn check_new_succession(
        &self,
        from: &KeyFingerprint,
        to: &KeyFingerprint,
    ) -> Result<bool, String> {
        if from == to {
            return Err("a key can't succeed itself".into());
        }
        match self.predecessor.get(to) {
            Some(prev) if prev == from => return Ok(false),
            Some(prev) => return Err(format!("{to} already succeeds {prev}")),
            None => {}
        }
        // Parsed lists have no cycles, so this walk ends.
        let mut cur = *from;
        while let Some(prev) = self.predecessor.get(&cur) {
            if prev == to {
                return Err(format!("{to} comes before {from} already"));
            }
            cur = *prev;
        }
        Ok(true)
    }

    /// Keys whose line of successions passes through `key`: they open the
    /// vault it opens, whatever happens to `key` itself (§8).
    pub fn successors_of(&self, key: &KeyFingerprint) -> Vec<KeyFingerprint> {
        let mut out: Vec<KeyFingerprint> = self
            .predecessor
            .keys()
            .filter(|start| {
                let mut cur = **start;
                while let Some(prev) = self.predecessor.get(&cur) {
                    if prev == key {
                        return true;
                    }
                    cur = *prev;
                }
                false
            })
            .copied()
            .collect();
        out.sort_by_key(|k| k.0);
        out
    }

    /// The vault a key opens: the first key's in its line of successions,
    /// or its own (§8).
    pub fn vault_of(&self, key: &KeyFingerprint) -> KeyFingerprint {
        self.first_of(key).expect("cycles are refused when parsing")
    }

    fn first_of(&self, key: &KeyFingerprint) -> Option<KeyFingerprint> {
        let mut cur = *key;
        for _ in 0..=self.predecessor.len() {
            match self.predecessor.get(&cur) {
                Some(prev) => cur = *prev,
                None => return Some(cur),
            }
        }
        None
    }
}

/// Largest key list read, so a planted special file can't stall a reader.
const MAX_LIST_BYTES: u64 = 1024 * 1024;

/// The state folder, opened once so every file in it is reached relative to
/// the same folder.
fn open_dir(dir: &Path) -> Result<OwnedFd, String> {
    open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("can't open {}: {e}", dir.display()))
}

/// Reads `name` in `dir`: a regular file with one link, never through a
/// symlink, at most [`MAX_LIST_BYTES`]. `None` if it doesn't exist.
/// `vaultorno revoke` runs as root in a folder another user owns, so it
/// mustn't be steered into reading another file (§12).
fn read_list_at(dir: &OwnedFd, name: &str) -> Result<Option<String>, String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(dir, name, flags, Mode::empty()) {
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(format!("can't open {name}: {e}")),
        Ok(fd) => fd,
    };
    let file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|e| format!("can't stat {name}: {e}"))?;
    if !meta.file_type().is_file() || meta.nlink() != 1 {
        return Err(format!("{name} isn't a regular file with one link"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_LIST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("can't read {name}: {e}"))?;
    if bytes.len() as u64 > MAX_LIST_BYTES {
        return Err(format!("{name} is larger than {MAX_LIST_BYTES} bytes"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("{name} isn't UTF-8"))
}

/// The key lists in the state folder. Both files are small, so they are
/// reread at every `Hello`: root may edit them by hand, and any change
/// applies to the next connection (§6).
pub struct KeyListFiles {
    dir: PathBuf,
}

impl KeyListFiles {
    pub fn new(state_dir: impl Into<PathBuf>) -> KeyListFiles {
        KeyListFiles {
            dir: state_dir.into(),
        }
    }

    /// The current lists. A missing file is an empty list; an unreadable
    /// file or a line that doesn't parse is an error, so every request is
    /// refused until it's fixed (§5, §9).
    pub fn load(&self) -> Result<KeyLists, String> {
        let refuse = |e: String| format!("{e}; refusing every request until it's fixed");
        let dir = open_dir(&self.dir).map_err(refuse)?;
        let revoked = read_list_at(&dir, REVOKED_KEYS).map_err(refuse)?;
        let successions = read_list_at(&dir, SUCCESSIONS).map_err(refuse)?;
        KeyLists::parse(
            revoked.as_deref().unwrap_or(""),
            successions.as_deref().unwrap_or(""),
        )
        .map_err(refuse)
    }

    /// Appends `to` succeeding `from` to `successions` (§8), after a comment
    /// line with `note`, unless it's there already. Returns whether the file
    /// changed. The caller serialises writers; root editing the file by hand
    /// at the same moment can still lose one of the two edits.
    pub fn record_succession(
        &self,
        from: &KeyFingerprint,
        to: &PublicKey,
        note: &str,
    ) -> Result<bool, String> {
        let dir = open_dir(&self.dir)?;
        let text = read_list_at(&dir, SUCCESSIONS)?.unwrap_or_default();
        let to_fingerprint = KeyFingerprint::of(to);
        if !KeyLists::parse("", &text)?.check_new_succession(from, &to_fingerprint)? {
            return Ok(false);
        }
        let line = to
            .to_openssh()
            .map_err(|e| format!("can't write the key: {e}"))?;
        let mut out = text;
        if out.trim().is_empty() {
            out = "# successions: the old key's fingerprint, then the new key as in a .pub file\n"
                .to_owned();
        } else if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("# {note}\n{from} {}\n", line.trim()));
        // What's written must read back as exactly this one more line.
        if KeyLists::parse("", &out)?.predecessor_of(&to_fingerprint) != Some(*from) {
            return Err("the new line doesn't read back as written".into());
        }
        replace_file(&dir, SUCCESSIONS, out.as_bytes())
            .map_err(|e| format!("can't write {SUCCESSIONS}: {e}"))?;
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// `vaultorno revoke`

/// Adds `key` to `revoked_keys` in `state_dir` or, with `undo`, removes it
/// (§12). Comments and other lines are kept. Returns whether the file
/// changed. Refuses to edit a list that doesn't parse: the daemon refuses
/// everything until it's fixed by hand.
pub fn edit_revoked_keys(state_dir: &Path, key: &PublicKey, undo: bool) -> Result<bool, String> {
    let dir = open_dir(state_dir)?;
    let existing = read_list_at(&dir, REVOKED_KEYS)?;
    let text = existing.as_deref().unwrap_or("");
    KeyLists::parse(text, "").map_err(|e| format!("{e}; fix it by hand first"))?;

    let target = KeyFingerprint::of(key);
    let mut found = false;
    let mut out = String::with_capacity(text.len() + 128);
    for line in text.lines() {
        let trimmed = line.trim();
        let is_target = !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && parse_key_line(trimmed).is_ok_and(|k| KeyFingerprint::of(&k) == target);
        found |= is_target;
        if is_target && undo {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if found != undo {
        return Ok(false);
    }
    if !undo {
        if existing.is_none() {
            out.push_str(
                "# revoked_keys: one OpenSSH public key per line, as in sshd's RevokedKeys\n",
            );
        }
        let line = key
            .to_openssh()
            .map_err(|e| format!("can't write the key: {e}"))?;
        out.push_str(line.trim());
        out.push('\n');
    }
    replace_file(&dir, REVOKED_KEYS, out.as_bytes())
        .map_err(|e| format!("can't write {REVOKED_KEYS}: {e}"))?;
    Ok(true)
}

/// Replaces `name` in `dir` atomically with a file owned like the folder,
/// mode `0600` (§6): the daemon can read it even when root wrote it, and
/// nothing about the old file (which another user could have swapped) is
/// copied.
fn replace_file(dir: &OwnedFd, name: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = format!("{name}.tmp");
    // Never follow a planted link: remove a leftover, then create exclusively.
    match unlinkat(dir, tmp.as_str(), AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => {}
        Err(e) => return Err(e.into()),
    }
    let fd = openat(
        dir,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let dir_stat = fstat(dir)?;
    let mut f = File::from(fd);
    let meta = f.metadata()?;
    if (meta.uid(), meta.gid()) != (dir_stat.st_uid, dir_stat.st_gid) {
        fchown(
            &f,
            Some(Uid::from_raw(dir_stat.st_uid)),
            Some(Gid::from_raw(dir_stat.st_gid)),
        )?;
    }
    f.set_permissions(Permissions::from_mode(0o600))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    renameat(dir, tmp.as_str(), dir, name)?;
    fsync(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::PrivateKey;
    use ssh_key::private::Ed25519Keypair;
    use std::fs;

    fn key(seed: u8) -> PrivateKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
    }

    fn line(k: &PrivateKey, comment: &str) -> String {
        let mut public = k.public_key().clone();
        public.set_comment(comment);
        public.to_openssh().unwrap()
    }

    fn fp(k: &PrivateKey) -> KeyFingerprint {
        KeyFingerprint::of(k.public_key())
    }

    #[test]
    fn key_lists_parse_comments_and_successions() {
        let (a, b, c) = (key(1), key(2), key(3));
        let revoked = format!(
            "# revoked\n\n{}\n   \n",
            line(&a, "inforno_release_2026 stolen 2026-11-02")
        );
        let successions = format!(
            "# successions\n{} {}\n{} {}\n",
            fp(&a),
            line(&b, "release_2027"),
            fp(&b),
            line(&c, "release_2028")
        );
        let lists = KeyLists::parse(&revoked, &successions).unwrap();
        assert!(lists.is_revoked(&fp(&a)));
        assert!(!lists.is_revoked(&fp(&b)));
        assert_eq!(
            lists.vault_of(&fp(&c)),
            fp(&a),
            "a chain leads to the first key"
        );
        assert_eq!(lists.vault_of(&fp(&b)), fp(&a));
        assert_eq!(lists.vault_of(&fp(&a)), fp(&a));
        assert_eq!(lists.vault_of(&fp(&key(4))), fp(&key(4)));
    }

    #[test]
    fn key_lists_refuse_what_they_cant_parse() {
        let (a, b) = (key(1), key(2));
        let err = KeyLists::parse("# ok\nssh-ed25519 notbase64\n", "").unwrap_err();
        assert!(err.starts_with("revoked_keys line 2:"), "{err}");
        assert!(KeyLists::parse("", &line(&b, "no fingerprint")).is_err());
        assert!(KeyLists::parse("", &format!("SHA256:nope {}", line(&b, ""))).is_err());
        assert!(KeyLists::parse("", &format!("{} {}", fp(&b), line(&b, ""))).is_err());
        let conflict = format!(
            "{} {}\n{} {}\n",
            fp(&a),
            line(&b, ""),
            fp(&key(3)),
            line(&b, "")
        );
        assert!(
            KeyLists::parse("", &conflict)
                .unwrap_err()
                .contains("already succeeds")
        );
        let cycle = format!("{} {}\n{} {}\n", fp(&a), line(&b, ""), fp(&b), line(&a, ""));
        assert!(KeyLists::parse("", &cycle).unwrap_err().contains("cycle"));
    }

    #[test]
    fn key_lists_take_any_openssh_key_type() {
        // sshd's RevokedKeys holds keys of every type; none of these can
        // sign a statement, but a list holding them must still parse.
        let ecdsa = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBLb1PRZa3LSkY4Py4yxG602+P58VPZvwjKSVlhyH+Dy4QbFD3o2aN4loBFkPkXryYu3FYpvKjKEG3jeZzwKrhww= ecdsa_test";
        let rsa = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQC9JFaAylP+RgYuq7N8z9z2VktixlVhDMykIAROf4JLDPDgVCkrFtlbl1EJftDPjF5IIlCmiDMKR407qDnasN/E+FiNmMT6FdMUl65uxJsUSvRF5QOtkthkFqo0PrA0wjKHUcbS2JDN9Z1NxXYd83A5pFO4mUHf9WIO+Ls1Fli9Kw== rsa_test";
        let lists = KeyLists::parse(&format!("{ecdsa}\n{rsa}\n"), "").unwrap();
        assert!(lists.is_revoked(&KeyFingerprint::of(&parse_key_line(ecdsa).unwrap())));
        assert!(lists.is_revoked(&KeyFingerprint::of(&parse_key_line(rsa).unwrap())));
    }

    #[test]
    fn key_list_files_refuse_links_and_special_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere");
        fs::write(&target, line(&key(1), "x") + "\n").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(REVOKED_KEYS)).unwrap();
        let files = KeyListFiles::new(dir.path());
        assert!(files.load().is_err(), "a symlink isn't followed");
        assert!(edit_revoked_keys(dir.path(), key(2).public_key(), false).is_err());

        fs::remove_file(dir.path().join(REVOKED_KEYS)).unwrap();
        fs::hard_link(&target, dir.path().join(REVOKED_KEYS)).unwrap();
        assert!(files.load().unwrap_err().contains("one link"));
        assert!(edit_revoked_keys(dir.path(), key(2).public_key(), false).is_err());
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            line(&key(1), "x") + "\n",
            "the linked file is left alone"
        );
    }

    #[test]
    fn key_list_files_reload_on_change_and_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let files = KeyListFiles::new(dir.path());
        assert!(!files.load().unwrap().is_revoked(&fp(&key(1))));
        fs::write(dir.path().join(REVOKED_KEYS), line(&key(1), "x") + "\n").unwrap();
        assert!(files.load().unwrap().is_revoked(&fp(&key(1))));
        fs::write(dir.path().join(REVOKED_KEYS), "not a key\n").unwrap();
        assert!(files.load().unwrap_err().contains("refusing every request"));
        assert!(files.load().is_err(), "an error isn't cached as good");
        fs::write(dir.path().join(REVOKED_KEYS), "").unwrap();
        assert!(!files.load().unwrap().is_revoked(&fp(&key(1))));
    }

    #[test]
    fn revoke_appends_keeps_comments_and_undoes() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (key(1), key(2));
        let path = dir.path().join(REVOKED_KEYS);

        assert!(edit_revoked_keys(dir.path(), a.public_key(), false).unwrap());
        assert!(
            !edit_revoked_keys(dir.path(), a.public_key(), false).unwrap(),
            "already there"
        );
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("# a note root wrote\n");
        fs::write(&path, &text).unwrap();
        assert!(edit_revoked_keys(dir.path(), b.public_key(), false).unwrap());

        let lists = KeyLists::parse(&fs::read_to_string(&path).unwrap(), "").unwrap();
        assert!(lists.is_revoked(&fp(&a)) && lists.is_revoked(&fp(&b)));

        assert!(edit_revoked_keys(dir.path(), a.public_key(), true).unwrap());
        assert!(
            !edit_revoked_keys(dir.path(), a.public_key(), true).unwrap(),
            "already gone"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# a note root wrote"));
        let lists = KeyLists::parse(&text, "").unwrap();
        assert!(!lists.is_revoked(&fp(&a)) && lists.is_revoked(&fp(&b)));

        fs::write(&path, "garbage\n").unwrap();
        assert!(edit_revoked_keys(dir.path(), a.public_key(), false).is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "garbage\n",
            "left as it was"
        );
    }

    #[test]
    fn successions_are_recorded_once_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let files = KeyListFiles::new(dir.path());
        let (a, b, c) = (key(1), key(2), key(3));
        assert!(files.record_succession(&fp(&a), b.public_key(), "first").unwrap());
        assert!(!files.record_succession(&fp(&a), b.public_key(), "again").unwrap());
        assert!(files.record_succession(&fp(&b), c.public_key(), "second").unwrap());

        let lists = files.load().unwrap();
        assert_eq!(lists.vault_of(&fp(&c)), fp(&a));
        let mut expected = vec![fp(&b), fp(&c)];
        expected.sort_by_key(|k| k.0);
        assert_eq!(lists.successors_of(&fp(&a)), expected);
        assert!(lists.successors_of(&fp(&c)).is_empty());

        let err = files
            .record_succession(&fp(&key(4)), b.public_key(), "x")
            .unwrap_err();
        assert!(err.contains("already succeeds"), "{err}");
        let err = files
            .record_succession(&fp(&c), a.public_key(), "x")
            .unwrap_err();
        assert!(err.contains("comes before"), "a cycle: {err}");

        let text = fs::read_to_string(dir.path().join(SUCCESSIONS)).unwrap();
        assert_eq!(text.lines().filter(|l| l.starts_with("SHA256:")).count(), 2);
        assert!(text.contains("# first\n") && !text.contains("# again"));
        assert_eq!(
            fs::metadata(dir.path().join(SUCCESSIONS)).unwrap().mode() & 0o777,
            0o600
        );
    }
}
