# vaultorno

A locker room for disposable secrets, for Linux: a daemon that keeps each
app's API keys and tokens per user, opens them only to that app's genuine,
signed binaries, and never sees them unencrypted. `DESIGN.md` is the
authority; section numbers (§) refer to it.

**Status:** 0.1.0-rc.1, a release candidate: pre-1.0 and not independently
audited. Linux with systemd
only; Windows and macOS are designed, not built (§16). Only disposable data
belongs in it: lockers expire and have no backup or recovery (§1).
`SECURITY.md` says how to report a problem.

**The account that runs your apps must not be able to become root.** If it
can, through sudo, su, polkit or a group like `docker`, so can any malware
running as it, and root reads every vault. See "Your account" below.

**Apps don't use this crate.** They use `vaultorno_client`, which also
works where the daemon isn't installed. This crate is the daemon, the
inspector and the admin commands, in one executable; its library exists
for that executable and its tests, and isn't a stable API.

See the [browser integration roadmap](ROADMAP.md) for the proposed optional extension.

## What's here

| Crate | What |
|---|---|
| `vaultorno_client` | The only API apps use: `Vault::open`, `get`, `put`, `update`, `list`. Encrypts every locker inside the app's process, with a key made of the daemon's half and the user's half (§6), so the daemon only sees ciphertext. Also the `Local` backend, for when no daemon is installed, and `startup`, which an app calls first thing in `main` (§13). Its `verify` feature has the daemon's signature check, for build tools that sign statements. |
| `vaultorno` | One executable, run in modes: `daemon`, `inspect`, `sweep`, and the admin commands `init`, `status`, `check`, `vaults`, `log`, `forget`, `revoke` (§3, §12). Depends on `vaultorno_client` with default features off, so none of the key code is linked into it. |
| `vaultorno_inspect` | Which executable a process runs and which files it maps as code (§7). Depends only on `rustix` and `sha2`. |
| `vaultorno_examples` | Example apps, each a client with its own signing key and vault, and `sign.sh`, which signs statements without Inforno's `xtask`. A workspace of its own, with one package per app. Its `README.md` says what each example does and how to run it. |

`dist/` holds the units, the timer and the `sysusers.d` entry (§14), and
`packaging/` at the workspace root holds the Arch packages.
`cargo xtask build`, in the workspace, builds the release binaries and
signs their statements (§8).

## Tests

```sh
cargo test --release --workspace --all-features
cargo test --release -p vaultorno
```

As root: `tests/hardening.rs`, and
`cargo test --release -p vaultorno --test end_to_end -- --ignored real_init`.

## Installing

The executable must be `/usr/bin/vaultorno`: the units in `dist/` start it
from there and give each mode its privileges (§3, §14). It needs systemd
251 or later (`systemd-creds`, §6) and a kernel with Yama.

### From the crate, on any systemd distribution

The crate ships the units in `dist/`, so its source is all you need:

```sh
curl -L https://crates.io/api/v1/crates/vaultorno/0.1.0-rc.1/download | tar xz
cd vaultorno-0.1.0-rc.1
cargo build --release --locked
sudo install -m 0755 target/release/vaultorno /usr/bin/vaultorno
sudo install -m 0644 dist/vaultorno.conf /usr/lib/sysusers.d/vaultorno.conf
sudo systemd-sysusers
sudo install -m 0644 dist/*.service dist/*.socket dist/*.timer /usr/lib/systemd/system/
sudo vaultorno init
sudo systemctl daemon-reload
sudo systemctl enable --now vaultorno.socket vaultorno_sweep.timer
vaultorno status
```

`init` seals a new master key with `systemd-creds`, in the TPM2 when there
is one, and refuses to replace one that exists. Removing the files leaves
`/var/lib/vaultorno`, so a reinstall finds the vaults; deleting that folder
starts over. Keep it out of backups and snapshots: it carries a
`CACHEDIR.TAG`, and nothing in it can be restored usefully (§14).

### ptrace_scope

The daemon serves a binary only if `kernel.yama.ptrace_scope` is high
enough for its level (§4), and refuses others with `Unavailable`:

- **1:** a program may debug only its own children. Enough for package
  manifests (`watertight`). Stock Arch has 1.
- **2:** only root may attach a debugger. Needed for signed statements
  (`airtight`).
- **3:** can't be lowered again before a reboot, and nothing here needs it.

Debian 13 ships 0, which serves nothing. To set it now and at every boot
(2 here; 1 if you serve only package manifests):

```sh
echo 2 | sudo tee /proc/sys/kernel/yama/ptrace_scope
echo 'kernel.yama.ptrace_scope = 2' | sudo tee /etc/sysctl.d/60-ptrace-scope.conf
```

`vaultorno status` shows the current setting and what it allows. That
file is the only thing vaultorno asks you to put in `/etc`.

### Swap and hibernation

The daemon locks its memory, so its keys are never swapped out. Apps'
memory, and a hibernation image, which holds all of memory, can still reach
the disk. If your swap isn't encrypted, a stolen disk can hold an app's keys
in the clear. Use full-disk encryption, random-key swap (`/etc/crypttab`;
it rules out hibernation), or zram instead of swap on disk. `vaultorno
status` lists each swap area, whether it is encrypted, and whether the
kernel can hibernate.

### Your account

Vaultorno keeps your apps' keys from other programs running as you, but
not from root (§2). So if your account can become root, malware running as
you can too, and then reads every vault:

- **Passwordless sudo** (`NOPASSWD`) needs no one at the keyboard: any
  program can run `sudo -n`.
