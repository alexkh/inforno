//! openrouter_chat: asks a model a question through OpenRouter, with a key
//! it gets from OpenRouter's sign-in page and keeps in its vault
//! (../README.md).
//!
//! The key is disposable: the user can delete it at OpenRouter and sign in
//! again at any time. The locker keeps it for 30 days, and the sign-in page
//! is asked for a key that also expires in 30 days, with a credit limit.
//!
//! This binary never shows the key. But it lends the key's power: any
//! program running as you can run `openrouter_chat ask` and spend credit.
//! The key's credit limit is what bounds that.

mod api;
mod signin;

use std::io::Read;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use checks::{Report, advice, fingerprint, start};
use serde::{Deserialize, Serialize};
use vaultorno_client::time::{Clock, SystemClock, format_rfc3339};
use vaultorno_client::{ExposeSecret, Locker, Vault};
use zeroize::Zeroizing;

use api::{ApiError, HOST, KeyInfo};
use signin::{EXPIRATIONS, Listener, Pkce, Request, auth_url, random_text, valid_limit};

const APP: &str = "openrouter_chat";
const LOCKER: &str = "openrouter_key";
/// The locker's lifetime in sign.sh, and the key expiry asked for.
const LIFETIME_DAYS: u64 = 30;
const DEFAULT_EXPIRATION: &str = "30-days";
/// The credit limit asked for, in US dollars. The user can change it.
const DEFAULT_LIMIT: &str = "5";
const LABEL: &str = "vaultorno openrouter_chat";
const SETTINGS: &str = "https://openrouter.ai/settings/keys";
/// How long sign-in waits for the user to come back from the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
/// The model `ask` uses when neither --model nor this variable says.
const MODEL_VAR: &str = "OPENROUTER_CHAT_MODEL";

const USAGE: &str = "\
usage: openrouter_chat sign-in [--replace] [--limit USD|none] [--expiration WHEN]
       openrouter_chat status
       openrouter_chat ask [--model ID] [QUESTION...]
       openrouter_chat sign-out

sign-in    opens OpenRouter's sign-in page, and keeps the key it returns
           --replace     replace a key already kept
           --limit       the credit limit to prefill (default 5; none for no limit)
           --expiration  the key expiry to prefill (default 30-days): 1-hour,
                         1-day, 7-days, 30-days, 90-days, 180-days, 1-year, never
status     checks the kept key, here and at OpenRouter; spends no credit
ask        asks a model one question, from the arguments or standard input;
           the model is --model or $OPENROUTER_CHAT_MODEL (see openrouter.ai/models)
sign-out   empties the locker; the key itself is deleted at openrouter.ai";

/// What the locker holds: the key, and what the app must know with it.
#[derive(Serialize, Deserialize)]
struct Credential {
    key: Zeroizing<String>,
    /// The host the key may be sent to (vaultorno §13).
    host: String,
    /// When OpenRouter expires the key, in Unix seconds; 0 for never.
    key_expires: u64,
}

impl Credential {
    fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(serde_json::to_vec(self).expect("a credential serializes"))
    }

    fn from_locker(locker: &Locker) -> Result<Credential, String> {
        let c: Credential = serde_json::from_slice(locker.data.expose_secret())
            .map_err(|e| format!("the locker holds something else: {e}"))?;
        if c.host != HOST {
            return Err(format!("the key is for {}, not {HOST}", c.host));
        }
        Ok(c)
    }

    fn expired(&self, now: u64) -> bool {
        self.key_expires != 0 && now >= self.key_expires
    }
}

