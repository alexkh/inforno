//! What the example apps share: how they start, and how they report what
//! they checked (../README.md). Nothing here is needed by an app that uses
//! vaultorno; it is the examples' feedback.
//!
//! Every example runs a list of numbered checks. Each says what was
//! expected and what happened, and the run ends with a count. Exit codes:
//! 0 when every check passed, 1 when one failed, 2 when the example
//! couldn't go on (it says why, and usually what to do).

use std::fmt::Display;
use std::path::Path;
use std::process::ExitCode;

use sha2::{Digest, Sha256};
use vaultorno_client::protocol::{DEFAULT_SOCKET, find_rejected_env};
use vaultorno_client::startup::{Startup, startup};
use vaultorno_client::time::{Clock, SystemClock};
use vaultorno_client::{Error, LockerInfo, Vault};

/// What every example does first thing in `main` (vaultorno §13): record
/// the starting environment, drop the proxy and certificate variables, and
/// become non-dumpable. None of the examples draws with Vulkan, so the
/// loader is left alone.
pub fn start() -> Result<(), Error> {
    startup(&Startup {
        non_dumpable: true,
        pin_vulkan: false,
        remove_network_env: true,
        remove_env: &[],
    })
}

/// The first variable set now that the daemon refuses (vaultorno §7.5),
/// if any. Called after [`start`], which removes only network variables,
/// so what's left is what the program was started with.
pub fn rejected_variable() -> Option<String> {
    let names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    find_rejected_env(&names, &[]).map(str::to_owned)
}

/// Whether a vaultorno daemon is installed here: `Vault::open` uses it
/// when its socket exists, and the `Local` backend otherwise.
pub fn daemon_installed() -> bool {
    Path::new(DEFAULT_SOCKET).exists()
}