- **sudo with a password** isn't much better. For some minutes after you
  type it, anything run in that terminal gets root without asking. And
  malware can put a fake `sudo` in your `~/.bashrc`, or show a fake password
  dialog, and take the password as you type it.
- **su, doas and polkit's admin prompts** fall to the same fake prompt,
  even when they ask for another account's password: it's still typed
  inside your session.
- **Some groups are root by another name:** `docker`, `lxd` and
  `incus-admin` (containers that run as root and mount any folder),
  `libvirt` (virtual machines given the machine's disks), and `disk`
  (reading the disks directly).

So on a machine where vaultorno guards anything:

1. Run your apps from an account that is in none of those groups and has
   no sudoers or doas rule.
2. Do admin work from a separate account, in its own session (another
   virtual console, a separate login, or SSH from another machine), never
   with sudo or su from inside your everyday session.

Uninstalling sudo doesn't do this by itself: su, polkit and those groups
remain. Keeping sudo for the admin account is fine.

`vaultorno status`, run as you, checks your account's groups and says
whether one leads to root. It can't see a sudoers rule naming you, nor
whether you type an admin password in your session.

### Your app

Apps use `vaultorno_client`, and each binary carries a statement signed
with the app's key (§5, §8); `vaultorno check <binary>` shows what the
daemon would make of it. `vaultorno_examples` in the repository has
example apps and `sign.sh`, a signing script to copy.

### In Inforno's workspace

From the workspace root, the Arch packages:

```sh
(cd packaging/vaultorno && makepkg -si)
sudo systemctl enable --now vaultorno.socket vaultorno_sweep.timer
(cd packaging/inforno && makepkg -si)
```

`vaultorno`'s install script runs `vaultorno init` once, and skips it if a
master key exists. `inforno` builds Inforno and autorno from source and
installs a package manifest: level `watertight`, vault `pkg_inforno`.
`inforno-bin`, upstream's signed binaries (`airtight`), will need
`ptrace_scope` 2.

By hand, on another distribution, install vaultorno as above, then
Inforno as the `inforno` package does:

```sh
cargo build --release -p inforno -p autorno
sudo install -m 0755 target/release/inforno target/release/autorno /usr/bin/
sudo install -D -m 0644 packaging/inforno/inforno.json \
    /usr/share/vaultorno/manifests/inforno.json
```

A development build of Inforno connects to `/run/vaultorno.sock` too. Sign
it first with `cargo xtask build` (statements valid 7 days; `--key` and
`--days` to change). It opens its own vault, named by the development key,
and needs `ptrace_scope` 2.

## Admin commands

All are modes of the same `vaultorno` (§12). None reads a user's half, so
none can show contents, even as root.

| Command | Root | What it does |
|---|---|---|
| `vaultorno status` | no | Version, constants, reject list, `ptrace_scope` and how to raise it, how the master key is sealed, whether the daemon's memory is locked, swap encryption and hibernation; run as a user, whether their groups lead to root. As root, it also unseals the master key and lists revoked keys and successions. |
| `vaultorno check BINARY` | no | Which statement or manifest a binary would use, its vault, level and lockers, and which check fails. |
| `vaultorno vaults --user U` | yes | A user's vaults and their lockers: size classes, revisions, expiries. |
| `vaultorno log --user U` | yes | A user's log (§11), as printable ASCII only. |
| `vaultorno forget VAULT [--locker L] [--user U]` | yes | Delete one locker, or a whole vault. Best done while the app is closed. |
| `vaultorno revoke KEY` | yes | Refuse statements signed by a key; `--undo` takes it back. |
| `vaultorno sweep` | yes | What the daily timer does: delete expired lockers and stale vaults. |
| `vaultorno init` | yes | Create the state and the sealed master key. Run by the install script. |

Users are given by ID, or by a name in `/etc/passwd`.

## A development daemon

For test clients only: it trusts unsigned statements (vaults
`test_<app>`), binds a socket of its own, and needs an unsealed master key
where systemd would put the sealed one.

```sh
cargo build --release -p vaultorno --features test_identity
D=/tmp/vaultorno_dev
mkdir -p -m 0700 $D/credentials
# 32 random bytes, then the label `unsealed` (§6)
{ head -c 32 /dev/urandom; printf unsealed; } > $D/credentials/master_key
chmod 0600 $D/credentials/master_key
CREDENTIALS_DIRECTORY=$D/credentials target/release/vaultorno daemon \
    --test-identity --in-process-inspector \
    --state-dir $D/state --socket $D/vaultorno.sock
```

- `--in-process-inspector` inspects callers in the daemon itself, running as
  you, instead of through an inspector service. It can therefore inspect
  only your own dumpable processes. A client that calls `startup()` is
  non-dumpable and gets refused.
- Clients connect with `DaemonOptions::socket`. Run them outside cargo,
  e.g. with `env -i`: cargo sets `LD_LIBRARY_PATH`, which the daemon
  refuses (§7.5).
- A release build has no `--test-identity`, `--socket` or
  `--in-process-inspector`, and starts only from its units.

## Not done yet

- Windows (Milestone 7).
- macOS (Milestone 8).
- The `fido2` option (Milestone 9).
- `Vault::reset`.
- A fuzz target for the statement and manifest parsers (§17).
- The release pipeline for `inforno-bin`: the offline release key, and
  statements re-signed monthly and shipped with updates (§8). Until then,
  Inforno is released as source, for the `inforno` package (`watertight`).
- Inforno's password mode, for machines vaultorno can't serve.