fn main() -> ExitCode {
    // First thing, while this is the only thread (vaultorno §13).
    if let Err(e) = start() {
        eprintln!("{APP}: {e}");
        return ExitCode::from(2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let outcome = match command.as_str() {
        "sign-in" => sign_in_args(rest).map(|o| sign_in(&o)),
        "status" if rest.is_empty() => Ok(status()),
        "ask" => ask_args(rest).map(|(model, question)| ask(&model, &question)),
        "sign-out" if rest.is_empty() => Ok(sign_out()),
        "-h" | "--help" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(String::new()),
    };
    outcome.unwrap_or_else(|why| {
        if !why.is_empty() {
            eprintln!("{APP}: {why}");
        }
        eprintln!("{USAGE}");
        ExitCode::from(2)
    })
}

struct SignIn {
    replace: bool,
    limit: Option<String>,
    expiration: String,
}

fn sign_in_args(args: &[String]) -> Result<SignIn, String> {
    let mut o = SignIn {
        replace: false,
        limit: Some(DEFAULT_LIMIT.to_owned()),
        expiration: DEFAULT_EXPIRATION.to_owned(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--replace" => o.replace = true,
            "--limit" => match args.next().map(String::as_str) {
                Some("none") => o.limit = None,
                Some(l) if valid_limit(l) => o.limit = Some(l.to_owned()),
                _ => return Err("--limit needs an amount like 5 or 12.50, or none".into()),
            },
            "--expiration" => match args.next() {
                Some(e) if EXPIRATIONS.contains(&e.as_str()) => o.expiration = e.clone(),
                _ => {
                    return Err(format!(
                        "--expiration needs one of {}",
                        EXPIRATIONS.join(", ")
                    ));
                }
            },
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(o)
}

fn ask_args(args: &[String]) -> Result<(String, Zeroizing<String>), String> {
    let mut model = std::env::var(MODEL_VAR).ok().filter(|m| !m.is_empty());
    let mut words = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--model" => model = Some(args.next().ok_or("--model needs a model id")?.clone()),
            _ => words.push(arg.as_str()),
        }
    }
    let model = model.ok_or(format!(
        "which model? Give --model ID or set {MODEL_VAR}; ids are at https://openrouter.ai/models"
    ))?;
    let question = if words.is_empty() {
        let mut text = Zeroizing::new(String::new());
        std::io::stdin()
            .take(1 << 20)
            .read_to_string(&mut text)
            .map_err(|e| format!("couldn't read the question from standard input: {e}"))?;
        text
    } else {
        Zeroizing::new(words.join(" "))
    };
    if question.trim().is_empty() {
        return Err("no question".into());
    }
    Ok((model, question))
}

fn sign_in(o: &SignIn) -> ExitCode {
    let clock = SystemClock;
    let mut r = Report::start(
        "openrouter_chat sign-in",
        "signs in at OpenRouter and keeps the key in its vault",
    );
    r.check_environment(APP);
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
    if r.check_locker(&lockers, LOCKER, true)
        .is_none_or(|l| !l.write)
    {
        return r.finish();
    }

    // Before anything is created at OpenRouter: is a key kept already?
    let current = match vault.get(LOCKER) {
        Ok(l) => l,
        Err(e) => return r.stop("read the locker", &e),
    };
    if current.revision != 0 && !o.replace {
        return r.give_up(
            "the locker is empty",
            "a key is kept already",
            Some("`openrouter_chat status` checks it; `sign-in --replace` replaces it."),
        );
    }
    r.pass(
        "the locker is empty, or --replace was given",
        if current.revision == 0 {
            "empty"
        } else {
            "a key is kept: it will be replaced"
        },
    );

    // The local address the sign-in page sends the user back to.
    let listener = match Listener::bind() {
        Ok(l) => l,
        Err(e) => {
            return r.give_up("listen on localhost", &format!("error: {e}"), None);
        }
    };
    r.pass(
        "listen on localhost for the sign-in page's reply",
        listener.addresses(),
    );

    let (pkce, state) = match (Pkce::new(), random_text()) {
        (Ok(p), Ok(s)) => (p, s),
        (Err(e), _) | (_, Err(e)) => {
            return r.give_up("make the PKCE verifier", &format!("error: {e}"), None);
        }
    };
    let url = auth_url(&Request {
        port: listener.port,
        challenge: &pkce.challenge,
        state: &state,
        label: LABEL,
        limit: o.limit.as_deref(),
        expiration: &o.expiration,
    });
    let lasting = match o.expiration.as_str() {
        "never" => "never expires".to_owned(),
        e => format!("expires after {}", e.replace('-', " ")),
    };
    println!("\n  Sign in at OpenRouter. The page prefills a key that {lasting},");
    match &o.limit {
        Some(l) => println!("  with a credit limit of ${l}. You can change both there."),
        None => println!("  with no credit limit. You can change both there."),
    }
    println!("\n  {url}\n");
    match open_browser(&url) {
        Ok(()) => println!("  (asked your browser to open it; if it didn't, open it yourself)\n"),
        Err(e) => println!("  (couldn't start a browser: {e}; open the address yourself)\n"),
    }
    println!(
        "  waiting up to {} minutes…\n",
        SIGN_IN_TIMEOUT.as_secs() / 60
    );

    let code = match listener.wait(&state, SIGN_IN_TIMEOUT) {
        Ok(c) => c,
        Err(why) => return r.give_up("OpenRouter sends you back with a code", &why, None),
    };
    r.pass(
        "OpenRouter sends you back with a code",
        "with this sign-in's state, so it answers this request",
    );

    // From here on a key exists at OpenRouter: say so if anything fails.
    let orphan = format!(
        "A key labelled \"{LABEL}\" may now exist at OpenRouter without being kept here: \
         delete it at {SETTINGS}."
    );
    let key = match api::exchange_code(&code, &pkce.verifier) {
        Ok(k) => k,
        Err(e) => {
            return r.give_up("trade the code for a key", &e.to_string(), Some(&orphan));
        }
    };
    r.pass(
        "trade the code for a key",
        format!(
            "a key of {} characters, sha256 {}…",
            key.len(),
            fingerprint(key.as_bytes())
        ),
    );
    let info = match api::key_info(HOST, &key) {
        Ok(i) => i,
        Err(e) => {
            return r.give_up(
                "OpenRouter accepts the new key",
                &e.to_string(),
                Some(&orphan),
            );
        }
    };
    let key_expires = match expiry(&info) {
        Ok(t) => t,
        Err(why) => return r.give_up("OpenRouter accepts the new key", &why, Some(&orphan)),
    };
    r.pass(
        "OpenRouter accepts the new key",
        describe_key(&info, key_expires),
    );
    if info.limit.is_none() {
        r.note(format!(
            "no credit limit: any program running as you can run `openrouter_chat ask` \
             and spend without bound. Set one at {SETTINGS}."
        ));
    }

    // Keep it. Compare-and-swap: if another run signed in meanwhile, this
    // write is refused rather than losing that run's key.
    let credential = Credential {
        key,
        host: HOST.to_owned(),
        key_expires,
    };
    let before = clock.now();
    let stored = match vault.put(LOCKER, &credential.to_bytes(), current.revision) {
        Ok(s) => s,
        Err(e) => {
            let mut why = advice(&e).unwrap_or_default();
            why.push_str(if why.is_empty() { "" } else { "\n" });
            why.push_str(&orphan);
            return r.give_up(
                "keep the key in the locker",
                &format!("error: {e}"),
                Some(&why),
            );
        }
    };
    let lifetime = LIFETIME_DAYS * 86_400;
    r.check(
        stored.revision != 0
            && (before + lifetime..=clock.now() + lifetime).contains(&stored.expires),
        "keep the key in the locker, for 30 days",
        format!("expiry {}", format_rfc3339(before + lifetime)),
        format!(
            "revision {:016x}, expiry {}",
            stored.revision,
            when(stored.expires)
        ),
    );
    note_expiries(&r, key_expires, stored.expires);
    if current.revision != 0 {
        r.note(format!(
            "the key kept before still works at OpenRouter: delete it at {SETTINGS}"
        ));
    }

    match vault
        .get(LOCKER)
        .map(|l| (Credential::from_locker(&l), l.revision))
    {
        Ok((Ok(back), revision)) => r.check(
            revision == stored.revision && back.key.as_str() == credential.key.as_str(),
            "read it back: the same key, for openrouter.ai",
            format!("sha256 {}…", fingerprint(credential.key.as_bytes())),
            format!(
                "sha256 {}…, for {}",
                fingerprint(back.key.as_bytes()),
                back.host
            ),
        ),
        Ok((Err(why), _)) => r.check(false, "read it back", "the key, for openrouter.ai", why),
        Err(e) => return r.stop("read it back", &e),
    };
    r.finish()
}

fn status() -> ExitCode {
    let now = SystemClock.now();
    let mut r = Report::start(
        "openrouter_chat status",
        "checks the kept key, here and at OpenRouter, without spending credit",
    );
    r.check_environment(APP);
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
    if r.check_locker(&lockers, LOCKER, true).is_none() {
        return r.finish();
    }
    let locker = match vault.get(LOCKER) {
        Ok(l) if l.revision == 0 => {
            return r.give_up(
                "a key is kept",
                "the locker is empty: never signed in, signed out, or its 30 days ran out",
                Some("`openrouter_chat sign-in` gets a new key."),
            );
        }
        Ok(l) => l,
        Err(e) => return r.stop("read the locker", &e),
    };
    let days_left = locker.expires.saturating_sub(now) / 86_400;
    r.pass(
        "a key is kept",
        format!(
            "revision {:016x}; the locker empties itself {}",
            locker.revision,
            when(locker.expires)
        ),
    );
    if locker.expires != 0 && days_left < 3 {
        r.note(format!("{days_left} days left: sign in again soon"));
    }
    let credential = match Credential::from_locker(&locker) {
        Ok(c) => c,
        Err(why) => {
            return r.give_up(
                "it is a key for openrouter.ai",
                &why,
                Some("`sign-in --replace`"),
            );
        }
    };
    r.pass(
        "it is a key for openrouter.ai",
        format!("sha256 {}…", fingerprint(credential.key.as_bytes())),
    );
    r.check(
        !credential.expired(now),
        "it hasn't expired at OpenRouter",
        "an expiry after now",
        format!("expiry {}", when(credential.key_expires)),
    );
    match api::key_info(&credential.host, &credential.key) {
        Ok(info) => {
            let expires = expiry(&info).unwrap_or(credential.key_expires);
            r.pass("OpenRouter accepts it", describe_key(&info, expires));
            if expires != credential.key_expires {
                r.note(format!(
                    "its expiry changed at OpenRouter since sign-in: now {}",
                    when(expires)
                ));
            }
            if info.limit.is_none() {
                r.note(format!(
                    "no credit limit: any program running as you can run `openrouter_chat \
                     ask` and spend without bound. Set one at {SETTINGS}."
                ));
            }
            note_expiries(&r, expires, locker.expires);
        }
        Err(ApiError::Status(401, m)) => r.fail(
            "OpenRouter accepts it",
            "the key's details",
            format!("401 {m}: the key was deleted or expired; `sign-in --replace`"),
        ),
        Err(e) => r.fail("OpenRouter accepts it", "the key's details", e),
    }
    r.finish()
}

fn ask(model: &str, question: &str) -> ExitCode {
    let fail = |what: &str, why: &dyn std::fmt::Display, hint: Option<String>| {
        eprintln!("{APP}: {what}: {why}");
        if let Some(h) = hint {
            eprintln!("{h}");
        }
        ExitCode::from(2)
    };
    let vault = match Vault::open(APP) {
        Ok(v) => v,
        Err(e) => return fail("can't open the vault", &e, advice(&e)),
    };
    let locker = match vault.get(LOCKER) {
        Ok(l) if l.revision == 0 => {
            return fail(
                "not signed in",
                &"no key is kept",
                Some("`openrouter_chat sign-in` gets one.".into()),
            );
        }
        Ok(l) => l,
        Err(e) => return fail("can't read the key", &e, advice(&e)),
    };
    let credential = match Credential::from_locker(&locker) {
        Ok(c) => c,
        Err(why) => return fail("can't use the kept key", &why, None),
    };
    if credential.expired(SystemClock.now()) {
        // A dead key is no use to keep: empty the locker.
        let _ = vault.put(LOCKER, &[], locker.revision);
        return fail(
            "signed out",
            &format!(
                "the key expired at OpenRouter {}",
                when(credential.key_expires)
            ),
            Some("`openrouter_chat sign-in` gets a new one.".into()),
        );
    }
    match api::ask(&credential.host, &credential.key, model, question) {
        Ok(reply) => {
            println!("{}", reply.text.trim_end());
            eprintln!(
                "({}, {} tokens in, {} out)",
                if reply.model.is_empty() {
                    model
                } else {
                    &reply.model
                },
                reply.tokens_in,
                reply.tokens_out
            );
            ExitCode::SUCCESS
        }
        Err(ApiError::Status(401, m)) => {
            eprintln!("{APP}: OpenRouter refused the key: {m}");
            eprintln!("It was deleted or expired: `openrouter_chat sign-in --replace`.");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("{APP}: {e}");
            ExitCode::from(1)
        }
    }
}

fn sign_out() -> ExitCode {
    let mut r = Report::start("openrouter_chat sign-out", "empties its locker");
    r.check_environment(APP);
    let vault = match Vault::open(APP) {
        Ok(v) => v,
        Err(e) => return r.stop("open the vault", &e),
    };
    r.pass("open the vault", vault.describe());
    // list() gives the revision without opening the locker, so this works
    // even when its contents can't be read.
    let locker = match vault.list() {
        Ok(l) => l.into_iter().find(|i| i.name == LOCKER),
        Err(e) => return r.stop("list the lockers", &e),
    };
    let Some(locker) = locker else {
        r.fail(
            "the statement lists the locker `openrouter_key`",
            LOCKER,
            "it doesn't",
        );
        return r.finish();
    };
    if locker.revision == 0 {
        r.pass("empty the locker", "it was empty already");
        return r.finish();
    }
    match vault.put(LOCKER, &[], locker.revision) {
        Ok(_) => r.pass("empty the locker", "the key is gone from this machine"),
        Err(e) => return r.stop("empty the locker", &e),
    }
    r.note(format!(
        "the key still works at OpenRouter until it expires: delete \"{LABEL}\" at {SETTINGS}"
    ));
    r.finish()
}

/// Opens `url` in the user's browser. The address holds nothing secret.
fn open_browser(url: &str) -> std::io::Result<()> {
    // By absolute path, so nothing earlier in PATH stands in for it. It
    // keeps the environment: it needs the display to reach the browser.
    Command::new("/usr/bin/xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

/// The key's expiry at OpenRouter, in Unix seconds; 0 for never.
fn expiry(info: &KeyInfo) -> Result<u64, String> {
    match &info.expires_at {
        None => Ok(0),
        Some(s) => parse_utc(s).ok_or_else(|| format!("an expiry it can't read: {s:?}")),
    }
}

fn describe_key(info: &KeyInfo, expires: u64) -> String {
    let limit = match (info.limit, info.limit_remaining) {
        (Some(l), Some(r)) => format!("limit ${l:.2}, ${r:.2} left"),
        (Some(l), None) => format!("limit ${l:.2}"),
        (None, _) => "no credit limit".to_owned(),
    };
    format!(
        "\"{}\": {limit}, ${:.2} used, expires {}",
        info.label,
        info.usage,
        when(expires)
    )
}

/// Notes on how the key's expiry at OpenRouter compares with the locker's.
fn note_expiries(r: &Report, key: u64, locker: u64) {
    if locker == 0 {
        return;
    }
    if key == 0 || key > locker + 86_400 {
        r.note(format!(
            "the key works at OpenRouter until {}, after this locker empties itself \
             ({}). Delete it at {SETTINGS} then, or sign in again before.",
            when(key),
            when(locker)
        ));
    } else if key + 86_400 < locker {
        r.note(format!(
            "the key expires at OpenRouter {}, before the locker does; after that \
             openrouter_chat empties the locker and asks you to sign in again",
            when(key)
        ));
    }
}

fn when(t: u64) -> String {
    if t == 0 {
        "never".to_owned()
    } else {
        format_rfc3339(t)
    }
}

/// Reads an ISO 8601 UTC time such as `2027-12-31T23:59:59Z`, with or
/// without fractions of a second, `Z` or `+00:00`.
fn parse_utc(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &frac[digits..];
    }
    if rest != "Z" && rest != "+00:00" {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<u64> {
        let t = &s[r];
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    if h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // Days since 1970-01-01, from the civil date (H. Hinnant's algorithm).
    let (y, mo, d) = (y as i64, mo as i64, d as i64);
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days)
        .ok()
        .map(|days| days * 86_400 + h * 3600 + mi * 60 + se)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_openrouters_times() {
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc("2027-12-31T23:59:59Z"), Some(1_830_297_599));
        assert_eq!(parse_utc("2027-12-31T23:59:59.123Z"), Some(1_830_297_599));
        assert_eq!(parse_utc("2027-12-31T23:59:59+00:00"), Some(1_830_297_599));
        assert_eq!(parse_utc("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        for bad in [
            "2027-12-31",
            "2027-12-31T23:59:59",
            "2027-12-31T23:59:59+01:00",
            "2027-13-01T00:00:00Z",
            "2027-12-31T24:00:00Z",
            "2027-12-31T23:59:59.Z",
            "1969-12-31T23:59:59Z",
            "",
        ] {
            assert_eq!(parse_utc(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_credential_names_its_host() {
        let c = Credential {
            key: Zeroizing::new("sk-or-v1-test".into()),
            host: HOST.into(),
            key_expires: 0,
        };
        let locker = Locker {
            data: c.to_bytes().to_vec().into_boxed_slice().into(),
            revision: 1,
            expires: 0,
        };
        assert_eq!(
            Credential::from_locker(&locker).unwrap().key.as_str(),
            "sk-or-v1-test"
        );
        let elsewhere = br#"{"key":"k","host":"evil.example","key_expires":0}"#;
        let locker = Locker {
            data: elsewhere.to_vec().into_boxed_slice().into(),
            revision: 1,
            expires: 0,
        };
        // No Debug on Credential, so a key can never be printed by accident.
        assert!(
            Credential::from_locker(&locker)
                .err()
                .unwrap()
                .contains("evil.example")
        );
    }

    #[test]
    fn a_key_expires_at_its_time() {
        let c = |t| Credential {
            key: Zeroizing::new(String::new()),
            host: HOST.into(),
            key_expires: t,
        };
        assert!(!c(0).expired(u64::MAX));
        assert!(!c(100).expired(99));
        assert!(c(100).expired(100));
    }

    #[test]
    fn reads_its_arguments() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let o = sign_in_args(&s(&[])).unwrap();
        assert_eq!(
            (o.replace, o.limit.as_deref(), o.expiration.as_str()),
            (false, Some("5"), "30-days")
        );
        let o = sign_in_args(&s(&[
            "--replace",
            "--limit",
            "none",
            "--expiration",
            "7-days",
        ]))
        .unwrap();
        assert_eq!(
            (o.replace, o.limit, o.expiration.as_str()),
            (true, None, "7-days")
        );
        assert!(sign_in_args(&s(&["--limit", "0"])).is_err());
        assert!(sign_in_args(&s(&["--expiration", "2-days"])).is_err());
        let (model, q) = ask_args(&s(&["--model", "m/x", "what", "is", "2+2?"])).unwrap();
        assert_eq!((model.as_str(), q.as_str()), ("m/x", "what is 2+2?"));
    }
}
