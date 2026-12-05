# vaultorno examples

Example apps that keep a secret in vaultorno. Each one is a client of
vaultorno and nothing more: a separate app, signed with its own key, with a
vault of its own. `vaultorno/DESIGN.md` is the authority; section numbers (§)
refer to it.

| Example | What it keeps | Status |
|---|---|---|
| `hello_vault` | 32 random bytes it makes itself, for 9 seconds | built |
| `openrouter_chat` | an OpenRouter API key, from OpenRouter's sign-in page, for 30 days | built |
| `mail_unlock`, `mail_check` | the key to a passphrase-encrypted file of mail accounts, for 12 hours | built |
| `pi_provision`, `pi_upload` | an upload token on an unattended device, for good | designed, not built |

Linux only for now: the signing script is a shell script, and there is no
vaultorno daemon for Windows or macOS yet (Milestones 7 and 8).

## Layout

The examples are a Cargo workspace of their own, apart from Inforno's, so
their dependencies stay out of Inforno's `Cargo.lock`. Each app is one
package, and its `Cargo.toml` lists only what that app needs:

| Package | Binaries | Depends on, besides `vaultorno_client` |
|---|---|---|
| `checks` | none: a library | `sha2` |
| `hello_vault` | `hello_vault` | `checks`, `getrandom`, `zeroize` |
| `openrouter_chat` | `openrouter_chat` | `checks`, `ureq` (HTTPS), `serde`, `serde_json`, `base64`, `sha2`, `getrandom`, `zeroize` |
| `mail_check` | `mail_unlock`, `mail_check` | `checks`, `argon2`, `chacha20poly1305`, `rustls` and `webpki-roots` (TLS), `rpassword`, `serde`, `serde_json`, `getrandom`, `zeroize` |

`checks` is the examples' feedback: the numbered checks, and the advice when
something fails. An app doesn't need it; leave it out if you copy an example.
Versions are set once, under `[workspace.dependencies]` in
`vaultorno_examples/Cargo.toml`.

`attack_demos/` is apart from the workspace: four Python scripts that play
malware running as the user, trying to steal an API key from a dotfile, from
the system's own stores, and from vaultorno. Its `README.md` says how to run
them, for a talk or to see the threat model from the other side.

## The rule every example follows

**The program that vaultorno identified must use the secret itself.**

Vaultorno checks which binary is asking before it opens a locker. That check
is worth something only if the binary then keeps the secret to itself. A
program that hands its secret to whoever runs it makes the check worthless:
any program running as you could run it and take the secret.

So there are three kinds of program:

- **Hands out the secret:** breaks the rule. The classic case is a git
  credential helper, which by git's design prints the token to whoever runs
  it. Docker credential helpers, AWS `credential_process`, askpass programs
  and any `with-secret -- command` wrapper are the same. None of the
  examples is one, and vaultorno is the wrong tool for them.
- **Lends the secret's power:** allowed, but say so. `openrouter_chat` never
  shows its key, but any program running as you can run it and spend your
  credit. Only a spend limit at the provider bounds that.
- **Uses the secret for one fixed job:** what vaultorno is for. `mail_check`
  uses the passwords it reads only to log in, each to the server stored with
  it, and prints only how much mail is unread.

## What vaultorno is not for

- **Anything you'd mind losing.** Lockers expire, are bound to one machine,
  and have no backup, export or recovery (§1). Not a password database,
  recovery phrases, 2FA seeds or wallet keys. Keep lasting secrets in a
  store with its own recovery, and at most a cached unlock in a locker (the
  cached unlock example).
- **Handing secrets to other programs** (the first kind above).
- **Signing or other crypto done for you.** The daemon never holds a key it
  could use (Appendix A).
- **Sharing or syncing:** team secrets, CI runners, a second machine.
- **Permissions finer than one locker:** no roles, delegation or approvals.

## Before you start

You need:

- **Linux and `ssh-keygen`,** which signs the statements.
- **vaultorno installed,** for per-app protection (`vaultorno/README.md`).
  Without it, the examples still run, on the `Local` backend: your lockers
  are sealed against other users, but any program running as you can open
  them. Each example says which backend it got.
