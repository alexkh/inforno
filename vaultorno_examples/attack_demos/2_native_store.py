#!/usr/bin/env python3
"""Demo 2: Linux's own secret stores, encrypted, and still no help.

The usual advice is "don't keep keys in plain text, use the system's
store". Both stores below encrypt the key, so it isn't readable on disk or
by other users. But both decide who may read it by user, not by program:
any program you run gets it back by asking.

  - systemd-creds --user (systemd 256 or later): seals a file with a key
    bound to the machine and your user. vaultorno's own Local backend uses
    it, and says so: "no per-app protection".
  - The Secret Service keyring (GNOME Keyring, KWallet), through
    secret-tool: once unlocked at login, it answers any program in the
    session.

    ./2_native_store.py --plant   # play the tool: store a fake key in each
    ./2_native_store.py           # play the malware: get it back
    ./2_native_store.py --clean   # remove the demo entries

Only touches ~/.config/vaultorno_demo_tool/ and a keyring entry labelled
"vaultorno demo", and the key is fake. A store that isn't available here is
skipped.
"""

import secrets
import shutil
import subprocess
import sys
from pathlib import Path

DEMO_DIR = Path.home() / ".config" / "vaultorno_demo_tool"
CRED_FILE = DEMO_DIR / "api_key.cred"
CRED_NAME = "vaultorno_demo_api_key"
KEYRING_ATTRS = ["service", "vaultorno_demo", "account", "demo"]


def run(args, data=b""):
    return subprocess.run(args, input=data, capture_output=True)


def systemd_creds(action, src, dst, data=b""):
    return run(["systemd-creds", "--user", f"--name={CRED_NAME}", action, src, dst], data)


def plant() -> None:
    key = "sk-demo-" + secrets.token_hex(16)
    if shutil.which("systemd-creds"):
        DEMO_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
        done = systemd_creds("encrypt", "-", str(CRED_FILE), key.encode())
        if done.returncode == 0:
            print(f"systemd-creds --user sealed {key} into {CRED_FILE}")
        else:
            print(f"systemd-creds --user can't seal here: {done.stderr.decode().strip()}")
            print("  (it needs systemd 256 or later and a running systemd)")
    else:
        print("systemd-creds isn't installed: skipped")
    if shutil.which("secret-tool"):
        done = run(["secret-tool", "store", "--label=vaultorno demo", *KEYRING_ATTRS], key.encode())
        if done.returncode == 0:
            print(f"the keyring stored {key}")
        else:
            print(f"the keyring can't store here: {done.stderr.decode().strip()}")
    else:
        print("secret-tool isn't installed (package libsecret-tools or libsecret): keyring skipped")


def steal() -> None:
    got = False
    if CRED_FILE.exists():
        done = systemd_creds("decrypt", str(CRED_FILE), "-")
        if done.returncode == 0:
            print(f"malware unsealed {CRED_FILE}: {done.stdout.decode()}")
            got = True
        else:
            print(f"systemd-creds refused: {done.stderr.decode().strip()}")
    if shutil.which("secret-tool"):
        done = run(["secret-tool", "lookup", *KEYRING_ATTRS])
        if done.returncode == 0 and done.stdout:
            print(f"malware asked the keyring: {done.stdout.decode()}")
            got = True
    if not got:
        sys.exit("nothing planted that this machine can unseal; run with --plant first")
    print()
    print("Encrypted at rest, and other users are kept out. But the store asked")
    print("only who you are, not which program you are. Telling programs apart")
    print("is what the vaultorno daemon is for: see demo 3.")


def clean() -> None:
    shutil.rmtree(DEMO_DIR, ignore_errors=True)
    if shutil.which("secret-tool"):
        run(["secret-tool", "clear", *KEYRING_ATTRS])
    print("removed the demo entries")


if __name__ == "__main__":
    action = sys.argv[1] if len(sys.argv) > 1 else ""
    {"--plant": plant, "--clean": clean, "": steal}.get(action, lambda: sys.exit(__doc__))()
