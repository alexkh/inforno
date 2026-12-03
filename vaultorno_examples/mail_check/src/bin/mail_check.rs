//! mail_check: counts unread mail in each account, with the key mail_unlock
//! cached, and never asks anything (../README.md). Run it from a timer
//! or a status bar.
//!
//! It reads the accounts file, passwords included, and uses each password
//! itself: only to log in to the server stored with it, over TLS. It prints
//! only names and counts. So any program running as you can run it and
//! learn how much unread mail you have, but not a password.
//!
//! Its statement lets it read the locker, not write it: it can't cache a
//! key, so it can't extend the 12 hours either.

use std::process::ExitCode;

use checks::{Report, start};
use mail_check::store::{DataKey, StoreError, open_with_key};
use mail_check::{APP, LOCKER, accounts_file, imap, read_accounts};
use vaultorno_client::time::{Clock, SystemClock, format_rfc3339};
use vaultorno_client::{ExposeSecret, Vault};

const USAGE: &str = "\
usage: mail_check            the numbered checks, then each account's count
       mail_check --brief    one line, for a status bar: work 3 · home 0

Exit code 0 when every account answered, 1 when one didn't, 2 when it
couldn't start: locked (run mail_unlock), or no vault or accounts file.";

fn main() -> ExitCode {
    // First thing, while this is the only thread (vaultorno §13).
    if let Err(e) = start() {
        eprintln!("mail_check: {e}");
        return ExitCode::from(2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => report(),
        ["--brief"] => brief(),
        ["-h" | "--help"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn report() -> ExitCode {
    let now = SystemClock.now();
    let mut r = Report::start(
        "mail_check",
        "counts unread mail with the cached key, without asking anything",
    );
    r.check_environment("mail_check");
    let vault = match Vault::open(APP) {
        Ok(v) => v,
        Err(e) => return r.stop("open the vault", &e),
    };
    r.pass("open the vault", vault.describe());
    r.note_vault(&vault);
    let lockers = match vault.list() {
        Ok(l) => l,
        Err(e) => return r.stop("list the lockers", &e),
    };
    let Some(info) = r.check_locker(&lockers, LOCKER, false) else {
        return r.finish();
    };
    r.check(
        !info.write,
        "it may only read the locker",
        "read only: only mail_unlock caches a key",
        if info.write {
            "read and write"
        } else {
            "read only"
        },
    );

    let locker = match vault.get(LOCKER) {
        Ok(l) => l,
        Err(e) => return r.stop("read the locker", &e),
    };
    if locker.revision == 0 {
        return r.give_up(
            "a key is cached",
            "the locker is empty: locked, or its 12 hours ran out",
            Some("`mail_unlock` asks your passphrase and caches the key again."),
        );
    }
    let Some(key) = DataKey::from_bytes(locker.data.expose_secret()) else {
        return r.give_up(
            "a key is cached",
            "the locker holds something other than a key",
            Some("`mail_unlock lock`, then `mail_unlock`."),
        );
    };
    r.pass(
        "a key is cached",
        format!(
            "until {} ({} left)",
            format_rfc3339(locker.expires),
            left(locker.expires.saturating_sub(now))
        ),
    );

    let path = accounts_file()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let file = match read_accounts() {
        Ok(Some(f)) => f,
        Ok(None) => {
            return r.give_up(
                "the cached key opens the accounts file",
                &format!("there is no {path}"),
                Some("`mail_unlock init` makes one."),
            );
        }
        Err(e) => return r.give_up("read the accounts file", &e.to_string(), None),
    };
    let accounts = match open_with_key(&file, &key) {
        Ok(a) => a,
        Err(e) => {
            let advice = match e {
                StoreError::WrongKey => Some(
                    "The file was replaced, or changed, since its key was cached. \
                     `mail_unlock` opens it with your passphrase and caches its key.",
                ),
                _ => None,
            };
            return r.give_up(
                "the cached key opens the accounts file",
                &e.to_string(),
                advice,
            );
        }
    };
    r.pass(
        "the cached key opens the accounts file",
        format!("{path}: {} accounts", accounts.len()),
    );
    if accounts.is_empty() {
        r.note("no accounts yet: `mail_unlock add NAME`");
    }

    for a in &accounts {
        let what = format!("{}: log in to {} and count", a.name, a.host);
        match imap::count(a) {
            Ok(c) => r.pass(
                &what,
                format!("{} unread, of {} in INBOX", c.unseen, c.messages),
            ),
            Err(e) => r.fail(&what, "a login and a count", e),
        }
    }
    r.finish()
}

/// One line, `work 3 · home 0`, with `?` for an account that didn't answer
/// (why goes to standard error).
fn brief() -> ExitCode {
    let fail = |why: String| {
        eprintln!("mail_check: {why}");
        ExitCode::from(2)
    };
    let vault = match Vault::open(APP) {
        Ok(v) => v,
        Err(e) => return fail(format!("can't open the vault: {e}")),
    };
    let key = match vault.get(LOCKER) {
        Ok(l) if l.revision == 0 => {
            println!("locked");
            return ExitCode::from(2);
        }
        Ok(l) => match DataKey::from_bytes(l.data.expose_secret()) {
            Some(k) => k,
            None => return fail("the locker holds something other than a key".into()),
        },
        Err(e) => return fail(format!("can't read the locker: {e}")),
    };
    let accounts = match read_accounts() {
        Ok(Some(f)) => match open_with_key(&f, &key) {
            Ok(a) => a,
            Err(e) => return fail(format!("the accounts file: {e}")),
        },
        Ok(None) => return fail("no accounts file: `mail_unlock init`".into()),
        Err(e) => return fail(format!("the accounts file: {e}")),
    };
    let mut parts = Vec::new();
    let mut failed = false;
    for a in &accounts {
        match imap::count(a) {
            Ok(c) => parts.push(format!("{} {}", a.name, c.unseen)),
            Err(e) => {
                eprintln!("mail_check: {}: {e}", a.name);
                parts.push(format!("{} ?", a.name));
                failed = true;
            }
        }
    }
    if parts.is_empty() {
        println!("no accounts");
    } else {
        println!("{}", parts.join(" · "));
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn left(secs: u64) -> String {
    match (secs / 3600, secs % 3600 / 60) {
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m} min"),
    }
}