- **`kernel.yama.ptrace_scope` 2** for signed builds, whose level is
  `airtight`. Stock Arch has 1, which serves only package builds
  (`watertight`), such as the device uploader. Below the level's minimum the
  daemon refuses with `Unavailable` (§9), and the example says what to
  change. Raise it until the next reboot with
  `echo 2 | sudo tee /proc/sys/kernel/yama/ptrace_scope`.

### Build and sign

From `vaultorno_examples/`:

```sh
cargo build --release
./sign.sh
```

In the Inforno workspace, `make examples` does the same from its root, and
runs the examples' tests first. A statement names the SHA-256 of one
executable, so **every build needs signing again**. Statements are valid
for 7 days; `./sign.sh --days 30` (or `make examples SIGN_ARGS="--days 30"`)
signs for longer, at most 180.

The first time, `sign.sh` makes one signing key per app in
`~/.ssh/vaultorno_examples/`. If vaultorno is installed, it then runs
`vaultorno check` on each binary, which prints the vault, level and lockers
the daemon will give it, or which check fails.

### Run

Run the binaries directly, for example `target/release/hello_vault`. Not
through `cargo run`: cargo sets `LD_LIBRARY_PATH`, which makes a process load
code from elsewhere, so the daemon refuses it (§7.5).

### What the output means

Each example runs a list of numbered checks. Each check says what it found,
or, when it fails, what it expected and what it got. Notes under a check
add something worth knowing without changing the outcome. The run ends
with a count.

| Exit code | Meaning |
|---|---|
| 0 | every check passed |
| 1 | a check failed; the others ran |
| 2 | the example couldn't go on; it says why, and usually what to do |

No example prints a locker's contents. Where it must show which contents it
read, it shows the first 8 hex digits of their SHA-256.

## hello_vault

The client API in one run: open a vault, fill a locker, read it back,
rewrite it, see a stale write refused, and watch the locker expire.

- **Its secret:** 32 random bytes it makes itself. Worth nothing, so losing
  them costs nothing.
- **Its statement:** one locker, `demo`, for writing, with
  `lifetime_days: 0.0001`. That is 8.64 seconds, rounded up to 9 (§6).
- **Its level:** `airtight` through the daemon, since it's a signed build.
  Without a daemon, the `Local` backend.

```sh
target/release/hello_vault           # the daemon if installed, else Local
target/release/hello_vault --local   # Local, even where the daemon is installed
```

It takes about 10 seconds, most of it waiting for the expiry.

### Its checks

| # | Check | What it shows |
|---|---|---|
| 1 | no variable the daemon refuses is set | `LD_*`, `VK_*` and the other code-loading variables (§7.5) |
| 2 | open the vault | which backend and level it got (`Vault::describe`) |
| 3 | the statement lists `demo`, for writing | `Vault::list` shows only the lockers a statement names |
| 4 | fill `demo` | the first write sets the expiry: now plus the lifetime |
| 5 | read `demo` back | the same contents, revision and expiry |
| 6 | rewrite `demo` | a new revision, but the same expiry: writes never extend it |
| 7 | a write expecting the old revision is refused | writes are compare-and-swap: `Conflict` |
| 8 | the refused write changed nothing | |
| 9 | `update()` appends a byte | read, edit and write, retried on a conflict |
| 10 | `list()` shows a size class | 33 bytes are stored as 1024: the daemon learns only a size class |
| 11 | after its expiry, `demo` reads as empty | an expired locker is emptied when next read, and by the daily sweep |

Check 2 also notes:

- the vault's name, which is the signing key's fingerprint (§6);
- how many times other programs were refused this vault since it was last
  opened (`Vault::refused`);
- a statement that expires within two days.

If an earlier run stopped before `demo` expired, check 3 empties it first
and says so.

### A run without the daemon

