//! mail_unlock: keeps the accounts file and caches its key (../README.md).
//!
//! The accounts file is the lasting secret: your mail passwords, encrypted
//! under a passphrase only you know, with its own recovery (the file and
//! the passphrase). It lives outside vaultorno. What goes into the vault is
//! only the file's data key, for 12 hours, so that `mail_check` can read
//! the file meanwhile without asking.
//!
//! Every command that changes the file, or shows what's in it, asks for the
//! passphrase. Only reading the accounts to log in, which mail_check does
//! and which shows nothing, uses the cached key.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::process::ExitCode;

use checks::{Report, fingerprint, start};
use mail_check::store::{Account, KDF, Opened, StoreError};
use mail_check::{APP, LIFETIME_SECS, LOCKER, accounts_file, imap, read_accounts, write_accounts};
use vaultorno_client::time::{Clock, SystemClock, format_rfc3339};
use vaultorno_client::{ExposeSecret, Vault};
use zeroize::Zeroizing;

const USAGE: &str = "\
usage: mail_unlock [unlock]          ask your passphrase and cache the key for 12 hours
       mail_unlock lock              forget the cached key now
       mail_unlock init              make a new, empty accounts file
       mail_unlock add NAME [--no-test]
                                     add an account (tested by logging in first)
       mail_unlock remove NAME       remove an account
       mail_unlock list              show the accounts, without their passwords
       mail_unlock passphrase        change the passphrase";

