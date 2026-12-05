# vaultorno_client

The API apps use to keep disposable secrets, such as API keys and tokens,
in [vaultorno](../vaultorno/README.md): a locker room where each app gets a
row of lockers for each user, and only that app's genuine binaries can open
them.

Every locker is encrypted inside the app's own process, with a key made of
two halves: one from the vaultorno daemon, one from a private file in the
user's home folder. The daemon only ever stores and serves ciphertext.
Where no daemon is installed, the same API falls back to per-user sealing
by the operating system.

**Status:** 0.1, pre-1.0 and not independently audited. The design is in
vaultorno's `DESIGN.md`; section numbers (§) below refer to it.

**Only disposable data belongs in a locker** (§1): data you could issue
again, like an API key. Lockers expire, are bound to one machine, and have
no backup, export or recovery.

## Use

```rust
use vaultorno_client::startup::{Startup, startup};
use vaultorno_client::{ExposeSecret, Vault};

fn main() -> Result<(), vaultorno_client::Error> {
    // First thing in main, while this is the only thread.
    startup(&Startup {
        non_dumpable: true,
        pin_vulkan: false,
        remove_network_env: true,
        remove_env: &[],
    })?;

    // The daemon if it's installed, otherwise per-user OS sealing.
    let vault = Vault::open("myapp")?;
    println!("{}", vault.describe());

    let saved = vault.get("api_key")?; // empty until filled: revision 0
    if saved.revision == 0 {
        // Compare-and-swap: 0 fills an empty locker.
        vault.put("api_key", b"sk-...", 0)?;
    } else {
        let key: &[u8] = saved.data.expose_secret();
        let _ = key;
    }
    // Read, edit and write, retried if another process wrote meanwhile.
    vault.update("api_key", |old| Ok(old.to_vec()))?;
    Ok(())
}
```

`startup` records the environment the daemon checks, keeps proxy and
certificate variables away from your HTTP stack, and makes the process
non-dumpable (§13). Call it before anything starts a thread. Run release
builds directly, not through `cargo run`: cargo sets `LD_LIBRARY_PATH`,
which the daemon refuses (§7).

`describe()` says which backend you got and which checks your binary
passed. Show it in your app's security report, and treat
`Error::Unavailable` as final for the run: only an administrator can fix
it (§9, §13). On `Error::VaultChanged`, open the vault again and retry:
the vault was deleted or emptied while you held it open (the daily sweep
removes one with no filled locker for 90 days), and nothing was written.

## Backends

| Backend | When | Protects lockers from |
|---|---|---|
| Daemon | Linux, when `/run/vaultorno.sock` exists | other users, and other programs running as the same user |
| Local | Linux without the daemon (`systemd-creds --user`, systemd 256 or later); Windows (DPAPI) | other users only |

macOS has no sealer yet: a vault opens there, but writing a locker fails
with `Error::Sealer` (§16).

## Statements: how the daemon knows your binary

The daemon opens a vault only for a binary that carries a **statement**
signed with your app's key (§5, §8): a small JSON file naming the
executable's SHA-256, the lockers it may read or write, and until when the
statement is valid (at most 180 days). It sits next to the executable as
`<binary>_statement.json`, with `<binary>_statement.json.sig` from
`ssh-keygen -Y sign -n vaultorno/statement`. The signing key *is* the app:
another key opens another, empty vault.

**Scripts can't be apps.** The daemon identifies the executable, and for a
script that's the interpreter (`python3`, `node`, `bash`), which every
script shares; it refuses interpreters outright. Likewise, don't sign an
app that runs code from places the user can write to, such as plugins or
scripts in the home folder: the statement would vouch for code nobody
signed (`DESIGN.md` §5).

A statement names one exact executable, so every build needs signing
again. vaultorno's examples have `sign.sh`, a short script to copy; a Rust
workspace can sign from its build tool, as Inforno's `xtask` does.
Binaries installed by a distribution's package manager can use a
root-owned package manifest instead of a statement (§5).

## Features

| Feature | Default | What it adds |
|---|---|---|
| `seal` | yes | the `Vault` API, the envelope encryption and both backends. Without it, only the protocol and statement types remain, which is how the daemon uses this crate. |
| `verify` | no | `signature`: SSHSIG verification of statements and the key fingerprints that name vaults. For build tools that sign statements and want to check each signature with the daemon's own code. |
| `testing` | no | the shared backend test suite and its fakes (`FakeSealer`, `FakeClock`). For tests only; not covered by semver. |

## Requirements

Rust 1.95 or later. MIT licensed.