```
hello_vault: opens its vault, writes and reads one locker, and watches it expire

  1. ok    no variable the daemon refuses is set
          LD_*, VK_* and the rest are unset
  2. ok    open the vault
          local <sealer>, no per-app protection
          note: no daemon is installed, so this is the Local backend: any
          program running as you can open these lockers. Install vaultorno for
          per-app protection.
  3. ok    the statement lists the locker `demo`, for writing
          demo, write
  4. ok    fill `demo`: a new revision, expiring in 9 seconds
          revision c49876ae0bd1ef23, expiry 2026-11-29T22:06:10Z
  …
 10. ok    list() shows the revision, a size class and the expiry
          revision b7220ec801126933, size class 1024 bytes, expiry 2026-11-29T22:06:10Z
     …  waiting 10 seconds for `demo` to expire
 11. ok    after its expiry, `demo` reads as empty
          0 bytes, revision 0000000000000000

all 11 checks passed
```

`<sealer>` names the OS sealer the `Local` backend uses on that machine.
Through the daemon, check 2 instead says what the daemon checked, e.g.
`vaultorno; checks passed: airtight (signed build); statement until
2026-12-06; the daemon sees only ciphertext`.

### When it stops

| Check 2 says | Why | What to do |
|---|---|---|
| `no valid statement` | the binary was rebuilt, or never signed, or its statement expired | `./sign.sh` (or `make examples`) |
| `not allowed: … LD_LIBRARY_PATH …` | started through `cargo run` | run `target/release/hello_vault` |
| `not allowed: …` | another check about the binary failed | `vaultorno check target/release/hello_vault`, and `sudo vaultorno log --user $USER` |
| `unavailable on this machine: …` | `ptrace_scope` is below 2 | raise it (above), or try `--local` |
| `i/o error: …` | the socket exists but the daemon didn't answer | `systemctl status vaultorno.socket vaultorno.service` |

### What it leaves behind

- **Through the daemon:** an empty vault, which the daily sweep deletes after
  90 days without a filled locker, and your half of its key in
  `~/.local/share/vaultorno/hello_vault_<key id>/user_half`.
  `sudo vaultorno vaults --user $USER` lists the vault.
- **With `Local`:** the folder `~/.local/share/vaultorno/local_hello_vault/`.
- **Either way:** the signing key in `~/.ssh/vaultorno_examples/hello_vault`.
  Deleting it gives the next build a new, empty vault.

## mail_unlock and mail_check

The cached-unlock pattern: the lasting secret lives outside vaultorno, and
the vault caches only what opens it, for a few hours.

Here the lasting secret is your mail passwords, in an *accounts file*
encrypted under a passphrase only you know. `mail_unlock` asks for the
passphrase and caches the file's key in the vault for 12 hours. Meanwhile
`mail_check`, run from a status bar or a timer, opens the file with the
cached key, logs in to each account, and prints how many messages are
unread. It never asks for anything.

- **Its secret:** the accounts file's *data key*, 32 random bytes that open
  this one file. Disposable: `mail_unlock` gets it back from the file with
  your passphrase whenever it's gone. The passwords themselves never go into
  vaultorno; the file and your passphrase are their recovery, so back up the
  file.
- **Its statement:** one app with two binaries, sharing one key and one
  locker, `mail_key`. `mail_unlock` may write it, with
  `lifetime_days: 0.5` (12 hours); `mail_check` may only read it.
- **Its level:** `airtight` through the daemon, since both are signed builds.
- **What it lends:** while the key is cached, any program running as you can
  run `mail_check` and learn how much unread mail each account has. Not a
  password, and not a message. Everything that changes the file, or shows
  what's in it, asks for the passphrase.

```sh
target/release/mail_unlock init          # choose a passphrase; caches the key
target/release/mail_unlock add work      # server, port, user, password; tries a login
target/release/mail_check                # the checks, then each account's count
target/release/mail_check --brief        # one line: work 3 · home 0
```

Passphrases and passwords are read from the terminal without echo.

