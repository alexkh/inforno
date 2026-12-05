#!/usr/bin/env python3
"""Demo 1, the baseline: an API key in a dotfile.

Many tools keep their API key in a file in the home folder, often as
carefully as they can: mode 0600, in a 0700 folder. That stops other users.
It doesn't stop any program running as you, and this script is one.

    ./1_plaintext_dotfile.py --plant   # play the tool: save a fake key
    ./1_plaintext_dotfile.py           # play the malware: read it
    ./1_plaintext_dotfile.py --clean   # remove the demo files

Only touches ~/.config/vaultorno_demo_tool/, and the key is fake.
"""

import json
import os
import secrets
import shutil
import sys
from pathlib import Path

DEMO_DIR = Path.home() / ".config" / "vaultorno_demo_tool"
KEY_FILE = DEMO_DIR / "credentials.json"


def plant() -> None:
    DEMO_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
    key = "sk-demo-" + secrets.token_hex(16)
    # Done right, by the usual standard: private folder, private file.
    fd = os.open(KEY_FILE, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump({"api_key": key}, f)
    print(f"the tool saved its key in {KEY_FILE} (mode 600): {key}")


def steal() -> None:
    try:
        key = json.loads(KEY_FILE.read_text())["api_key"]
    except FileNotFoundError:
        sys.exit(f"nothing at {KEY_FILE}; run with --plant first")
    mode = KEY_FILE.stat().st_mode & 0o777
    print(f"malware read {KEY_FILE} (mode {mode:o}): {key}")
    print()
    print("Mode 600 keeps other users out. This script runs as you, like")
    print("every program you start: a dependency of a dependency, an editor")
    print("plugin, a game mod. None of them needs any privilege to do this.")


def clean() -> None:
    shutil.rmtree(DEMO_DIR, ignore_errors=True)
    print(f"removed {DEMO_DIR}")


if __name__ == "__main__":
    action = sys.argv[1] if len(sys.argv) > 1 else ""
    {"--plant": plant, "--clean": clean, "": steal}.get(action, lambda: sys.exit(__doc__))()
