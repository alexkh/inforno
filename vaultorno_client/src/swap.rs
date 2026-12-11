//! Where memory can be written to disk, for `vaultorno status` and for
//! apps' security reports (design doc §2, §12, §13): each swap area in
//! `/proc/swaps`, whether Linux encrypts the device under it, and whether
//! the kernel can hibernate.
//!
//! The daemon's memory is locked (§2), but apps' memory isn't, and
//! a hibernation image holds all of RAM, locked or not. Swap that isn't
//! encrypted can therefore put keys on the disk, which is what sealing the
//! master key to the machine is there to prevent.
//!
//! A device counts as encrypted when it is, or sits only on, dm-crypt
//! devices (`dm/uuid` starting `CRYPT-`): LUKS, plain dm-crypt and
//! random-key swap. Self-encrypting drives aren't recognised.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The major number in a device ID, as Linux packs `st_dev` and `st_rdev`.
fn major(dev: u64) -> u32 {
    (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0x0000_0fff)) as u32
}

/// The minor number in a device ID.
fn minor(dev: u64) -> u32 {
    (((dev >> 12) & 0xffff_ff00) | (dev & 0x0000_00ff)) as u32
}

/// Deepest stack of devices followed (a file on LVM on dm-crypt on a
/// partition is three).
const MAX_DEPTH: u32 = 8;

/// What a swap area is written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backing {
    /// dm-crypt, named by its device (`dm-0`).
    Encrypted(String),
    /// zram with no writeback device: compressed in memory, never on disk.
    InMemory,
    /// A device Linux doesn't encrypt, named (`nvme0n1p3`).
    Plain(String),
    /// Can't tell, and why.
    Unknown(String),
}

impl Backing {
    /// Nothing readable reaches the disk.
    pub fn is_safe(&self) -> bool {
        matches!(self, Backing::Encrypted(_) | Backing::InMemory)
    }
}

/// A line of `/proc/swaps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapArea {
    pub path: String,
    pub backing: Backing,
}

/// The areas in `proc_swaps` (the text of `/proc/swaps`), each traced
/// through `sys` (`/sys`).
pub fn swap_areas(sys: &Path, proc_swaps: &str) -> Vec<SwapArea> {
    parse_proc_swaps(proc_swaps)
        .into_iter()
        .map(|(path, partition)| SwapArea {
            backing: backing_of_path(sys, Path::new(&path), partition),
            path,
        })
        .collect()
}

/// `(path, is a partition)` for each area in `/proc/swaps`, whose first
/// line is a header and whose paths escape whitespace and `\` in octal.
pub fn parse_proc_swaps(text: &str) -> Vec<(String, bool)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let path = unescape(fields.next()?);
            let partition = fields.next()? == "partition";
            Some((path, partition))
        })
        .collect()
}

/// Undoes the kernel's `\ooo` escapes.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = b[i + 1..i + 4]
                .iter()
                .fold(0u32, |a, c| a * 8 + u32::from(c - b'0'));
            if let Ok(v) = u8::try_from(v) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the area at `path` is written to: the device itself for a
/// partition, the device under its filesystem for a file.
fn backing_of_path(sys: &Path, path: &Path, partition: bool) -> Backing {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Backing::Unknown(format!("can't look at it: {e}")),
    };
    let dev = if partition { meta.rdev() } else { meta.dev() };
    if major(dev) == 0 {
        return Backing::Unknown("its filesystem isn't on one block device (btrfs, say)".into());
    }
    backing_of(sys, major(dev), minor(dev))
}

/// What the block device `major:minor` is, through `sys` (`/sys`).
pub fn backing_of(sys: &Path, major: u32, minor: u32) -> Backing {
    let link = sys.join(format!("dev/block/{major}:{minor}"));
    match fs::canonicalize(&link) {
        Ok(dir) => classify(&dir, 0),
        Err(e) => Backing::Unknown(format!("no device {major}:{minor} in sysfs: {e}")),
    }
}

fn name_of(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

/// The devices `dir` is built on, from its `slaves` folder.
fn slaves(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir.join("slaves")) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| fs::canonicalize(e.path()).ok())
        .collect();
    out.sort();
    out
}