/// The first 8 hex digits of `data`'s SHA-256: enough to tell two contents
/// apart without showing either.
pub fn fingerprint(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Where to look when opening a vault fails, and what to do about it.
pub fn advice(err: &Error) -> Option<String> {
    let text = match err {
        Error::NoStatement(_) => {
            "This binary has no valid statement next to it. Statements name the \
             executable's hash, so every build needs signing again: run \
             `./sign.sh` in vaultorno_examples after building."
                .to_owned()
        }
        Error::NotAllowed(m) if m.contains("LD_") => {
            "Started through `cargo run`? Cargo sets LD_LIBRARY_PATH, which the daemon \
             refuses. Run the binary directly, e.g. `target/release/hello_vault`."
                .to_owned()
        }
        Error::NotAllowed(_) => {
            "The daemon refused this binary. `vaultorno check <path to the binary>` \
             shows which check fails, and `sudo vaultorno log --user $USER` shows the \
             refusal. A binary rebuilt since it was signed needs signing again."
                .to_owned()
        }
        Error::Unavailable(_) => {
            "Only an administrator can change this. Signed builds (airtight) need \
             kernel.yama.ptrace_scope 2, package builds (watertight) need 1:\n  \
             echo 2 | sudo tee /proc/sys/kernel/yama/ptrace_scope\n\
             `vaultorno status` shows the current setting and what it allows."
                .to_owned()
        }
        Error::Io(_) if daemon_installed() => format!(
            "{DEFAULT_SOCKET} exists, but the daemon didn't answer. \
             `systemctl status vaultorno.socket vaultorno.service` shows why."
        ),
        Error::KeyUnavailable | Error::KeyMismatch => {
            "Your half of this app's key changed or is gone, so its lockers can't be \
             read. They hold only disposable data: `sudo vaultorno vaults --user $USER` \
             lists the vault, and `sudo vaultorno forget <vault> --user $USER` empties it."
                .to_owned()
        }
        Error::Busy(_) => "Too many connections at once; try again.".to_owned(),
        Error::Sealer(_) => "No daemon is installed, and the Local backend's OS sealer failed \
             (systemd-creds --user on Linux)."
            .to_owned(),
        _ => return None,
    };
    Some(text)
}

/// The numbered checks of one run, and their outcome.
pub struct Report {
    step: usize,
    failed: usize,
}

const OK: &str = "ok  ";
const FAIL: &str = "FAIL";
/// Where the text under a check starts.
const INDENT: &str = "          ";

impl Report {
    /// Prints what the example is about to do.
    pub fn start(name: &str, what: &str) -> Report {
        println!("{name}: {what}\n");
        Report { step: 0, failed: 0 }
    }

    fn line(&mut self, mark: &str, what: &str) {
        self.step += 1;
        println!("{:>3}. {mark}  {what}", self.step);
    }

    /// A check that passed, with what it found.
    pub fn pass(&mut self, what: &str, found: impl Display) {
        self.line(OK, what);
        print_indented(&found.to_string());
    }

    /// A check that failed: what was expected, and what happened instead.
    pub fn fail(&mut self, what: &str, expected: impl Display, got: impl Display) {
        self.failed += 1;
        self.line(FAIL, what);
        print_indented(&format!("expected: {expected}"));
        print_indented(&format!("got:      {got}"));
    }

    /// [`pass`](Self::pass) or [`fail`](Self::fail), as `ok` says; returns `ok`.
    pub fn check(
        &mut self,
        ok: bool,
        what: &str,
        expected: impl Display,
        got: impl Display,
    ) -> bool {
        if ok {
            self.pass(what, got);
        } else {
            self.fail(what, expected, got);
        }
        ok
    }

    /// Something worth knowing about the last check, which doesn't change
    /// its outcome.
    pub fn note(&self, text: impl Display) {
        print_indented(&format!("note: {text}"));
    }

    /// The step `what` couldn't be done, so nothing after it can run.
    pub fn stop(&mut self, what: &str, err: &Error) -> ExitCode {
        let advice = advice(err);
        self.give_up(what, &format!("error: {err}"), advice.as_deref())
    }

    /// Like [`stop`](Self::stop), for a reason that isn't a vault error.
    pub fn give_up(&mut self, what: &str, why: &str, advice: Option<&str>) -> ExitCode {
        self.failed += 1;
        self.line(FAIL, what);
        print_indented(why);
        if let Some(advice) = advice {
            print_indented(advice);
        }
        println!(
            "\nstopped after check {}: the checks after it need it",
            self.step
        );
        ExitCode::from(2)
    }

    /// The check every example starts with: no variable the daemon refuses
    /// is set (vaultorno §7.5). `binary` is how to run this one directly.
    pub fn check_environment(&mut self, binary: &str) {
        const WHAT: &str = "no variable the daemon refuses is set";
        match rejected_variable() {
            None => self.pass(WHAT, "LD_*, VK_* and the rest are unset"),
            Some(var) => {
                self.fail(
                    WHAT,
                    "none of LD_*, VK_* and the rest",
                    format!("{var} is set"),
                );
                self.note(format!(
                    "cargo run sets LD_LIBRARY_PATH: run target/release/{binary} directly"
                ));
            }
        }
    }

    /// Notes under the check that opened `vault`: which backend it is, and
    /// anything its owner should know.
    pub fn note_vault(&self, vault: &Vault) {
        match vault.vault_name() {
            None => self.note(
                "no daemon is installed, so this is the Local backend: any program \
                 running as you can open these lockers. Install vaultorno for per-app \
                 protection.",
            ),
            Some(name) => self.note(format!("vault {name}, named by this app's signing key")),
        }
        if vault.refused() > 0 {
            self.note(format!(
                "{} refused attempts to open this vault since its last successful \
                 open: other programs tried",
                vault.refused()
            ));
        }
        let expires = vault.statement_expires();
        if expires != 0 && expires < SystemClock.now() + 2 * 86_400 {
            self.note("the statement expires within two days: sign this build again");
        }
    }

    /// Checks that the statement names `locker`, for writing if `write`;
    /// returns what `list` says about it.
    pub fn check_locker(
        &mut self,
        lockers: &[LockerInfo],
        locker: &str,
        write: bool,
    ) -> Option<LockerInfo> {
        let access = |w: bool| if w { "write" } else { "read only" };
        let found = lockers.iter().find(|l| l.name == locker).cloned();
        let ok = found.as_ref().is_some_and(|l| l.write || !write);
        let got = match &found {
            Some(l) => format!("{locker}, {}", access(l.write)),
            None => {
                let names: Vec<&str> = lockers.iter().map(|l| l.name.as_str()).collect();
                format!("only {names:?}")
            }
        };
        self.check(
            ok,
            &format!("the statement lists the locker `{locker}`"),
            format!("{locker}, {}", access(write)),
            got,
        );
        found
    }

    /// Prints the count; exit code 0 if every check passed, else 1.
    pub fn finish(self) -> ExitCode {
        if self.failed == 0 {
            println!("\nall {} checks passed", self.step);
            ExitCode::SUCCESS
        } else {
            println!("\n{} of {} checks failed", self.failed, self.step);
            ExitCode::from(1)
        }
    }
}

/// Prints `text` under the last check, wrapped to 80 columns. Lines that
/// start with spaces (commands to type) are kept whole.
fn print_indented(text: &str) {
    const WIDTH: usize = 80 - INDENT.len();
    for line in text.lines() {
        if line.starts_with(' ') || line.chars().count() <= WIDTH {
            println!("{INDENT}{line}");
            continue;
        }
        let mut out = String::new();
        for word in line.split(' ') {
            if !out.is_empty() && out.chars().count() + 1 + word.chars().count() > WIDTH {
                println!("{INDENT}{out}");
                out.clear();
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        println!("{INDENT}{out}");
    }
}
