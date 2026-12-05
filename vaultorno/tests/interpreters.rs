//! An interpreter is never an app (design doc §5): every script it runs
//! would share its identity. The daemon refuses one at inspection, before
//! any statement or manifest is looked at, so nothing can vouch for it.

use std::path::PathBuf;

use vaultorno::identity::{
    FakeInspector, Identify, ManifestIdentity, Peer, Refusal, SignedIdentity,
};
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
