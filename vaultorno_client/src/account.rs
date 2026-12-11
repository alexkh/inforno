//! Whether the account a program runs as can become root, for `vaultorno
//! status` and for apps' security reports (design doc §2, §12).
//!
//! If the account can, so can anything running as it, and neither the
//! daemon nor an app keeps a key from root. Only groups are checked: a
//! sudoers rule naming the account, or a root password typed in its
//! session, can't be seen from here.
//!
//! A group counts when this process holds it, and also when `/etc/passwd`
//! or `/etc/group` gives it to the account though the process doesn't hold
//! it yet (the account joined after logging in): `newgrp` and `sg` hand
//! such a group over without a password.
//!
//! The files are read directly, never through NSS (§3), so a group that
//! comes from a directory service has no name here. Such groups are
//! reported as not checked, never as safe.

use std::fs;

/// Groups that let their members become root, or read what only root may
/// (§2), and how.
pub const ROOT_GROUPS: &[(&str, &str)] = &[
    ("sudo", "sudo and polkit, with your password"),
    ("wheel", "sudo, su or polkit, with your password"),
    ("admin", "sudo and polkit, with your password"),
    ("docker", "containers run as root, given any folder"),
    ("lxd", "containers run as root, given any folder"),
    ("incus-admin", "containers run as root, given any folder"),
    ("libvirt", "virtual machines given the machine's disks"),
    ("disk", "reading disks directly, the state included"),
];

/// What an account's groups say about its way to root.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Account {
    /// The real user ID.
    pub uid: u32,
    /// The groups that lead to root: each one's name, and how.
    pub routes: Vec<(String, &'static str)>,
    /// Groups the account has that `/etc/group` doesn't name, so nothing is
    /// known about them.
    pub unnamed: Vec<u32>,
}

impl Account {
    /// The account this process runs as.
    pub fn current() -> Result<Account, String> {
        let read =
            |path: &str| fs::read_to_string(path).map_err(|e| format!("can't read {path}: {e}"));
        Account::from_files(
            &read("/proc/self/status")?,
            &read("/etc/passwd")?,
            &read("/etc/group")?,
        )
    }

    /// As [`Account::current`], from the text of `/proc/self/status`,
    /// `/etc/passwd` and `/etc/group`. Malformed lines are skipped.
    pub fn from_files(status: &str, passwd: &str, group: &str) -> Result<Account, String> {
        let (uid, mut gids) = process_ids(status)
            .ok_or("can't find this process's user and groups in /proc/self/status")?;
        // The account's names (several can share a user ID), and the group
        // each logs in with.
        let mut names = Vec::new();
        for line in passwd.lines() {
            let mut fields = line.split(':');
            let (Some(name), Some(id), Some(gid)) = (fields.next(), fields.nth(1), fields.next())
            else {
                continue;
            };
            if id.parse() == Ok(uid) {
                names.push(name);
                gids.extend(gid.parse::<u32>());
            }
        }
        let mut routes: Vec<(String, &'static str)> = Vec::new();
        let mut named = Vec::new();
        for line in group.lines() {
            let mut fields = line.split(':');
            let (Some(name), Some(gid)) = (
                fields.next(),
                fields.nth(1).and_then(|g| g.parse::<u32>().ok()),
            ) else {
                continue;
            };
            named.push(gid);
            let listed = fields
                .next()
                .is_some_and(|members| members.split(',').any(|m| names.contains(&m.trim())));
            if !listed && !gids.contains(&gid) {
                continue;
            }
            if let Some((_, how)) = ROOT_GROUPS.iter().find(|(n, _)| *n == name)
                && !routes.iter().any(|(n, _)| n == name)
            {
                routes.push((name.to_owned(), how));
            }
        }
        gids.sort_unstable();
        gids.dedup();
        gids.retain(|g| !named.contains(g));
        Ok(Account {
            uid,
            routes,
            unnamed: gids,
        })
    }
}

/// The real user ID and every group ID a process holds (real, effective,
/// saved, filesystem and supplementary), from its `/proc/<pid>/status`.
fn process_ids(status: &str) -> Option<(u32, Vec<u32>)> {
    let numbers = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace()
            .map(|n| n.parse::<u32>().ok())
            .collect::<Option<Vec<u32>>>()
    };
    let uid = *numbers("Uid:")?.first()?;
    let mut gids = numbers("Gid:")?;
    gids.extend(numbers("Groups:")?);
    Some((uid, gids))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0::/root:/bin/bash\n\
                          alice:x:1000:1000::/home/alice:/bin/bash\n\
                          bob:x:1001:100::/home/bob:/bin/bash\n";
    const GROUP: &str = "root:x:0:\nwheel:x:10:carol\nsudo:x:27:alice\nusers:x:100:\n\
                         docker:x:968:alice,bob\ndisk:x:6:\nalice:x:1000:\n";

