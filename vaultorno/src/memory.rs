//! Keeping the daemon's memory out of swap (design doc §2).
//!
//! The daemon holds the master key, the per-file keys and HKDF state it
//! derives from it, and daemon's halves, in its own buffers and in messages.
//! Swap that isn't encrypted would put any of them on the disk, which is
//! exactly what sealing the master key is there to prevent. So the daemon
//! locks all of its memory, present and future, each page as it is first
//! used (`MCL_ONFAULT`): none of it is ever swapped out. `init` and root's
//! `status`, which also hold the master key, do the same.
//!
//! Locking doesn't keep memory out of a hibernation image, which holds all
//! of RAM: only encrypted swap does that. `vaultorno status` reports both.
//!
//! Locking is attempted only when nothing limits it: with an
//! `RLIMIT_MEMLOCK`, `MCL_FUTURE` would make the first mapping past the
//! limit (a new thread's stack) fail, and with it the connection.
//! `vaultorno.service` sets `LimitMEMLOCK=infinity`; root has
//! `CAP_IPC_LOCK`.

use rustix::mm::{MlockAllFlags, mlockall};
use rustix::process::{Resource, getrlimit};
use rustix::thread::{CapabilitySet, capabilities};

/// Locks all of this process's memory, present and future. `Err` says why
/// it wasn't, for the log.
pub fn lock_all() -> Result<(), String> {
    let unlimited = getrlimit(Resource::Memlock).current.is_none()
        || capabilities(None).is_ok_and(|c| c.effective.contains(CapabilitySet::IPC_LOCK));
    if !unlimited {
        return Err(
            "RLIMIT_MEMLOCK is limited (vaultorno.service sets LimitMEMLOCK=infinity)".into(),
        );
    }
    mlockall(MlockAllFlags::CURRENT | MlockAllFlags::FUTURE | MlockAllFlags::ONFAULT)
        .map_err(|e| format!("mlockall: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `VmLck` of this process, in kB.
    fn vm_lck() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("VmLck:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap()
    }

    /// Either it locks, or it says why not; it never half-locks. Run in a
    /// process of its own, since locking applies to the whole process.
    #[test]
    fn locks_everything_or_explains() {
        if std::env::var_os("VAULTORNO_LOCK_CHILD").is_none() {
            let me = std::env::current_exe().unwrap();
            let out = std::process::Command::new(me)
                .args(["--exact", "memory::tests::locks_everything_or_explains"])
                .args(["--nocapture", "--test-threads=1"])
                .env("VAULTORNO_LOCK_CHILD", "1")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            return;
        }
        assert_eq!(vm_lck(), 0);
        match lock_all() {
            Ok(()) => {
                assert!(vm_lck() > 0);
                // Memory mapped later is locked too.
                let more = std::thread::spawn(|| {
                    vec![1u8; 1 << 20].iter().map(|&b| b as u64).sum::<u64>()
                });
                assert_eq!(more.join().unwrap(), 1 << 20);
                println!("locked: VmLck {} kB", vm_lck());
            }
            Err(why) => {
                assert!(
                    why.contains("RLIMIT_MEMLOCK") || why.contains("mlockall"),
                    "{why}"
                );
                assert_eq!(vm_lck(), 0);
                println!("not locked: {why}");
            }
        }
    }
}