fn main() -> ExitCode {
    // First thing, while this is the only thread (vaultorno §13).
    if let Err(e) = start() {
        eprintln!("mail_unlock: {e}");
        return ExitCode::from(2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["unlock"] => unlock(),
        ["lock"] => lock(),
        ["init"] => init(),
        ["add", name] => add(name, true),
        ["add", name, "--no-test"] | ["add", "--no-test", name] => add(name, false),
        ["remove", name] => remove(name),
        ["list"] => list(),
        ["passphrase"] => change_passphrase(),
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

/// The checks the vault commands start with: the environment, the vault,
/// and the locker, for writing.
fn begin(title: &str, what: &str) -> Result<(Report, Vault), ExitCode> {
    let mut r = Report::start(title, what);
    r.check_environment("mail_unlock");
    let vault = match Vault::open(APP) {
        Ok(v) => v,
        Err(e) => return Err(r.stop("open the vault", &e)),
    };
    r.pass("open the vault", vault.describe());
    r.note_vault(&vault);
    let lockers = match vault.list() {
        Ok(l) => l,
        Err(e) => return Err(r.stop("list the lockers", &e)),
    };
    if r.check_locker(&lockers, LOCKER, true)
        .is_none_or(|l| !l.write)
    {
        return Err(r.finish());
    }
    Ok((r, vault))
}

fn unlock() -> ExitCode {
    let (mut r, vault) = match begin(
        "mail_unlock",
        "opens the accounts file with your passphrase, and caches its key for 12 hours",
    ) {
        Ok(rv) => rv,
        Err(code) => return code,
    };
    let file = match read_file(&mut r) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let passphrase = match ask_passphrase("Passphrase: ") {
        Ok(p) => p,
        Err(why) => return r.give_up("read your passphrase", &why, None),
    };
    let opened = match Opened::with_passphrase(&file, &passphrase) {
        Ok(o) => o,
        Err(e) => return r.give_up("your passphrase opens it", &e.to_string(), advice(&e)),
    };
    r.pass(
        "your passphrase opens it",
        describe_accounts(&opened.accounts),
    );
    if let Err(code) = cache(&mut r, &vault, &opened) {
        return code;
    }
    r.finish()
}

/// Caches `opened`'s data key for 12 hours, starting now.
fn cache(r: &mut Report, vault: &Vault, opened: &Opened) -> Result<(), ExitCode> {
    let clock = SystemClock;
    // A write never extends a locker's lifetime: the 12 hours count from
    // its first fill. So to start them again, empty it, then fill it.
    let current = match vault.list() {
        Ok(l) => l
            .into_iter()
            .find(|i| i.name == LOCKER)
            .map_or(0, |i| i.revision),
        Err(e) => return Err(r.stop("read the locker", &e)),
    };
    if current != 0
        && let Err(e) = vault.put(LOCKER, &[], current)
    {
        return Err(r.stop("empty the key cached before", &e));
    }
    let before = clock.now();
    let stored = match vault.put(LOCKER, opened.key.as_bytes(), 0) {
        Ok(s) => s,
        Err(e) => return Err(r.stop("cache the key", &e)),
    };
    let after = clock.now();
    r.check(
        stored.revision != 0
            && (before + LIFETIME_SECS..=after + LIFETIME_SECS).contains(&stored.expires),
        "cache the file's key, for 12 hours",
        format!("expiry {}", format_rfc3339(before + LIFETIME_SECS)),
        format!(
            "revision {:016x}, expiry {}",
            stored.revision,
            when(stored.expires)
        ),
    );
    if current != 0 {
        r.note(
            "emptied the key cached before first, so the 12 hours start again: \
             a write never extends a locker's lifetime",
        );
    }
    match vault.get(LOCKER) {
        Ok(l) => {
            let back = l.data.expose_secret();
            r.check(
                back == opened.key.as_bytes(),
                "read it back",
                format!("sha256 {}…", fingerprint(opened.key.as_bytes())),
                format!("sha256 {}…", fingerprint(back)),
            );
        }
        Err(e) => return Err(r.stop("read it back", &e)),
    }
    r.note(format!(
        "mail_check can log in until {}; `mail_unlock lock` ends that sooner",
        when(stored.expires)
    ));
    Ok(())
}

fn lock() -> ExitCode {
    let (mut r, vault) = match begin("mail_unlock lock", "forgets the cached key") {
        Ok(rv) => rv,
        Err(code) => return code,
    };
    let current = match vault.list() {
        Ok(l) => l
            .into_iter()
            .find(|i| i.name == LOCKER)
            .map_or(0, |i| i.revision),
        Err(e) => return r.stop("read the locker", &e),
    };
    if current == 0 {
        r.pass("empty the locker", "it was empty already");
        return r.finish();
    }
    match vault.put(LOCKER, &[], current) {
        Ok(_) => r.pass(
            "empty the locker",
            "mail_check can't read the accounts until you unlock again",
        ),
        Err(e) => return r.stop("empty the locker", &e),
    }
    r.finish()
}

fn init() -> ExitCode {
    let (mut r, vault) = match begin(
        "mail_unlock init",
        "makes a new, empty accounts file, and caches its key",
    ) {
        Ok(rv) => rv,
        Err(code) => return code,
    };
    let path = match accounts_file() {
        Ok(p) => p,
        Err(e) => return r.stop("find the accounts file's place", &e),
    };
    match read_accounts() {
        Ok(None) => r.pass("there is no accounts file yet", path.display()),
        Ok(Some(_)) => {
            return r.give_up(
                "there is no accounts file yet",
                &format!("{} exists", path.display()),
                Some(
                    "`mail_unlock passphrase` changes its passphrase. To start over, \
                     delete the file: its accounts are lost.",
                ),
            );
        }
        Err(e) => return r.give_up("read the accounts file", &e.to_string(), None),
    }
    let passphrase = match new_passphrase() {
        Ok(p) => p,
        Err(why) => return r.give_up("choose a passphrase", &why, None),
    };
    r.pass(
        "choose a passphrase",
        format!("{} characters", passphrase.chars().count()),
    );
    if passphrase.chars().count() < 12 {
        r.note(
            "a short passphrase: once the file is copied off this machine, the \
             passphrase is all that protects it",
        );
    }
    let opened = match Opened::create(&passphrase) {
        Ok(o) => o,
        Err(e) => return r.give_up("make the file", &e.to_string(), None),
    };
    match opened
        .to_file()
        .map_err(|e| e.to_string())
        .and_then(|b| write_accounts(&b).map_err(|e| e.to_string()))
    {
        Ok(p) => r.pass(
            "write the accounts file",
            format!(
                "{}, readable only by you; Argon2id with {} MiB and {} passes",
                p.display(),
                KDF.memory_kib / 1024,
                KDF.passes
            ),
        ),
        Err(why) => return r.give_up("write the accounts file", &why, None),
    }
    if let Err(code) = cache(&mut r, &vault, &opened) {
        return code;
    }
    r.note("now add an account: `mail_unlock add NAME`");
    r.finish()
}

fn add(name: &str, test: bool) -> ExitCode {
    let mut r = Report::start(
        "mail_unlock add",
        "adds an account to the accounts file, after logging in with it",
    );
    if !valid_name(name) {
        return r.give_up(
            "a usable name",
            &format!("{name:?}"),
            Some("1 to 32 letters, digits, `-` or `_`, e.g. work"),
        );
    }
    let mut opened = match open_with_passphrase(&mut r) {
        Ok(o) => o,
        Err(code) => return code,
    };
    if opened.accounts.iter().any(|a| a.name == name) {
        return r.give_up(
            "the name is free",
            &format!("there is an account {name} already"),
            Some("`mail_unlock remove` it first"),
        );
    }
    let account = match ask_account(name) {
        Ok(a) => a,
        Err(why) => return r.give_up("read the account's details", &why, None),
    };
    r.pass(
        "read the account's details",
        format!("{} at {}:{}", account.user, account.host, account.port),
    );
    if account.port == 143 {
        r.note(
            "port 143 is usually plain IMAP, upgraded with STARTTLS. This client \
             speaks TLS from the first byte only, as on port 993.",
        );
    }
    if test {
        match imap::count(&account) {
            Ok(c) => r.pass(
                &format!("log in to {} over TLS", account.host),
                format!("{} unread of {} in INBOX", c.unseen, c.messages),
            ),
            Err(e) => {
                return r.give_up(
                    &format!("log in to {} over TLS", account.host),
                    &e.to_string(),
                    Some("Nothing was saved. `--no-test` saves an account without trying it."),
                );
            }
        }
    }
    opened.accounts.push(account);
    save(&mut r, &opened, &format!("save the account `{name}`"));
    r.finish()
}

fn remove(name: &str) -> ExitCode {
    let mut r = Report::start("mail_unlock remove", "removes an account");
    let mut opened = match open_with_passphrase(&mut r) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let before = opened.accounts.len();
    opened.accounts.retain(|a| a.name != name);
    if opened.accounts.len() == before {
        let names: Vec<&str> = opened.accounts.iter().map(|a| a.name.as_str()).collect();
        return r.give_up(
            "find the account",
            &format!("no account {name:?}; there are {names:?}"),
            None,
        );
    }
    save(&mut r, &opened, &format!("remove the account `{name}`"));
    r.finish()
}

fn list() -> ExitCode {
    let mut r = Report::start(
        "mail_unlock list",
        "shows the accounts, without their passwords",
    );
    let opened = match open_with_passphrase(&mut r) {
        Ok(o) => o,
        Err(code) => return code,
    };
    println!();
    for a in &opened.accounts {
        println!("  {:<12} {}:{}, as {}", a.name, a.host, a.port, a.user);
    }
    if opened.accounts.is_empty() {
        println!("  (none: `mail_unlock add NAME`)");
    }
    r.finish()
}

fn change_passphrase() -> ExitCode {
    let mut r = Report::start(
        "mail_unlock passphrase",
        "wraps the file's key under a new passphrase",
    );
    let mut opened = match open_with_passphrase(&mut r) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let passphrase = match new_passphrase() {
        Ok(p) => p,
        Err(why) => return r.give_up("choose a new passphrase", &why, None),
    };
    r.pass(
        "choose a new passphrase",
        format!("{} characters", passphrase.chars().count()),
    );
    if let Err(e) = opened.change_passphrase(&passphrase) {
        return r.give_up("wrap the key", &e.to_string(), None);
    }
    save(&mut r, &opened, "save the file under the new passphrase");
    r.note("the data key didn't change, so a key cached now still works");
    r.finish()
}

/// Checks the file exists, and reads it.
fn read_file(r: &mut Report) -> Result<Vec<u8>, ExitCode> {
    let path = accounts_file()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    match read_accounts() {
        Ok(Some(f)) => {
            r.pass(
                "the accounts file exists",
                format!("{path}, {} bytes", f.len()),
            );
            Ok(f)
        }
        Ok(None) => Err(r.give_up(
            "the accounts file exists",
            &format!("there is no {path}"),
            Some("`mail_unlock init` makes one."),
        )),
        Err(e) => Err(r.give_up("read the accounts file", &e.to_string(), None)),
    }
}

/// Reads the file and opens it with a passphrase asked for now.
fn open_with_passphrase(r: &mut Report) -> Result<Opened, ExitCode> {
    let file = read_file(r)?;
    let passphrase = ask_passphrase("Passphrase: ")
        .map_err(|why| r.give_up("read your passphrase", &why, None))?;
    match Opened::with_passphrase(&file, &passphrase) {
        Ok(o) => {
            r.pass("your passphrase opens it", describe_accounts(&o.accounts));
            Ok(o)
        }
        Err(e) => Err(r.give_up("your passphrase opens it", &e.to_string(), advice(&e))),
    }
}

fn save(r: &mut Report, opened: &Opened, what: &str) {
    match opened
        .to_file()
        .map_err(|e| e.to_string())
        .and_then(|b| write_accounts(&b).map_err(|e| e.to_string()))
    {
        Ok(p) => r.pass(what, p.display()),
        Err(why) => r.fail(what, "the file written", why),
    }
}

fn advice(e: &StoreError) -> Option<&'static str> {
    match e {
        StoreError::WrongPassphrase => Some("Try again; nothing was changed."),
        StoreError::Damaged | StoreError::NotOurs => Some(
            "The file was changed or cut short since mail_unlock wrote it. Restore it \
             from a backup, or delete it and start over with `mail_unlock init`.",
        ),
        _ => None,
    }
}

fn describe_accounts(accounts: &[Account]) -> String {
    let names: Vec<&str> = accounts.iter().map(|a| a.name.as_str()).collect();
    match names.len() {
        0 => "no accounts yet".to_owned(),
        1 => format!("1 account: {}", names[0]),
        n => format!("{n} accounts: {}", names.join(", ")),
    }
}

fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Reads a passphrase from the terminal, without echo.
fn ask_passphrase(prompt: &str) -> Result<Zeroizing<String>, String> {
    rpassword::prompt_password(prompt)
        .map(Zeroizing::new)
        .map_err(|e| format!("can't read it from the terminal: {e}"))
}

fn new_passphrase() -> Result<Zeroizing<String>, String> {
    let first = ask_passphrase("New passphrase: ")?;
    if first.is_empty() {
        return Err("an empty passphrase".into());
    }
    let again = ask_passphrase("The same again: ")?;
    if *first != *again {
        return Err("the two didn't match; nothing was changed".into());
    }
    Ok(first)
}

/// Asks for an account's server, user name and password.
fn ask_account(name: &str) -> Result<Account, String> {
    let host = ask_line("IMAP server (e.g. imap.example.com): ")?;
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '/' || c == ':') {
        return Err(format!("{host:?} isn't a host name"));
    }
    let port = ask_line("Port [993, TLS]: ")?;
    let port = if port.is_empty() {
        993
    } else {
        port.parse().map_err(|_| format!("{port:?} isn't a port"))?
    };
    let user = ask_line("User name: ")?;
    if user.is_empty() {
        return Err("an empty user name".into());
    }
    let password = ask_passphrase("Password (often an app password): ")?;
    Ok(Account {
        name: name.to_owned(),
        host: host.to_ascii_lowercase(),
        port,
        user,
        password,
    })
}

/// Asks for one line on the terminal, where the passwords are asked too,
/// so the two never read past each other's answers. Byte by byte, so
/// nothing after the line is consumed.
fn ask_line(prompt: &str) -> Result<String, String> {
    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|e| format!("can't open the terminal: {e}"))?;
    tty.write_all(prompt.as_bytes())
        .and_then(|()| tty.flush())
        .map_err(|e| e.to_string())?;
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match tty.read(&mut byte) {
            Ok(0) => return Err("the terminal closed".into()),
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) if line.len() < 1024 => line.push(byte[0]),
            Ok(_) => return Err("a line too long".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    String::from_utf8(line)
        .map(|s| s.trim().to_owned())
        .map_err(|_| "not UTF-8".to_owned())
}

fn when(t: u64) -> String {
    if t == 0 {
        "never".to_owned()
    } else {
        format_rfc3339(t)
    }
}