fn classify(dir: &Path, depth: u32) -> Backing {
    let name = name_of(dir);
    if depth > MAX_DEPTH {
        return Backing::Unknown(format!("{name} is stacked on too many devices"));
    }
    if name.starts_with("zram") {
        return match read_trim(&dir.join("backing_dev")).as_deref() {
            None | Some("none") | Some("") => Backing::InMemory,
            Some(dev) => Backing::Unknown(format!("{name} writes pages back to {dev}")),
        };
    }
    if read_trim(&dir.join("dm/uuid")).is_some_and(|u| u.starts_with("CRYPT-")) {
        return Backing::Encrypted(name);
    }
    // A partition is what its disk is.
    if dir.join("partition").exists()
        && let Some(disk) = dir.parent()
    {
        return match classify(disk, depth + 1) {
            Backing::Plain(_) => Backing::Plain(name),
            other => other,
        };
    }
    let under = slaves(dir);
    if !under.is_empty() {
        let parts: Vec<Backing> = under.iter().map(|d| classify(d, depth + 1)).collect();
        // Encrypted only if everything under it is.
        return match parts.iter().find(|b| !matches!(b, Backing::Encrypted(_))) {
            Some(weak) => weak.clone(),
            None => parts[0].clone(),
        };
    }
    if name.starts_with("loop") {
        return Backing::Unknown(format!("{name} is a loop device"));
    }
    Backing::Plain(name)
}

/// Whether the kernel offers hibernation (`disk` in `/sys/power/state`).
pub fn can_hibernate(sys: &Path) -> bool {
    read_trim(&sys.join("power/state")).is_some_and(|s| s.split_whitespace().any(|w| w == "disk"))
}

/// `status`'s summary of the swap areas.
pub fn swap_line(areas: &[SwapArea]) -> String {
    if areas.is_empty() {
        "none: memory is never written out to disk".into()
    } else if areas.iter().all(|a| a.backing.is_safe()) {
        "encrypted or kept in memory: nothing readable reaches the disk".into()
    } else if areas.iter().any(|a| matches!(a.backing, Backing::Plain(_))) {
        "NOT encrypted: memory swapped out, an app's keys included, can be read from the disk"
            .into()
    } else {
        "can't tell whether all of it is encrypted".into()
    }
}

/// One area, for the lines under the summary.
pub fn area_line(area: &SwapArea) -> String {
    match &area.backing {
        Backing::Encrypted(dev) => format!("encrypted ({dev}, dm-crypt)"),
        Backing::InMemory => "in memory (zram)".into(),
        Backing::Plain(dev) => format!("NOT encrypted: on {dev}"),
        Backing::Unknown(why) => format!("unknown: {why}"),
    }
}

