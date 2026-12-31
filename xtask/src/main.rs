//! `cargo xtask`: build tasks for the Inforno workspace.
//!
//! `cargo xtask build` builds the release binaries, then writes a signed
//! vaultorno statement next to each (vaultorno design doc §5, §8):
//! `<binary>_statement.json`, naming the executable's SHA-256 and the
//! lockers it may use, and `<binary>_statement.json.sig`, made by
//! `ssh-keygen -Y sign` with namespace `vaultorno/statement`. Every
//! signature is checked with the daemon's own code before anything is
//! written. `cargo xtask sign` does the same for binaries already built.
//!
//! Build and sign out of reach of your other programs (§8): a binary
//! swapped after it was hashed only gets a mismatch, but one swapped before
//! gets a signed statement of its own.
//!
//! `cargo xtask package-site` packages the Inforno Web build into a ZIP;
//! `inforno_web/build.sh` runs it.

#![forbid(unsafe_code)]

mod site;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use sha2::{Digest, Sha256};
use vaultorno_client::signature::{
    KeyFingerprint, STATEMENT_NAMESPACE, parse_key_line, verify_signature,
};
use vaultorno_client::names::{is_interpreter, is_valid_name};
use vaultorno_client::protocol::{Access, LockerGrant, MAX_STATEMENT_DAYS, Statement};
use vaultorno_client::time::{Clock, DAY, SystemClock, format_date, format_rfc3339};

/// The app every statement is for.
const APP: &str = "inforno";

/// One locker in a statement: name, access, and for writers the lifetime in
/// days (default 30; fractions allowed, 0 for never).
type LockerSpec = (&'static str, Access, Option<f64>);

/// What the binaries of each workspace member may do with Inforno's lockers
/// (§15), keyed by the member's folder; the package name comes from
/// `cargo metadata`.
const MEMBERS: &[(&str, &[LockerSpec])] = &[
    (
        "inforno_gui",
        &[
            ("api_keys", Access::Write, Some(90.0)),
            // Access codes and recovery keys of Folios. No limit unless the user sets one.
            ("folio_unlock", Access::Write, Some(0.0)),
        ],
    ),
    ("autorno", &[("api_keys", Access::Read, None)]),
];

/// Development statements live 7 days (§8).
const DEFAULT_DAYS: u64 = 7;
/// Statements are dated a minute back, so a clock slightly behind accepts them.
const BACKDATE_SECS: u64 = 60;
/// The development signing key, under the home folder (§8).
const DEFAULT_KEY: &str = ".ssh/vaultorno_sign_sk";

const USAGE: &str = "\
usage: cargo xtask <task> [options]

tasks:
  build   build the release binaries, then sign their statements
  sign    sign the statements of release binaries already built
  check   check the build for what must not be in it (an http image
          loader, OpenSSL); build and sign run it first
  package-site
          package inforno_web/target/site into inforno_web/target/inforno-site.zip

options:
  --key PATH   key for ssh-keygen -Y sign (default ~/.ssh/vaultorno_sign_sk)
  --days N     how long the statements are valid (default 7, at most 180)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("build") => parse(&args[1..]).and_then(|o| run(&o, true)),
        Some("sign") => parse(&args[1..]).and_then(|o| run(&o, false)),
        Some("check") => match &args[1..] {
            [] => check(&workspace_root()),
            [other, ..] => Err(format!("check takes no options, not {other:?}")),
        },
        Some("package-site") => match &args[1..] {
            [] => site::package(&workspace_root()),
            [other, ..] => Err(format!("package-site takes no options, not {other:?}")),
        },
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Options {
    key: PathBuf,
    days: u64,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut key = None;
    let mut days = DEFAULT_DAYS;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--key" => key = Some(PathBuf::from(it.next().ok_or("--key needs a path")?)),
            "--days" => {
                days = it
                    .next()
                    .and_then(|d| d.parse::<u64>().ok())
                    .filter(|d| (1..=MAX_STATEMENT_DAYS).contains(d))
                    .ok_or_else(|| format!("--days needs a number from 1 to {MAX_STATEMENT_DAYS}"))?;
            }
            other => return Err(format!("unknown option {other:?}\n\n{USAGE}")),
        }
    }
    let key = match key {
        Some(k) => k,
        None => std::env::home_dir()
            .ok_or("no home folder; pass --key")?
            .join(DEFAULT_KEY),
    };
    Ok(Options { key, days })
}