| Command | What it does | Asks the passphrase |
|---|---|---|
| `mail_unlock` | opens the file and caches its key for 12 hours | yes |
| `mail_unlock lock` | empties the locker now | no |
| `mail_unlock init` | makes a new, empty accounts file, and caches its key | a new one, twice |
| `mail_unlock add NAME` | adds an account, after logging in with it (`--no-test` skips that) | yes |
| `mail_unlock remove NAME` | removes an account | yes |
| `mail_unlock list` | shows the accounts' servers and user names, not their passwords | yes |
| `mail_unlock passphrase` | changes the passphrase | the old one, then a new one twice |
| `mail_check` | counts unread mail, with the numbered checks | never |
| `mail_check --brief` | the same, as one line | never |

### Two keys, and why

- **The data key** encrypts the accounts. It is the only thing cached.
- **The passphrase key** is derived from your passphrase with Argon2id
  (64 MiB of memory, 3 passes, 4 lanes: RFC 9106's second recommended
  setting), and encrypts the data key in the file's header.

So the passphrase is never stored anywhere. A cached data key opens this
one file and reveals nothing about the passphrase, and changing the
passphrase doesn't change the data key: a key cached before still works.

Why not simpler:

- **Caching the passphrase** would open every copy of the file, including
  old backups, and anything else you use that passphrase for.
- **The passwords straight in lockers** would be gone after 12 hours, but
  they are lasting: they belong in a store with its own recovery.

### The accounts file

`~/.local/share/mail_check/accounts.enc`, readable only by you, in a folder
only you can open. Its place comes from the system's user database, like
vaultorno's own files, not from `$HOME`. It is written whole or not at all:
to a new file, synced, then renamed over the old one.

Both its parts are encrypted with XChaCha20-Poly1305, and each is bound to
the header before it. So the file can't be changed, cut short or spliced
with another without the change being noticed. In particular, no one
without the key can change an account's server to have its password sent
elsewhere. A header that asks Argon2id for more than 1 GiB, 10 passes or 4
lanes is refused, so a planted file can't make mail_unlock run for minutes.

### The 12 hours

- `mail_unlock` and `mail_unlock init` cache the key. `mail_check` can only
  read the locker, so it can never extend the 12 hours.
- A write never extends a locker's lifetime: the 12 hours count from its
  first fill (§6). So unlocking again first empties the locker, then fills
  it: the 12 hours start again, and only with the passphrase.
- `mail_unlock lock` ends them now.

### Logging in

- **TLS from the first byte,** as on port 993. There's no STARTTLS, so the
  password is never one step from plain text. Port 143 is usually plain
  IMAP upgraded with STARTTLS, so `add` says so if you give it.
- **Mozilla's root certificates, built into the binary** (`webpki-roots`),
  not the system's: no file named by the environment is trusted.
- **Each password goes only to the server stored with it,** after that
  server's certificate checks out.
- **IMAP `LOGIN`,** so user names and passwords must be ASCII without line
  breaks. Many providers ask for an app password for IMAP: a good thing to
  keep here, since you can revoke it on its own.
- **20 seconds** to connect, and for each answer.

### Its checks

| # | Check (`mail_unlock`) | What it shows |
|---|---|---|
| 1–3 | the environment, the vault, the locker (for writing) | as in hello_vault |
| 4 | the accounts file exists | its place and size |
| 5 | your passphrase opens it | the accounts' names |
| 6 | cache the file's key, for 12 hours | the expiry; a note if a key was cached before and the 12 hours restart |
| 7 | read it back | the same key |

| # | Check (`mail_check`) | What it shows |
|---|---|---|
| 1–3 | the environment, the vault, the locker | as in hello_vault |
| 4 | it may only read the locker | read only: only mail_unlock caches a key |
| 5 | a key is cached | until when, and how long is left |
| 6 | the cached key opens the accounts file | how many accounts |
| 7… | one per account: log in and count | unread messages, of all in INBOX |

`mail_check --brief` prints one line instead, like `work 3 · home 0`, with
`?` for an account that didn't answer (why goes to standard error), or
`locked`. Its exit code is 0 when every account answered, 1 when one
didn't, and 2 when it couldn't start.

### When it stops

