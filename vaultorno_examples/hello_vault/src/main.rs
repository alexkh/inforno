//! hello_vault: the whole client API in one run (../README.md).
//!
//! Opens its own vault, fills one locker, reads it back, rewrites it, shows
//! that a write with an old revision is refused, and waits for the locker
//! to expire. Its secret is 32 random bytes it makes itself, so losing it
//! costs nothing. It never prints a locker's contents: only revisions,
//! sizes, expiries and a short hash.
//!
//! `--local` uses the `Local` backend even where the daemon is installed.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use checks::{Report, fingerprint, rejected_variable, start};
use vaultorno_client::time::{Clock, SystemClock, format_rfc3339};
use vaultorno_client::{Error, ExposeSecret, LocalOptions, LockerInfo, Vault};
use zeroize::Zeroizing;

const APP: &str = "hello_vault";
const LOCKER: &str = "demo";
/// sign.sh declares `demo` with `lifetime_days: 0.0001`: 8.64 seconds,
/// rounded up to 9.
const LIFETIME_SECS: u64 = 9;

const USAGE: &str = "usage: hello_vault [--local]

  --local   use the Local backend even where the vaultorno daemon is installed";

fn main() -> ExitCode {
    // First thing, while this is the only thread (vaultorno §13).
    if let Err(e) = start() {
        eprintln!("hello_vault: {e}");
        return ExitCode::from(2);
    }
    let local = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--local" => true,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    run(local)
}

