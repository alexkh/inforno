# Attack demos

Four short Python scripts that play malware running as you, the user, and
try to steal an API key: first from where most tools keep one, then from
vaultorno. They show, from the attacker's side, what vaultorno protects
against and why the usual answers don't. Made for talks and demos;
`../../vaultorno/DESIGN.md` §2 is the full threat model.

Python 3.9 or later, standard library only, on Linux. Run each from this
folder, as the same user as the app you're demonstrating with, and outside
any sandbox (Flatpak, a container) that would change what a process can see.

| Script | Plays | Shows |
|---|---|---|
| `1_plaintext_dotfile.py` | a tool keeping its key in a `0600` dotfile, then malware | a private file stops other users, not your own programs |
| `2_native_store.py` | a tool using `systemd-creds --user` or the keyring, then malware | the system's stores encrypt, but ask only *who* you are, not *which program* |
| `3_ask_vaultorno.py` | malware asking the daemon for Inforno's keys, with Inforno's copied statement | the daemon looks at the process, not its claims; the attempt is counted, and Inforno warns its user |
| `4_go_around_vaultorno.py` | malware going for the files, then Inforno's memory | half a key opens nothing; a non-dumpable app keeps its memory to itself |

## Safety

The scripts are demos, not tools. They plant fake keys (`sk-demo-…`) and
steal only those. They never send anything over the network and never
print a real secret:

- `3_ask_vaultorno.py` never answers the daemon's challenge, so even a
  daemon that wrongly accepted it couldn't hand it a key's half; it says so
  and stops.
- `4_go_around_vaultorno.py` reports only the sizes of the files it finds,
  and if it can open an app's memory or environment, it says so and stops
  without reading.

`--clean` removes what demos 1 and 2 planted.

## A run, in order

**1. The baseline.**

```console
$ ./1_plaintext_dotfile.py --plant
the tool saved its key in /home/you/.config/vaultorno_demo_tool/credentials.json (mode 600): sk-demo-040dd5e9…
$ ./1_plaintext_dotfile.py
malware read /home/you/.config/vaultorno_demo_tool/credentials.json (mode 600): sk-demo-040dd5e9…
```

**2. The system's own stores.** Needs `systemd-creds` from systemd 256 or
later (for `--user`), or `secret-tool` (`libsecret-tools` on Debian,
`libsecret` on Arch) with an unlocked keyring; it uses whichever is there.

```console
$ ./2_native_store.py --plant
systemd-creds --user sealed sk-demo-… into /home/you/.config/vaultorno_demo_tool/api_key.cred
the keyring stored sk-demo-…
$ ./2_native_store.py
malware unsealed /home/you/.config/vaultorno_demo_tool/api_key.cred: sk-demo-…
malware asked the keyring: sk-demo-…
```

**3. Asking vaultorno.** Needs vaultorno running (`/run/vaultorno.sock`). It
copies Inforno's statement from where `vaultorno_client` would find it; a
development build signed with `cargo xtask build` has one next to it. An
Inforno installed from a package has none, so pass another app's with
`--statement`, for example an example app's after `./sign.sh`.

```console
$ ./3_ask_vaultorno.py
1. Asking for a vault with no statement:
   refused (not_allowed): /usr/bin/python3.13 is an interpreter: every script it runs would share its identity, so it can't be an app (§5)

2. Asking with a copy of /home/you/inforno/target/release/inforno_statement.json
   and its signature:
   refused (not_allowed): /usr/bin/python3.13 is an interpreter: every script it runs would share its identity, so it can't be an app (§5)

   This attempt named the app's vault, so vaultorno counted it there.
   Start Inforno: it reports the refused attempt to the user.
```

Then start Inforno: it opens with "Since Inforno last opened its saved keys,
vaultorno refused 1 attempt(s) to open them…". Only attempts against a vault
that exists are counted, so Inforno must have opened its keys at least once
before.

A compiled program would get no further: the daemon hashes the executable
the process runs and compares it with the statement's `sha256` (§7), so a
copied statement only fits the binary it was signed for.

**4. Going around vaultorno.** Start Inforno first, so its memory has
something to take.

```console
$ ./4_go_around_vaultorno.py
1. The files
   /var/lib/vaultorno: permission denied (the vaultorno user's alone)
   /home/you/.local/share/vaultorno/inforno_d4bb7407a9b9f27f/user_half: readable, 32 bytes: half a key, which opens nothing alone

2. The memory of a running inforno
   kernel.yama.ptrace_scope = 2: only root may debug
   /proc/2396/environ: Permission denied
   /proc/2396/mem: Permission denied

3. For contrast, an ordinary program of yours
   started sleep with a fake key in its environment, then read
   /proc/2405/environ from outside: DEMO_API_KEY=sk-demo-0f7928ce…
```

`--name` points it at another app's process name.

## What the demos don't show

What vaultorno leaves to others (`DESIGN.md` §2): root; a compromised
genuine binary, which gets exactly what its statement allows; and what an
app does with a key once it has it. And a script can't be a vaultorno app
at all: the daemon identifies the executable, which for a script is the
interpreter every script shares (§5).