    fn status(uid: u32, gid: u32, groups: &str) -> String {
        format!(
            "Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t{gid}\t{gid}\t{gid}\t{gid}\n\
             FDSize:\t64\nGroups:\t{groups}\nNStgid:\t1\n"
        )
    }

    fn names(account: &Account) -> Vec<&str> {
        account.routes.iter().map(|(n, _)| n.as_str()).collect()
    }

    #[test]
    fn groups_this_process_holds_are_found() {
        let plain = Account::from_files(&status(1002, 100, "100"), PASSWD, GROUP).unwrap();
        assert_eq!(plain.uid, 1002);
        assert!(plain.routes.is_empty());
        assert!(plain.unnamed.is_empty());
        // By supplementary group, and by the group it runs with.
        let held = Account::from_files(&status(1002, 100, "10 100"), PASSWD, GROUP).unwrap();
        assert_eq!(names(&held), ["wheel"]);
        let running = Account::from_files(&status(1002, 6, ""), PASSWD, GROUP).unwrap();
        assert_eq!(names(&running), ["disk"]);
        assert_eq!(running.routes[0].1, "reading disks directly, the state included");
    }

    #[test]
    fn groups_the_account_has_but_this_process_doesnt_are_found() {
        // alice joined sudo and docker after logging in: `sg docker` works.
        let alice = Account::from_files(&status(1000, 1000, "1000"), PASSWD, GROUP).unwrap();
        assert_eq!(names(&alice), ["sudo", "docker"]);
        // bob is listed in docker only; carol's wheel isn't his.
        let bob = Account::from_files(&status(1001, 100, "100"), PASSWD, GROUP).unwrap();
        assert_eq!(names(&bob), ["docker"]);
        // A group the account logs in with, though this process runs with another.
        let passwd = "dave:x:1003:6::/home/dave:/bin/sh\n";
        let dave = Account::from_files(&status(1003, 100, ""), passwd, GROUP).unwrap();
        assert_eq!(names(&dave), ["disk"]);
        // Two names for one user ID: either's groups count.
        let passwd = "eve:x:1004:100::/:/bin/sh\ncarol:x:1004:100::/:/bin/sh\n";
        let both = Account::from_files(&status(1004, 100, "100"), passwd, GROUP).unwrap();
        assert_eq!(names(&both), ["wheel"]);
    }

    #[test]
    fn groups_without_a_name_are_reported() {
        let account =
            Account::from_files(&status(1000, 1000, "1000 70001 70002 27"), PASSWD, GROUP)
                .unwrap();
        assert_eq!(account.unnamed, vec![70001, 70002]);
        assert_eq!(names(&account), ["sudo", "docker"]);
    }

    #[test]
    fn malformed_text_is_skipped_or_refused() {
        // Lines that don't parse are skipped, not fatal.
        let group = "wheel\nwheel:x:ten:alice\nsudo:x:27\n";
        let account = Account::from_files(&status(1000, 27, ""), "alice:x\n", group).unwrap();
        assert_eq!(names(&account), ["sudo"]);
        // A status without the lines is an error, never "no groups".
        assert!(Account::from_files("Name:\tx\n", PASSWD, GROUP).is_err());
        assert!(Account::from_files("Uid:\t1 1 1 1\nGid:\tx\nGroups:\n", PASSWD, GROUP).is_err());
    }

    #[test]
    fn this_process_can_be_read() {
        let account = Account::current().unwrap();
        assert!(account.routes.len() <= ROOT_GROUPS.len());
    }
}