fn run(local: bool) -> ExitCode {
    let clock = SystemClock;
    let mut r = Report::start(
        APP,
        "opens its vault, writes and reads one locker, and watches it expire",
    );

    // 1. The environment, before the daemon judges it.
    match rejected_variable() {
        None => r.pass("no variable the daemon refuses is set", "LD_*, VK_* and the rest are unset"),
        Some(var) => {
            r.fail(
                "no variable the daemon refuses is set",
                "none of LD_*, VK_* and the rest (vaultorno §7.5)",
                format!("{var} is set"),
            );
            r.note("cargo run sets LD_LIBRARY_PATH: run target/release/hello_vault directly");
        }
    }

    // 2. Open: the daemon if it's installed, otherwise Local.
    let opened = if local {
        Vault::local(LocalOptions::new(APP))
    } else {
        Vault::open(APP)
    };
    let vault = match opened {
        Ok(v) => v,
        Err(e) => return r.stop("open the vault", &e),
    };
    r.pass("open the vault", vault.describe());
    match (local, vault.vault_name()) {
        (true, _) => r.note("--local: the Local backend, as asked"),
        (false, None) => r.note(
            "no daemon is installed, so this is the Local backend: any program running \
             as you can open these lockers. Install vaultorno for per-app protection.",
        ),
        (false, Some(name)) => r.note(format!("vault {name}, named by this app's signing key")),
    }
    if vault.refused() > 0 {
        r.note(format!(
            "{} refused attempts to open this vault since its last successful open: \
             other programs tried",
            vault.refused()
        ));
    }
    if vault.statement_expires() != 0 && vault.statement_expires() < clock.now() + 2 * 86_400 {
        r.note("the statement expires within two days: sign this build again");
    }

    // 3. The locker this binary's statement names.
    let lockers = match vault.list() {
        Ok(l) => l,
        Err(e) => return r.stop("list the lockers", &e),
    };
    let names: Vec<&str> = lockers.iter().map(|l| l.name.as_str()).collect();
    let demo = lockers.iter().find(|l| l.name == LOCKER);
    r.check(
        demo.is_some_and(|l| l.write),
        "the statement lists the locker `demo`, for writing",
        "demo, write",
        match demo {
            Some(l) => format!("demo, {}", if l.write { "write" } else { "read only" }),
            None => format!("only {names:?}"),
        },
    );
    if demo.is_some_and(|l| l.revision != 0) {
        // Left by a run that stopped before the locker expired.
        let emptied = vault
            .get(LOCKER)
            .and_then(|old| vault.put(LOCKER, &[], old.revision));
        match emptied {
            Ok(_) => r.note("emptied what an earlier run left in `demo`"),
            Err(e) => return r.stop("empty what an earlier run left", &e),
        }
    }

    // 4. Fill it. The first write sets the expiry.
    let first = match random_bytes() {
        Ok(b) => b,
        Err(e) => return r.stop("make 32 random bytes", &e),
    };
    let before = clock.now();
    let filled = match vault.put(LOCKER, &first[..], 0) {
        Ok(s) => s,
        Err(e) => return r.stop("fill `demo`", &e),
    };
    let after = clock.now();
    let expires = filled.expires;
    r.check(
        filled.revision != 0
            && (before + LIFETIME_SECS..=after + LIFETIME_SECS).contains(&expires),
        "fill `demo`: a new revision, expiring in 9 seconds",
        format!("a revision, and expiry at {}", when(before + LIFETIME_SECS)),
        format!(
            "revision {:016x}, expiry {}",
            filled.revision,
            if expires == 0 { "never".to_owned() } else { when(expires) }
        ),
    );
    if expires == 0 || expires > after + LIFETIME_SECS {
        r.note("the statement gives `demo` another lifetime than the 9 seconds this example expects");
    }

    // 5. Read it back.
    let read = match vault.get(LOCKER) {
        Ok(l) => l,
        Err(e) => return r.stop("read `demo` back", &e),
    };
    let data = read.data.expose_secret();
    r.check(
        data == &first[..] && read.revision == filled.revision && read.expires == expires,
        "read `demo` back: the same contents, revision and expiry",
        format!("32 bytes, sha256 {}…, revision {:016x}", fingerprint(&first[..]), filled.revision),
        format!(
            "{} bytes, sha256 {}…, revision {:016x}",
            data.len(),
            fingerprint(data),
            read.revision
        ),
    );

    // 6. Rewrite it: a new revision, but the expiry stays.
    let second = match random_bytes() {
        Ok(b) => b,
        Err(e) => return r.stop("make 32 random bytes", &e),
    };
    let rewritten = match vault.put(LOCKER, &second[..], filled.revision) {
        Ok(s) => s,
        Err(e) => return r.stop("rewrite `demo`", &e),
    };
    r.check(
        rewritten.revision != filled.revision && rewritten.expires == expires,
        "rewrite `demo`: a new revision, the same expiry",
        format!("a revision other than {:016x}, expiry {}", filled.revision, when(expires)),
        format!("revision {:016x}, expiry {}", rewritten.revision, when(rewritten.expires)),
    );

    // 7. A write that expects the old revision is refused.
    match vault.put(LOCKER, &first[..], filled.revision) {
        Err(Error::Conflict) => r.pass(
            "a write expecting the old revision is refused",
            "Conflict: someone wrote since that revision was read",
        ),
        Ok(s) => r.fail(
            "a write expecting the old revision is refused",
            "Conflict",
            format!("it was stored, as revision {:016x}", s.revision),
        ),
        Err(e) => return r.stop("write with the old revision", &e),
    }
    match vault.get(LOCKER) {
        Ok(l) => {
            let d = l.data.expose_secret();
            r.check(
                d == &second[..],
                "the refused write changed nothing",
                format!("sha256 {}…", fingerprint(&second[..])),
                format!("sha256 {}…", fingerprint(d)),
            );
        }
        Err(e) => return r.stop("read `demo` again", &e),
    }

    // 8. update(): read, edit and write, retried on a conflict.
    let updated = match vault.update(LOCKER, |old| {
        let mut new = old.to_vec();
        new.push(b'!');
        Ok(new)
    }) {
        Ok(s) => s,
        Err(e) => return r.stop("update `demo`", &e),
    };
    r.check(
        updated.revision != rewritten.revision && updated.expires == expires,
        "update() appends a byte: a new revision, the same expiry",
        format!("a revision other than {:016x}", rewritten.revision),
        format!("revision {:016x}", updated.revision),
    );

    // 9. What the daemon knows: a size class, not the size.
    match vault.list() {
        Ok(l) => {
            let got = l.iter().find(|i| i.name == LOCKER);
            r.check(
                got.is_some_and(|i| {
                    i.revision == updated.revision && i.size == 1024 && i.expires == expires
                }),
                "list() shows the revision, a size class and the expiry",
                format!("revision {:016x}, size class 1024 bytes for 33 bytes", updated.revision),
                describe(got),
            );
        }
        Err(e) => return r.stop("list the lockers again", &e),
    }

    // 10. Wait for the expiry. Afterwards the locker reads as empty.
    let wait = (expires + 1).saturating_sub(clock.now());
    if expires == 0 || wait > 2 * LIFETIME_SECS {
        r.fail(
            "after its expiry, `demo` reads as empty",
            format!("an expiry within {LIFETIME_SECS} seconds, to wait for"),
            if expires == 0 { "no expiry".to_owned() } else { format!("{wait} seconds away: not waited") },
        );
        // Don't leave a locker behind for the next run.
        if let Err(e) = vault.put(LOCKER, &[], updated.revision) {
            return r.stop("empty `demo`", &e);
        }
        r.note("emptied `demo` instead");
        return r.finish();
    }
    println!("{:>3}  …  waiting {wait} seconds for `demo` to expire", "");
    sleep(Duration::from_secs(wait));
    match vault.get(LOCKER) {
        Ok(l) => r.check(
            l.revision == 0 && l.data.expose_secret().is_empty(),
            "after its expiry, `demo` reads as empty",
            "no data, revision 0",
            format!("{} bytes, revision {:016x}", l.data.expose_secret().len(), l.revision),
        ),
        Err(e) => return r.stop("read `demo` after its expiry", &e),
    };

    r.finish()
}

fn random_bytes() -> Result<Zeroizing<[u8; 32]>, Error> {
    let mut buf = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut buf[..]).map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
    Ok(buf)
}

fn when(t: u64) -> String {
    format_rfc3339(t)
}

fn describe(info: Option<&LockerInfo>) -> String {
    match info {
        Some(i) => format!(
            "revision {:016x}, size class {} bytes, expiry {}",
            i.revision,
            i.size,
            if i.expires == 0 { "never".to_owned() } else { when(i.expires) }
        ),
        None => "no locker `demo`".to_owned(),
    }
}