/// `status`'s line on hibernation. The image holds all of RAM, locked or
/// not, and goes to a swap area on disk.
pub fn hibernation_line(can: bool, areas: &[SwapArea]) -> String {
    let on_disk: Vec<&SwapArea> = areas
        .iter()
        .filter(|a| a.backing != Backing::InMemory)
        .collect();
    if !can {
        "not offered by the kernel".into()
    } else if on_disk.is_empty() {
        "offered, but there is no swap on disk to write an image to".into()
    } else if on_disk.iter().all(|a| a.backing.is_safe()) {
        "the image, all of memory, goes to encrypted swap".into()
    } else if on_disk
        .iter()
        .any(|a| matches!(a.backing, Backing::Plain(_)))
    {
        "would write all of memory, the master key included, to swap that isn't encrypted".into()
    } else {
        "would write all of memory, the master key included, to swap that may not be encrypted"
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A fake `/sys`: `dev/block/<maj:min>` links to `devices/<dir>`.
    struct Sys(tempfile::TempDir);

    impl Sys {
        fn new() -> Sys {
            let t = tempfile::tempdir().unwrap();
            fs::create_dir_all(t.path().join("dev/block")).unwrap();
            Sys(t)
        }
        fn root(&self) -> &Path {
            self.0.path()
        }
        /// Adds a device at `devices/<rel>`, with `files` (relative path,
        /// contents) and slaves (relative to `devices`).
        fn device(&self, id: &str, rel: &str, files: &[(&str, &str)], slaves: &[&str]) {
            let dir = self.root().join("devices").join(rel);
            fs::create_dir_all(&dir).unwrap();
            for (f, text) in files {
                let p = dir.join(f);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, text).unwrap();
            }
            if !slaves.is_empty() {
                fs::create_dir_all(dir.join("slaves")).unwrap();
                for s in slaves {
                    let target = self.root().join("devices").join(s);
                    symlink(&target, dir.join("slaves").join(name_of(&target))).unwrap();
                }
            }
            if !id.is_empty() {
                symlink(&dir, self.root().join("dev/block").join(id)).unwrap();
            }
        }
        fn of(&self, id: &str) -> Backing {
            let (a, b) = id.split_once(':').unwrap();
            backing_of(self.root(), a.parse().unwrap(), b.parse().unwrap())
        }
    }

    fn machine() -> Sys {
        let s = Sys::new();
        // sda: partitions sda1 (plain), sda2 (under LUKS dm-0), sda3 (md0).
        s.device("8:0", "pci/block/sda", &[], &[]);
        s.device("8:1", "pci/block/sda/sda1", &[("partition", "1")], &[]);
        s.device("8:2", "pci/block/sda/sda2", &[("partition", "2")], &[]);
        s.device("8:3", "pci/block/sda/sda3", &[("partition", "3")], &[]);
        s.device("8:17", "pci/block/sdb/sdb1", &[("partition", "1")], &[]);
        s.device(
            "253:0",
            "virtual/block/dm-0",
            &[("dm/uuid", "CRYPT-LUKS2-0123-root\n")],
            &["pci/block/sda/sda2"],
        );
        // LVM on LUKS: encrypted.
        s.device(
            "253:1",
            "virtual/block/dm-1",
            &[("dm/uuid", "LVM-abc\n")],
            &["virtual/block/dm-0"],
        );
        // LVM on a plain partition.
        s.device(
            "253:2",
            "virtual/block/dm-2",
            &[("dm/uuid", "LVM-def\n")],
            &["pci/block/sda/sda1"],
        );
        // Random-key swap from crypttab.
        s.device(
            "253:3",
            "virtual/block/dm-3",
            &[("dm/uuid", "CRYPT-PLAIN-swap\n")],
            &["pci/block/sda/sda3"],
        );
        // LVM across an encrypted and a plain device: not encrypted.
        s.device(
            "253:4",
            "virtual/block/dm-4",
            &[("dm/uuid", "LVM-ghi\n")],
            &["virtual/block/dm-0", "pci/block/sdb/sdb1"],
        );
        s.device(
            "9:0",
            "virtual/block/md0",
            &[],
            &["pci/block/sda/sda3", "pci/block/sdb/sdb1"],
        );
        s.device(
            "259:1",
            "virtual/block/md0/md0p1",
            &[("partition", "1")],
            &[],
        );
        s.device(
            "252:0",
            "virtual/block/zram0",
            &[("backing_dev", "none\n")],
            &[],
        );
        s.device(
            "252:1",
            "virtual/block/zram1",
            &[("backing_dev", "/dev/sdb1\n")],
            &[],
        );
        s.device("7:0", "virtual/block/loop0", &[], &[]);
        s
    }

    #[test]
    fn devices_are_traced_to_dm_crypt() {
        let s = machine();
        let enc = |d: &str| Backing::Encrypted(d.into());
        let plain = |d: &str| Backing::Plain(d.into());
        assert_eq!(s.of("253:0"), enc("dm-0"));
        assert_eq!(s.of("253:1"), enc("dm-0"));
        assert_eq!(s.of("253:3"), enc("dm-3"));
        assert_eq!(s.of("253:2"), plain("sda1"));
        assert_eq!(s.of("253:4"), plain("sdb1"));
        assert_eq!(s.of("8:1"), plain("sda1"));
        assert_eq!(
            s.of("8:2"),
            plain("sda2"),
            "the partition under LUKS, read raw"
        );
        assert_eq!(s.of("9:0"), plain("sda3"));
        assert_eq!(s.of("259:1"), plain("md0p1"));
        assert_eq!(s.of("252:0"), Backing::InMemory);
        assert!(matches!(s.of("252:1"), Backing::Unknown(w) if w.contains("/dev/sdb1")));
        assert!(matches!(s.of("7:0"), Backing::Unknown(w) if w.contains("loop")));
        assert!(matches!(s.of("1:99"), Backing::Unknown(_)));
    }

    #[test]
    fn proc_swaps_is_parsed_with_its_escapes() {
        let text = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n\
                    /dev/dm-1                               partition\t8388604\t\t0\t\t-2\n\
                    /swap\\040files/one\\134two              file\t\t1048572\t\t0\t\t-3\n\
                    /dev/zram0                              partition\t4194300\t\t0\t\t100\n";
        assert_eq!(
            parse_proc_swaps(text),
            vec![
                ("/dev/dm-1".to_owned(), true),
                ("/swap files/one\\two".to_owned(), false),
                ("/dev/zram0".to_owned(), true),
            ]
        );
        assert_eq!(
            parse_proc_swaps("Filename Type Size Used Priority\n"),
            vec![]
        );
        assert_eq!(unescape("a\\0"), "a\\0");
        assert_eq!(unescape("\\777x"), "\\777x");
    }

    #[test]
    fn a_missing_area_is_unknown_and_a_real_file_is_traced() {
        let s = machine();
        let missing = swap_areas(s.root(), "header\n/nonexistent/swap file 1 0 -2\n");
        assert!(matches!(&missing[0].backing, Backing::Unknown(w) if w.contains("can't look")));
        // A real file on whatever this machine has: some answer, never a panic.
        let file = tempfile::NamedTempFile::new().unwrap();
        let text = format!("header\n{} file 1 0 -2\n", file.path().display());
        let real = swap_areas(Path::new("/sys"), &text);
        assert_eq!(real.len(), 1);
    }

    fn area(b: Backing) -> SwapArea {
        SwapArea {
            path: "/x".into(),
            backing: b,
        }
    }

    #[test]
    fn summaries() {
        let enc = area(Backing::Encrypted("dm-0".into()));
        let zram = area(Backing::InMemory);
        let plain = area(Backing::Plain("sda2".into()));
        let unknown = area(Backing::Unknown("btrfs".into()));

        assert!(swap_line(&[]).starts_with("none"));
        assert!(swap_line(&[enc.clone(), zram.clone()]).starts_with("encrypted or kept"));
        assert!(swap_line(&[enc.clone(), plain.clone(), unknown.clone()]).starts_with("NOT"));
        assert!(swap_line(&[enc.clone(), unknown.clone()]).starts_with("can't tell"));

        assert!(hibernation_line(false, std::slice::from_ref(&plain)).starts_with("not offered"));
        assert!(hibernation_line(true, std::slice::from_ref(&zram)).contains("no swap on disk"));
        assert!(hibernation_line(true, &[]).contains("no swap on disk"));
        assert!(hibernation_line(true, &[zram.clone(), enc.clone()]).contains("goes to encrypted"));
        assert!(hibernation_line(true, &[enc.clone(), plain]).contains("isn't encrypted"));
        assert!(hibernation_line(true, &[enc, unknown]).contains("may not be"));
    }

    #[test]
    fn device_ids_are_unpacked() {
        // The kernel's packing, the other way round.
        let pack = |major: u64, minor: u64| {
            (major & 0xffff_f000) << 32
                | (major & 0x0fff) << 8
                | (minor & 0xffff_ff00) << 12
                | (minor & 0xff)
        };
        assert_eq!((major(0x0801), minor(0x0801)), (8, 1));
        // An NVMe partition past minor 255.
        assert_eq!((major(0x0011_0305), minor(0x0011_0305)), (259, 261));
        for (a, b) in [(0, 0), (253, 3), (4095, 255), (4096, 256), (0xffff_ffff, 0xffff_ffff)] {
            let dev = pack(a, b);
            assert_eq!((u64::from(major(dev)), u64::from(minor(dev))), (a, b));
        }
    }

    #[test]
    fn hibernation_is_read_from_power_state() {
        let s = Sys::new();
        assert!(!can_hibernate(s.root()));
        fs::create_dir_all(s.root().join("power")).unwrap();
        fs::write(s.root().join("power/state"), "freeze mem\n").unwrap();
        assert!(!can_hibernate(s.root()));
        fs::write(s.root().join("power/state"), "freeze mem disk\n").unwrap();
        assert!(can_hibernate(s.root()));
    }
}
