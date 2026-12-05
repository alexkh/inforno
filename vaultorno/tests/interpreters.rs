//! An interpreter is never an app (design doc §5): every script it runs
//! would share its identity, so nothing can vouch for one. When the caller
//! brings an app's signed statement, the refusal names that app's vault, so
//! the attempt is counted there and the app warns its user (§10, §15).

use std::path::PathBuf;

use ssh_key::private::Ed25519Keypair;
use ssh_key::{HashAlg, LineEnding, PrivateKey, SshSig};
use vaultorno::identity::{
    FakeInspector, Identify, ManifestIdentity, Peer, Refusal, SignedIdentity,
};
use vaultorno::signing::{KeyFingerprint, STATEMENT_NAMESPACE};
use vaultorno_client::time::{Clock, DAY, SystemClock, format_rfc3339};
use vaultorno_inspect::Inspected;

const UID: u32 = 1000;

fn inspected(exe: &str) -> Inspected {
    Inspected {
        pid: 4321,
        uid: UID,
        exe_path: PathBuf::from(exe),
        dev: 1,
        ino: 2,
        sha256: [0; 32],
        code: Vec::new(),
    }
}

fn statement(now: u64) -> String {
    serde_json::json!({
        "format": 1,
        "app": "demo",
        "binary": "demo",
        "sha256": "0".repeat(64),
        "issued": format_rfc3339(now - 60),
        "expires": format_rfc3339(now + 7 * DAY),
        "lockers": { "api_keys": { "access": "write" } },
    })
    .to_string()
}

/// Both identities the daemon can run with, inspecting `exe`: manifests
/// with the test fallback, and statements on top of them.
fn identities(exe: &str, state: &std::path::Path) -> Vec<Box<dyn Identify>> {
    let manifests = || {
        let fake = FakeInspector::new();
        fake.set_default(inspected(exe));
        ManifestIdentity::new(fake, true).without_manifests()
    };
    vec![
        Box::new(manifests()),
        Box::new(SignedIdentity::new(manifests(), state)),
    ]
}

fn identify(ident: &dyn Identify) -> Result<String, Refusal> {
    let now = SystemClock.now();
    let peer = Peer::without_pidfd(UID, Some(4321));
    ident
        .identify(&peer, Some(&statement(now)), None, None, now)
        .map(|i| i.vault)
}

#[test]
fn an_app_passes_and_interpreters_are_refused() {
    let state = tempfile::tempdir().unwrap();
    // A control: the same checks let an ordinary app through.
    for ident in identities("/opt/demo/demo", state.path()) {
        assert_eq!(identify(ident.as_ref()).unwrap(), "test_demo");
    }
    for exe in [
        "/usr/bin/python3.12",
        "/usr/bin/bash",
        "/usr/bin/node",
        "/usr/lib/jvm/java-21/bin/java",
        "/usr/lib64/ld-linux-x86-64.so.2",
    ] {
        for ident in identities(exe, state.path()) {
            let refusal = identify(ident.as_ref()).unwrap_err();
            assert!(
                refusal.message.contains("is an interpreter"),
                "{exe}: {}",
                refusal.message
            );
        }
    }
}

/// The likeliest thief: a script sending an app's statement, copied from
/// next to the app, with its valid signature. Refused, and counted against
/// the app's own vault.
#[test]
fn a_script_with_an_apps_copied_statement_is_refused_against_that_vault() {
    let state = tempfile::tempdir().unwrap();
    let now = SystemClock.now();
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[9; 32]));
    let text = statement(now);
    let signature = SshSig::sign(&key, STATEMENT_NAMESPACE, HashAlg::Sha512, text.as_bytes())
        .unwrap()
        .to_pem(LineEnding::LF)
        .unwrap();
    let apps_vault = KeyFingerprint::of(key.public_key()).hex();

    let fake = FakeInspector::new();
    fake.set_default(inspected("/usr/bin/python3.13"));
    let ident = SignedIdentity::new(
        ManifestIdentity::new(fake, true).without_manifests(),
        state.path(),
    );
    let peer = Peer::without_pidfd(UID, Some(4321));
    let refusal = ident
        .identify(&peer, Some(&text), Some(&signature), None, now)
        .unwrap_err();
    assert!(refusal.message.contains("is an interpreter"), "{}", refusal.message);
    assert_eq!(refusal.vault.as_deref(), Some(apps_vault.as_str()));
}