fn run(opts: &Options, build: bool) -> Result<(), String> {
    if !opts.key.is_file() {
        return Err(format!(
            "no signing key at {}; pass --key, or make the development key (§8) with\n  \
             ssh-keygen -t ed25519-sk -O application=ssh:vaultorno_signing -f ~/.ssh/vaultorno_sign_sk",
            opts.key.display()
        ));
    }
    let expected = expected_signer(&opts.key)?;
    let root = workspace_root();
    let (target_dir, packages) = metadata(&root)?;
    // Everything is checked before anything is built.
    let mut members = Vec::with_capacity(MEMBERS.len());
    for (dir, lockers) in MEMBERS {
        let package = packages
            .get(Path::new(dir))
            .ok_or_else(|| format!("the workspace has no member in {dir}/"))?;
        if package.bins.is_empty() {
            return Err(format!("{} builds no binary", package.manifest.display()));
        }
        if let Some(bad) = package.bins.iter().find(|b| !is_valid_name(b)) {
            return Err(format!(
                "binary {bad:?} of package {} isn't a vaultorno name ([a-z0-9_]{{1,32}}), \
                 so no statement can name it; rename it in {}, e.g.\n\n\
                 [[bin]]\nname = \"{}\"\npath = \"src/main.rs\"",
                package.name,
                package.manifest.display(),
                bad.replace('-', "_")
            ));
        }
        if let Some(bad) = package.bins.iter().find(|b| is_interpreter(b)) {
            return Err(format!(
                "binary {bad:?} of package {} has an interpreter's name, which vaultorno \
                 refuses as an app (§5); rename it in {}",
                package.name,
                package.manifest.display()
            ));
        }
        members.push((package, *lockers));
    }
    // Before building, and before signing what's built: nothing a message
    // renders may reach the network.
    let names: Vec<&str> = members.iter().map(|(p, _)| p.name.as_str()).collect();
    check_no_fetch(&root, &names)?;
    if build {
        let mut cmd = cargo(&root);
        cmd.args(["build", "--release"]);
        for (package, _) in &members {
            cmd.args(["--package", package.name.as_str()]);
        }
        let status = cmd.status().map_err(|e| format!("can't run cargo: {e}"))?;
        if !status.success() {
            return Err("cargo build failed".into());
        }
    }
    let release = target_dir.join("release");
    let work = target_dir.join("xtask");
    fs::create_dir_all(&work).map_err(|e| format!("can't create {}: {e}", work.display()))?;

    let now = SystemClock.now();
    let mut signer = None;
    for (package, lockers) in &members {
        for bin in &package.bins {
            signer = Some(sign_binary(opts, &release, &work, bin, lockers, expected, now)?);
        }
    }
    if let Some(fp) = signer {
        println!(
            "\nsigned by {fp}, valid until {} ({} days)\n\
             vault {}, unless a succession carries an older key's\n\
             user's half: ~/.local/share/vaultorno/{APP}_{}/user_half",
            format_date(now - BACKDATE_SECS + opts.days * DAY),
            opts.days,
            fp.hex(),
            fp.key_id()
        );
    }
    Ok(())
}

/// Crate features that would let rendered text reach the network, as
/// (crate, feature): egui_extras' http loader downloads any image a message
/// names, and egui_commonmark's "fetch" turns that loader on.
const FORBIDDEN_FEATURES: &[(&str, &str)] = &[("egui_extras", "http"), ("egui_commonmark", "fetch")];

/// Crates that must not be in the build at all, each with why. `native-tls`
/// is reqwest 0.12's "default-tls", which ollama-rs's default features turn
/// on: OpenRouter's requests would then trust the system's OpenSSL store
/// and `SSL_CERT_FILE` instead of the roots compiled in (vaultorno §15).
const FORBIDDEN_CRATES: &[(&str, &str)] = &[
    ("ehttp", "it downloads any image a message names"),
    ("native-tls", "requests would go through the system's OpenSSL"),
    ("openssl-sys", "it links the system's OpenSSL"),
];

