//! Inforno's security report: what the machine around it allows that puts
//! the user's API keys at risk, in plain language, with what to do about it
//! (vaultorno design doc §2, §13).
//!
//! vaultorno keeps saved keys from other programs running as the user. It
//! can't keep them from root, and it can't keep Inforno's own memory, where
//! a key in use lives, off the disk. So the report checks two things, with
//! the code `vaultorno status` uses (`vaultorno_client::account` and
//! `vaultorno_client::swap`):
//!
//! - whether the account's groups lead to root: if they do, anything
//!   running as the user can get there too;
//! - whether swap, and with it a hibernation image, is encrypted.
//!
//! Both are read from files (`/proc`, `/sys`, `/etc/passwd`, `/etc/group`),
//! so the report needs no privilege and doesn't depend on the vault having
//! opened. Linux only: elsewhere the report is empty.

#[cfg(target_os = "linux")]
use vaultorno_client::account::Account;
#[cfg(target_os = "linux")]
use vaultorno_client::swap::{self, Backing, SwapArea};

/// How much one finding asks of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Checked, and nothing to do.
    Fine,
    /// Couldn't be checked, or not all of it.
    Unsure,
    /// Puts keys at risk until the user acts.
    Warning,
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub level: Level,
    /// What was found, in one line.
    pub title: String,
    /// What it means for the user's keys. May be empty when all is well.
    pub meaning: String,
    /// What to do about it; empty when there is nothing to do.
    pub advice: String,
}

/// What Inforno found on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityReport {
    pub items: Vec<Item>,
}

impl SecurityReport {
    /// Checks this machine and this account now.
    #[cfg(target_os = "linux")]
    pub fn current() -> SecurityReport {
        let sys = std::path::Path::new("/sys");
        let swap = std::fs::read_to_string("/proc/swaps")
            .map(|text| (swap::swap_areas(sys, &text), swap::can_hibernate(sys)))
            .map_err(|e| format!("can't read /proc/swaps: {e}"));
        SecurityReport {
            items: vec![account_item(&Account::current()), swap_item(&swap)],
        }
    }

    /// Nothing is checked on this system.
    #[cfg(not(target_os = "linux"))]
    pub fn current() -> SecurityReport {
        SecurityReport::default()
    }

    /// How many findings the user should look at.
    pub fn attention(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.level != Level::Fine)
            .count()
    }
}

