#!/usr/bin/env python3
"""Demo 4: going around vaultorno, to the files and to the app's memory.

If asking the daemon fails (demo 3), the malware looks elsewhere:

  1. The files. The lockers sit in /var/lib/vaultorno, readable by the
     vaultorno user alone. Each one is sealed twice: by the app, with a key
     made of the daemon's half and the user's half, and by the daemon. The
     user's half is in the home folder, so the malware can read it, but half
     a key opens nothing, and the daemon gives its half only to the genuine
     app.
  2. The memory. Once Inforno has read a key, the key is in Inforno's
     memory. Inforno makes itself non-dumpable at startup, so another
     program of the same user can't open its memory or environment, and
     kernel.yama.ptrace_scope keeps debuggers off it.

As a contrast, it starts an ordinary program of yours with a fake key in its
environment and reads it from outside, as easily as demo 1 read a file.

    ./4_go_around_vaultorno.py [--name inforno]

It never prints a real secret: of the files it reports only their size, and
if it could open a running app's memory or environment it reports that and
stops, without reading the contents.
"""

import argparse
import os
import secrets
import subprocess
import sys
import time
from pathlib import Path

STATE = Path("/var/lib/vaultorno")
USER_FILES = Path.home() / ".local/share/vaultorno"


def files():
    print("1. The files")
    try:
        os.listdir(STATE)
        print(f"   {STATE} is listable by this user: check its owner and mode")
    except PermissionError:
        print(f"   {STATE}: permission denied (the vaultorno user's alone)")
    except FileNotFoundError:
        print(f"   {STATE}: not here (the daemon isn't installed)")
    halves = sorted(USER_FILES.glob("*/user_half"))
    for half in halves:
        size = half.stat().st_size
        print(f"   {half}: readable, {size} bytes: half a key, which opens nothing alone")
    if not halves:
        print(f"   no user's halves under {USER_FILES}")
    for local in sorted(USER_FILES.glob("local_*")):
        print(f"   {local}: the Local backend, sealed with systemd-creds --user,")
        print("   which any program of yours can unseal (demo 2). vaultorno says so:")
        print('   an app on Local reports "no per-app protection".')


def processes(name):
    me = os.getuid()
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            # comm and status are world-readable even for a non-dumpable
            # process; exe and environ aren't.
            if (proc / "comm").read_text().strip() != name:
                continue
            uid_line = next(l for l in (proc / "status").read_text().splitlines() if l.startswith("Uid:"))
            if int(uid_line.split()[1]) == me:
                yield proc
        except (OSError, StopIteration):
            continue


def try_open(path):
    """Opens and closes `path` without reading it; returns the error, if any."""
    try:
        with open(path, "rb"):
            return None
    except OSError as e:
        return e.strerror


def memory(name):
    print()
    print(f"2. The memory of a running {name}")
    try:
        scope = Path("/proc/sys/kernel/yama/ptrace_scope").read_text().strip()
        meaning = {"0": "any process of yours may debug any other",
                   "1": "only a program's parent may debug it",
                   "2": "only root may debug",
                   "3": "nobody may debug"}.get(scope, "?")
        print(f"   kernel.yama.ptrace_scope = {scope}: {meaning}")
    except FileNotFoundError:
        print("   no Yama in this kernel: vaultorno serves nothing here")
    found = list(processes(name))
    if not found:
        print(f"   no {name} of yours is running; start it and run this again")
    for proc in found:
        for what in ("environ", "mem"):
            err = try_open(proc / what)
            if err:
                print(f"   {proc}/{what}: {err}")
            else:
                print(f"   {proc}/{what}: OPENS. Not reading it. Is this a build")
                print("   that doesn't call vaultorno_client's startup()?")


def contrast():
    print()
    print("3. For contrast, an ordinary program of yours")
    key = "sk-demo-" + secrets.token_hex(16)
    child = subprocess.Popen(["sleep", "30"], env={"DEMO_API_KEY": key})
    try:
        time.sleep(0.2)
        environ = Path(f"/proc/{child.pid}/environ").read_bytes().split(b"\0")
        stolen = next(v for v in environ if v.startswith(b"DEMO_API_KEY="))
        print("   started sleep with a fake key in its environment, then read")
        print(f"   /proc/{child.pid}/environ from outside: {stolen.decode()}")
    finally:
        child.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--name", default="inforno", help="the app's process name")
    args = parser.parse_args()
    files()
    memory(args.name)
    contrast()


if __name__ == "__main__":
    sys.exit(main())