/// `cargo xtask check`: what `build` and `sign` check first, for the
/// workspace members they build.
fn check(root: &Path) -> Result<(), String> {
    let (_, packages) = metadata(root)?;
    let names = MEMBERS
        .iter()
        .map(|(dir, _)| {
            packages
                .get(Path::new(dir))
                .map(|p| p.name.as_str())
                .ok_or_else(|| format!("the workspace has no member in {dir}/"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    check_no_fetch(root, &names)?;
    check_no_fetch(&root.join("inforno_web"), &["inforno_web"])
}

/// Fails if an http image loader or OpenSSL is in the build of `packages`,
/// for any target: a forbidden feature turned on, or a forbidden crate
/// pulled in.
/// Cargo merges features across the whole dependency tree, so any crate can
/// bring them back; the error shows the tree, and with it which crate did.
fn check_no_fetch(root: &Path, packages: &[&str]) -> Result<(), String> {
    for (krate, feature) in FORBIDDEN_FEATURES {
        let marker = format!("{krate} feature \"{feature}\"");
        if let Some(tree) = cargo_tree(root, packages, &["-e", "features", "-i", krate])?
            && tree.contains(&marker)
        {
            return Err(format!("{krate}'s \"{feature}\" is back in the build:\n{tree}"));
        }
    }
    for (krate, why) in FORBIDDEN_CRATES {
        if let Some(tree) = cargo_tree(root, packages, &["-i", krate])? {
            return Err(format!("{krate} is back in the build, and {why}:\n{tree}"));
        }
    }
    println!("OK: no http image loader or OpenSSL in the build of {}", packages.join(", "));
    Ok(())
}

/// `cargo tree --target all` for `packages` with `args`, or None when the
/// crate asked about with `-i` isn't in the tree at all. Any other failure
/// is an error, so a check that can't run never passes.
fn cargo_tree(root: &Path, packages: &[&str], args: &[&str]) -> Result<Option<String>, String> {
    let mut cmd = cargo(root);
    cmd.args(["tree", "--target", "all"]);
    for package in packages {
        cmd.args(["--package", package]);
    }
    let out = cmd
        .args(args)
        .output()
        .map_err(|e| format!("can't run cargo tree: {e}"))?;
    if out.status.success() {
        return Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("did not match any packages") {
        Ok(None)
    } else {
        Err(format!("cargo tree failed:\n{stderr}"))
    }
}

/// Hashes `release/<bin>`, signs a statement for it, checks the signature as
/// the daemon would, and only then writes both files next to the binary.
fn sign_binary(
    opts: &Options,
    release: &Path,
    work: &Path,
    bin: &str,
    lockers: &[LockerSpec],
    expected: Option<KeyFingerprint>,
    now: u64,
) -> Result<KeyFingerprint, String> {
    if !is_valid_name(bin) {
        return Err(format!(
            "binary {bin:?} isn't a vaultorno name ([a-z0-9_]{{1,32}}), so no statement \
             can name it; set its [[bin]] name"
        ));
    }
    let exe = release.join(bin);
    let sha256 = sha256_of(&exe)?;
    let text = statement_text(bin, &sha256, lockers, now, opts.days)?;

    // ssh-keygen writes `<file>.sig`, and asks before replacing one.
    let name = format!("{bin}_statement.json");
    let sig_name = format!("{name}.sig");
    let draft = work.join(&name);
    let draft_sig = work.join(&sig_name);
    remove_if_exists(&draft_sig)?;
    fs::write(&draft, &text).map_err(|e| format!("can't write {}: {e}", draft.display()))?;
    println!(
        "signing {bin} ({}…); touch the security key when it blinks",
        &sha256[..16]
    );
    let status = Command::new("ssh-keygen")
        .args(["-Y", "sign", "-n", STATEMENT_NAMESPACE, "-f"])
        .arg(&opts.key)
        .arg(&draft)
        .status()
        .map_err(|e| format!("can't run ssh-keygen: {e}"))?;
    if !status.success() {
        return Err(format!("ssh-keygen couldn't sign {}", draft.display()));
    }
    let signature = fs::read_to_string(&draft_sig)
        .map_err(|e| format!("can't read {}: {e}", draft_sig.display()))?;

    // The daemon's own check, over the exact bytes, before anything is published.
    let by = verify_signature(STATEMENT_NAMESPACE, text.as_bytes(), &signature)
        .map_err(|e| format!("{bin}: the new signature doesn't verify: {e}"))?;
    if expected.is_some_and(|want| want != by.fingerprint) {
        return Err(format!(
            "{bin}: signed by {}, not by the key in {}.pub",
            by.fingerprint,
            opts.key.display()
        ));
    }
    if sha256_of(&exe)? != sha256 {
        return Err(format!(
            "{} changed while it was being signed; nothing written",
            exe.display()
        ));
    }
    write_atomic(release, &name, text.as_bytes())?;
    write_atomic(release, &sig_name, signature.as_bytes())?;
    let grants: Vec<String> = lockers
        .iter()
        .map(|(locker, access, _)| match access {
            Access::Read => format!("{locker}:read"),
            Access::Write => format!("{locker}:write"),
        })
        .collect();
    println!(
        "  wrote {}, for {}",
        release.join(&name).display(),
        grants.join(", ")
    );
    Ok(by.fingerprint)
}

/// The statement's exact text (§5), refused here if the daemon would refuse it.
fn statement_text(
    bin: &str,
    sha256: &str,
    lockers: &[LockerSpec],
    now: u64,
    days: u64,
) -> Result<String, String> {
    let issued = now - BACKDATE_SECS;
    let statement = Statement {
        format: 1,
        app: APP.into(),
        binary: bin.into(),
        sha256: sha256.into(),
        issued: format_rfc3339(issued),
        expires: format_rfc3339(issued + days * DAY),
        reject_env: Vec::new(),
        lockers: lockers
            .iter()
            .map(|(name, access, lifetime)| {
                (
                    (*name).to_owned(),
                    LockerGrant {
                        access: *access,
                        lifetime_days: *lifetime,
                    },
                )
            })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&statement).map_err(|e| e.to_string())?;
    text.push('\n');
    Statement::parse(&text)
        .and_then(|s| s.check(now))
        .map_err(|e| format!("{bin}: {e}"))?;
    Ok(text)
}

/// The key `ssh-keygen` should sign with, from `<key>.pub` if it's there.
fn expected_signer(key: &Path) -> Result<Option<KeyFingerprint>, String> {
    let mut path = key.as_os_str().to_owned();
    path.push(".pub");
    let path = PathBuf::from(path);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .ok_or_else(|| format!("{} is empty", path.display()))?;
    parse_key_line(line)
        .map(|k| Some(KeyFingerprint::of(&k)))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// A workspace package, as `cargo metadata` describes it.
struct Package {
    name: String,
    /// Its `Cargo.toml`.
    manifest: PathBuf,
    /// Its binaries that build without extra features.
    bins: Vec<String>,
}

/// The target folder, and the workspace's packages keyed by their folder
/// relative to the workspace root, from `cargo metadata`.
fn metadata(root: &Path) -> Result<(PathBuf, BTreeMap<PathBuf, Package>), String> {
    let out = cargo(root)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("can't run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err("cargo metadata failed".into());
    }
    let meta: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let target = meta["target_directory"]
        .as_str()
        .ok_or("cargo metadata gave no target_directory")?;
    let workspace = meta["workspace_root"]
        .as_str()
        .map(PathBuf::from)
        .ok_or("cargo metadata gave no workspace_root")?;
    let mut packages = BTreeMap::new();
    for package in meta["packages"].as_array().into_iter().flatten() {
        let (Some(name), Some(manifest)) = (
            package["name"].as_str(),
            package["manifest_path"].as_str(),
        ) else {
            continue;
        };
        let manifest = PathBuf::from(manifest);
        let Some(dir) = manifest
            .parent()
            .and_then(|d| d.strip_prefix(&workspace).ok())
            .map(Path::to_path_buf)
        else {
            continue;
        };
        let bins = package["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["kind"].as_array().is_some_and(|k| k.iter().any(|k| k == "bin")))
            .filter(|t| {
                t["required-features"]
                    .as_array()
                    .is_none_or(|f| f.is_empty())
            })
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        packages.insert(
            dir,
            Package {
                name: name.to_owned(),
                manifest,
                bins,
            },
        );
    }
    Ok((PathBuf::from(target), packages))
}

fn cargo(root: &Path) -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(root);
    cmd
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is inside the workspace")
        .to_path_buf()
}

fn sha256_of(path: &Path) -> Result<String, String> {
    let fail = |e: io::Error| format!("can't read {}: {e}", path.display());
    let mut file = File::open(path).map_err(fail)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(fail)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("can't remove {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Temp file, then rename, so a reader never sees half a file.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, bytes)
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|e| format!("can't write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_792_108_800; // 2026-10-16

    #[test]
    fn statements_pass_the_daemons_checks() {
        let sha = "ab".repeat(32);
        for (_, lockers) in MEMBERS {
            let text = statement_text("inforno_gui", &sha, lockers, NOW, DEFAULT_DAYS).unwrap();
            assert!(text.ends_with('\n'));
            let checked = Statement::parse(&text).unwrap().check(NOW).unwrap();
            assert_eq!(checked.app, APP);
            assert_eq!(checked.sha256, sha);
            assert_eq!(checked.expires - checked.issued, DEFAULT_DAYS * DAY);
            assert_eq!(checked.lockers.len(), lockers.len());
        }
        let longest = statement_text("x", &sha, MEMBERS[0].1, NOW, MAX_STATEMENT_DAYS);
        assert!(longest.is_ok());
        let too_long = statement_text("x", &sha, MEMBERS[0].1, NOW, MAX_STATEMENT_DAYS + 1);
        assert!(too_long.is_err());
    }

    #[test]
    fn writers_get_their_lifetime() {
        let text = statement_text("inforno_gui", &"0".repeat(64), MEMBERS[0].1, NOW, 7).unwrap();
        let checked = Statement::parse(&text).unwrap().check(NOW).unwrap();
        assert!(checked.lockers["api_keys"].write);
        assert_eq!(checked.lockers["api_keys"].lifetime_secs, 90 * DAY);
        assert!(checked.lockers["folio_unlock"].write);
        assert_eq!(checked.lockers["folio_unlock"].lifetime_secs, 0, "never expires");
    }

    /// Saved access codes and recovery keys of Folios are Inforno's alone.
    #[test]
    fn autorno_opens_no_encrypted_folios() {
        for (dir, lockers) in MEMBERS {
            let named = lockers.iter().any(|(name, ..)| *name == "folio_unlock");
            assert_eq!(named, *dir == "inforno_gui", "{dir}");
        }
    }

    /// The source package's manifest grants what the statements grant
    /// (vaultorno §5, §15). It lists each member's binary in `/usr/bin`,
    /// with the same lockers and lifetimes.
    #[test]
    fn the_package_manifest_matches_the_statements() {
        use vaultorno_client::protocol::{DEFAULT_LIFETIME_DAYS, Manifest, lifetime_secs};

        let path = workspace_root().join("packaging/inforno/inforno.json");
        let text =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let manifest = Manifest::parse(&text).unwrap().check().unwrap();
        assert_eq!(manifest.app, APP);
        assert_eq!(manifest.binaries.len(), MEMBERS.len());
        for (dir, lockers) in MEMBERS {
            // inforno_gui's package builds the binary `inforno`.
            let bin = if *dir == "inforno_gui" { "inforno" } else { *dir };
            let listed = &manifest.binaries[bin];
            assert_eq!(listed.path, format!("/usr/bin/{bin}"));
            assert_eq!(listed.lockers.len(), lockers.len(), "{bin}");
            for (name, access, days) in *lockers {
                let grant = listed.lockers[*name];
                assert_eq!(grant.write, *access == Access::Write, "{bin}: {name}");
                if grant.write {
                    let days = days.unwrap_or(f64::from(DEFAULT_LIFETIME_DAYS));
                    assert_eq!(Some(grant.lifetime_secs), lifetime_secs(days), "{bin}: {name}");
                }
            }
        }
    }
}