/// `"sudo"`, `"sudo" and "docker"`, `"sudo", "docker" and "disk"`.
#[cfg(target_os = "linux")]
fn quoted_list(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    match quoted.split_last() {
        None => String::new(),
        Some((only, [])) => only.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// Whether the account can become root through its groups.
#[cfg(target_os = "linux")]
fn account_item(account: &Result<Account, String>) -> Item {
    let account = match account {
        Ok(account) => account,
        Err(why) => {
            return Item {
                level: Level::Unsure,
                title: "Couldn't check whether your account can become root".into(),
                meaning: format!("Inforno {why}."),
                advice: String::new(),
            };
        }
    };
    if account.uid == 0 {
        return Item {
            level: Level::Warning,
            title: "Inforno is running as root".into(),
            meaning: "Root can read and change everything on this machine, and so can \
                      everything Inforno opens or starts: a script, a tool a model asks for, \
                      a file that exploits a mistake in Inforno."
                .into(),
            advice: "Close Inforno and start it from an ordinary account.".into(),
        };
    }
    // Groups from a directory service have no name in /etc/group, so nothing
    // is known about them.
    let unnamed = match account.unnamed.as_slice() {
        [] => None,
        [id] => Some(format!("a group that /etc/group doesn't name (ID {id})")),
        ids => {
            let ids: Vec<String> = ids.iter().map(u32::to_string).collect();
            Some(format!(
                "groups that /etc/group doesn't name (IDs {})",
                ids.join(", ")
            ))
        }
    };
    const DIRECTORY: &str = "Such groups usually come from a directory service at work or school";
    if account.routes.is_empty() {
        return match unnamed {
            None => Item {
                level: Level::Fine,
                title: "Your account's groups give it no way to become root".into(),
                meaning: "Two things can't be seen from here: a sudoers rule that names your \
                          account directly, and the root password, if you ever type it in this \
                          session."
                    .into(),
                advice: String::new(),
            },
            Some(unnamed) => Item {
                level: Level::Unsure,
                title: "Some of your account's groups couldn't be checked".into(),
                meaning: format!(
                    "None of the groups /etc/group names gives your account a way to become \
                     root. But it is also in {unnamed}. {DIRECTORY}, and may allow sudo."
                ),
                advice: "Ask whoever manages this machine whether your account can use sudo or \
                         run containers. If it can, use a separate account for that, and this \
                         one for everyday work."
                    .into(),
            },
        };
    }
    let names: Vec<&str> = account
        .routes
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    let many = names.len() > 1;
    let mut meaning = format!(
        "It is in the group{} {}:\n",
        if many { "s" } else { "" },
        quoted_list(&names)
    );
    for (name, how) in &account.routes {
        meaning.push_str(&format!("    {name}: {how}\n"));
    }
    meaning.push_str(
        "\nAny program you run can use the same way in, and a password doesn't stop it: the \
         program can wait until you type your password, or show a prompt that looks like the \
         real one. Once it is root, it can read every key Inforno saves or uses. Nothing \
         protects keys from root.",
    );
    if let Some(unnamed) = unnamed {
        meaning.push_str(&format!(
            "\n\nNot checked: your account is also in {unnamed}. {DIRECTORY}."
        ));
    }
    let mut advice = format!(
        "Use this account for everyday work only, and another one for administration:\n\
         1. Make sure another account can administer this machine: create one that is in \
         {}.\n\
         2. Take this account out, as root:\n",
        if many { "these groups" } else { "this group" }
    );
    for name in &names {
        advice.push_str(&format!("        gpasswd -d YOUR_USER_NAME {name}\n"));
    }
    advice.push_str(
        "3. Log out and back in. From then on, do administration by logging in to the other \
         account in its own session, not with su or sudo from this one.",
    );
    Item {
        level: Level::Warning,
        title: "Your account can become root".into(),
        meaning,
        advice,
    }
}

/// The swap areas, one per line.
#[cfg(target_os = "linux")]
fn area_lines(areas: &[SwapArea]) -> String {
    areas
        .iter()
        .map(|area| format!("    {}: {}", area.path, swap::area_line(area)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether memory can reach the disk unencrypted: `swap` is the areas and
/// whether the kernel can hibernate, or why they couldn't be read.
#[cfg(target_os = "linux")]
fn swap_item(swap: &Result<(Vec<SwapArea>, bool), String>) -> Item {
    const WHAT_SWAP_IS: &str = "When memory runs short, Linux moves parts of running programs' \
                                memory to swap, and what it wrote stays on the disk after the \
                                program closes. That can include an API key Inforno is using.";
    let (areas, can_hibernate) = match swap {
        Ok((areas, can_hibernate)) => (areas, *can_hibernate),
        Err(why) => {
            return Item {
                level: Level::Unsure,
                title: "Couldn't check whether swap is encrypted".into(),
                meaning: format!("{WHAT_SWAP_IS} Inforno {why}."),
                advice: String::new(),
            };
        }
    };
    if areas.is_empty() {
        return Item {
            level: Level::Fine,
            title: "No swap: memory is never written to the disk".into(),
            meaning: String::new(),
            advice: String::new(),
        };
    }
    if areas.iter().all(|area| area.backing.is_safe()) {
        return Item {
            level: Level::Fine,
            title: "Swap is encrypted or kept in memory".into(),
            meaning: area_lines(areas),
            advice: String::new(),
        };
    }
    // A hibernation image goes to swap on a disk, never to zram.
    let hibernates = can_hibernate
        && areas
            .iter()
            .any(|area| area.backing != Backing::InMemory && !area.backing.is_safe());
    let plain = areas
        .iter()
        .any(|area| matches!(area.backing, Backing::Plain(_)));
    let mut meaning = format!("{WHAT_SWAP_IS}\n{}", area_lines(areas));
    if plain {
        meaning.push_str(
            "\n\nWhoever gets hold of the disk, or starts this machine from another system, \
             can read what was swapped out.",
        );
    }
    if hibernates {
        meaning.push_str(if plain {
            "\n\nThis machine can also hibernate. That writes all of memory, keys in use \
             included, to swap that isn't encrypted."
        } else {
            "\n\nThis machine can also hibernate. That writes all of memory, keys in use \
             included, to swap that may not be encrypted."
        });
    }
    const OPTIONS: &str = "- Encrypt the swap: with full-disk encryption, or with a random key in \
                           /etc/crypttab (the machine then can't hibernate).\n\
                           - Replace it with zram (the zram-generator package) and turn the swap \
                           on the disk off.";
    if plain {
        Item {
            level: Level::Warning,
            title: "Swap isn't encrypted".into(),
            meaning,
            advice: format!("An administrator can do either of these:\n{OPTIONS}"),
        }
    } else {
        Item {
            level: Level::Unsure,
            title: "Couldn't tell whether swap is encrypted".into(),
            meaning,
            advice: format!(
                "If the disk the swap is on was encrypted when the system was installed, \
                 there is nothing to do. If it wasn't, an administrator can do either of \
                 these:\n{OPTIONS}"
            ),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn account(uid: u32, routes: &[&'static str], unnamed: &[u32]) -> Result<Account, String> {
        Ok(Account {
            uid,
            routes: routes
                .iter()
                .map(|name| ((*name).to_owned(), "how it leads to root"))
                .collect(),
            unnamed: unnamed.to_vec(),
        })
    }

    fn area(path: &str, backing: Backing) -> SwapArea {
        SwapArea {
            path: path.into(),
            backing,
        }
    }

    fn plain() -> SwapArea {
        area("/dev/sda2", Backing::Plain("sda2".into()))
    }

    fn encrypted() -> SwapArea {
        area("/dev/dm-1", Backing::Encrypted("dm-1".into()))
    }

    fn zram() -> SwapArea {
        area("/dev/zram0", Backing::InMemory)
    }

    fn unknown() -> SwapArea {
        area(
            "/swapfile",
            Backing::Unknown("its filesystem is btrfs".into()),
        )
    }

    #[test]
    fn an_account_with_a_route_to_root_is_warned() {
        let one = account_item(&account(1000, &["sudo"], &[]));
        assert_eq!(one.level, Level::Warning);
        assert!(one.meaning.starts_with("It is in the group \"sudo\":\n"));
        assert!(one.meaning.contains("    sudo: how it leads to root\n"));
        assert!(one.advice.contains("that is in this group."));
        assert!(one.advice.contains("gpasswd -d YOUR_USER_NAME sudo\n"));
        assert!(!one.meaning.contains("Not checked"));

        let three = account_item(&account(1000, &["sudo", "docker", "disk"], &[70001]));
        assert_eq!(three.level, Level::Warning);
        assert!(
            three
                .meaning
                .starts_with("It is in the groups \"sudo\", \"docker\" and \"disk\":\n")
        );
        assert!(three.advice.contains("that is in these groups."));
        for group in ["sudo", "docker", "disk"] {
            assert!(
                three
                    .advice
                    .contains(&format!("gpasswd -d YOUR_USER_NAME {group}\n"))
            );
        }
        assert!(three.meaning.ends_with(
            "Not checked: your account is also in a group that /etc/group doesn't name (ID \
             70001). Such groups usually come from a directory service at work or school."
        ));
        assert_eq!(quoted_list(&["a", "b"]), "\"a\" and \"b\"");
    }

    #[test]
    fn an_account_without_one_is_fine_unless_groups_have_no_name() {
        let fine = account_item(&account(1000, &[], &[]));
        assert_eq!(fine.level, Level::Fine);
        assert!(fine.advice.is_empty());

        let unsure = account_item(&account(1000, &[], &[70001, 70002]));
        assert_eq!(unsure.level, Level::Unsure);
        assert!(
            unsure
                .meaning
                .contains("in groups that /etc/group doesn't name (IDs 70001, 70002). ")
        );
        assert!(
            unsure
                .meaning
                .ends_with("at work or school, and may allow sudo.")
        );
        assert!(!unsure.advice.is_empty());
    }

    #[test]
    fn root_and_an_account_that_cant_be_read() {
        let root = account_item(&account(0, &[], &[]));
        assert_eq!(root.level, Level::Warning);
        assert_eq!(root.title, "Inforno is running as root");

        let failed = account_item(&Err("can't read /etc/group: denied".into()));
        assert_eq!(failed.level, Level::Unsure);
        assert_eq!(failed.meaning, "Inforno can't read /etc/group: denied.");
    }

    #[test]
    fn swap_that_is_absent_encrypted_or_in_memory_is_fine() {
        for areas in [
            vec![],
            vec![encrypted()],
            vec![zram()],
            vec![zram(), encrypted()],
        ] {
            // Hibernation changes nothing when the image would be encrypted.
            for can_hibernate in [false, true] {
                let item = swap_item(&Ok((areas.clone(), can_hibernate)));
                assert_eq!(item.level, Level::Fine, "{areas:?}");
                assert!(item.advice.is_empty());
                assert!(!item.meaning.contains("hibernate"));
            }
        }
        let item = swap_item(&Ok((vec![encrypted()], false)));
        assert_eq!(item.meaning, "    /dev/dm-1: encrypted (dm-1, dm-crypt)");
    }

    #[test]
    fn swap_that_isnt_encrypted_is_warned() {
        let item = swap_item(&Ok((vec![zram(), plain()], false)));
        assert_eq!(item.level, Level::Warning);
        assert_eq!(item.title, "Swap isn't encrypted");
        assert!(item.meaning.contains("    /dev/zram0: in memory (zram)\n"));
        assert!(
            item.meaning
                .contains("    /dev/sda2: NOT encrypted: on sda2")
        );
        assert!(!item.meaning.contains("hibernate"));
        assert!(
            item.advice
                .starts_with("An administrator can do either of these:\n- Encrypt")
        );
        assert!(item.advice.contains("zram-generator"));

        let item = swap_item(&Ok((vec![plain()], true)));
        assert_eq!(item.level, Level::Warning);
        assert!(item.meaning.contains("hibernate"));
        assert!(item.meaning.ends_with("to swap that isn't encrypted."));
        // One unencrypted area is enough, whatever the others are.
        let item = swap_item(&Ok((vec![encrypted(), unknown(), plain()], false)));
        assert_eq!(item.level, Level::Warning);
    }

    #[test]
    fn swap_that_cant_be_traced_is_unsure() {
        let item = swap_item(&Ok((vec![encrypted(), unknown()], false)));
        assert_eq!(item.level, Level::Unsure);
        assert!(
            item.meaning
                .contains("    /swapfile: unknown: its filesystem is btrfs")
        );
        assert!(!item.meaning.contains("Whoever gets hold"));
        assert!(!item.meaning.contains("hibernate"));
        assert!(
            item.advice
                .contains("If it wasn't, an administrator can do either")
        );
        assert!(item.advice.ends_with("turn the swap on the disk off."));

        let item = swap_item(&Ok((vec![unknown()], true)));
        assert!(item.meaning.ends_with("to swap that may not be encrypted."));
        // The image goes to the area on the disk, whatever zram holds.
        let item = swap_item(&Ok((vec![zram(), unknown()], true)));
        assert!(item.meaning.contains("hibernate"));

        let failed = swap_item(&Err("can't read /proc/swaps: denied".into()));
        assert_eq!(failed.level, Level::Unsure);
        assert!(
            failed
                .meaning
                .ends_with("Inforno can't read /proc/swaps: denied.")
        );
    }

    #[test]
    fn this_machine_is_checked() {
        let report = SecurityReport::current();
        assert_eq!(report.items.len(), 2);
        assert!(report.attention() <= 2);
        assert!(report.items.iter().all(|item| !item.title.is_empty()));
        let fine = SecurityReport {
            items: vec![swap_item(&Ok((vec![], false)))],
        };
        assert_eq!(fine.attention(), 0);
    }
}