| It says | Why | What to do |
|---|---|---|
| `the locker is empty` or `locked` | never unlocked, `lock`, or the 12 hours ran out | `mail_unlock` |
| `there is no …/accounts.enc` | not set up yet | `mail_unlock init` |
| `the passphrase doesn't open it` | a typing mistake | try again; nothing changed |
| `the cached key doesn't open it` | the file was replaced or changed since the key was cached | `mail_unlock` |
| `it was changed after it was written` | the file was damaged or tampered with | restore it from a backup, or `init` again |
| `login refused` | the user name or password is wrong, or the provider wants an app password | `remove` the account, then `add` it again |
| `TLS failed` | the server's certificate didn't check out, or that port doesn't speak TLS | check the server name and port |
| `couldn't connect` | DNS, network or firewall | check the connection |

### What it leaves behind

- **The accounts file,** the lasting part: keep a backup. Without the
  passphrase it is useless; without the file, so is the passphrase.
- **As for the other examples:** its vault (or `local_mail_check`), your half
  of its key, and its signing key in `~/.ssh/vaultorno_examples/mail_check`.

## Signing your own app

Every binary that opens a vault presents a statement signed with its app's
key (§5, §8). The key is the app: a statement signed by another key opens
another vault.

### With a script, like `sign.sh`

`sign.sh` is short and written to be copied. Its `SPECS` table says, for
each binary, which app it belongs to and which lockers it may use:

```sh
SPECS=(
  'hello_vault|hello_vault|{ "demo": { "access": "write", "lifetime_days": 0.0001 } }'
)
```

For each binary it:

1. makes the app's signing key on first use (`ssh-keygen -t ed25519`);
2. hashes the executable with `sha256sum`;
3. writes the statement: format, app, binary, hash, `issued` (a minute
   ago) and `expires`, in UTC, and the lockers;
4. signs it with `ssh-keygen -Y sign -n vaultorno/statement`;
5. checks the signature over the exact bytes, that it was made by the
   app's key, and that the binary didn't change meanwhile;
6. only then puts `<binary>_statement.json` and its `.sig` next to the
   binary;
7. runs `vaultorno check` on the binary, if vaultorno is installed.

For your own app, change `SPECS`, and use keys worth more care than an
example's:

- **Release builds:** a plain `ssh-ed25519` key kept offline, e.g. on the
  machine or CI job that builds releases. Statements valid about 90 days,
  re-signed regularly for every version you still support.
- **Development builds:** a key on a FIDO2 security key
  (`ssh-keygen -t ed25519-sk`). Each signature needs a touch, and the key
  can't be copied off the device. Statements valid about 7 days. Since it's
  another key, development builds get their own vault, away from real
  secrets.

Sign out of reach of your other programs: in CI, a separate user account or
a container. A binary swapped after it was hashed only gets a mismatch, but
one swapped before gets a signed statement of its own.

### With an xtask

A Rust workspace can sign from its build tool instead, as Inforno does:
see `xtask/src/main.rs` and `BUILDING.md`. Over the script, it:

- builds its statements from `vaultorno_client::protocol::Statement` and
  runs the daemon's own `Statement::check` on them before signing;
- checks each new signature with the daemon's own `verify_signature`, and
  that it was made by the expected key;
- refuses binary names a statement can't carry, and says how to rename them;
- keeps the locker table in Rust, where a test compares it with the
  package manifest (`the_package_manifest_matches_the_statements`).

To set one up:

1. add an `xtask` package to the workspace, and the alias
   `xtask = "run --release --package xtask --"` under `[alias]` in
   `.cargo/config.toml`;
2. copy `run`, `sign_binary`, `statement_text`, `expected_signer` and the
   helpers they call from Inforno's `xtask/src/main.rs`, and set `APP` and
   `MEMBERS` to your app's. They use `vaultorno_client::signature`, so the
   xtask depends on `vaultorno_client` with default features off and the
   `verify` feature on, and not on the daemon;
3. run `cargo xtask build`.

## Coming next

Designed but not built yet. It will follow the same pattern: numbered
checks, exit codes, and a section here.

- **`pi_provision` and `pi_upload`:** an unattended device's upload token,
  `lifetime_days: 0`.
