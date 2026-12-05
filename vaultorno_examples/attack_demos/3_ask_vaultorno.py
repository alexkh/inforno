#!/usr/bin/env python3
"""Demo 3: the same malware, asking vaultorno for Inforno's keys.

vaultorno's socket is open to every user, and Inforno's statement is no
secret: it sits next to the executable, signature and all. So this script
connects and asks, twice:

  1. with no statement at all;
  2. with Inforno's statement and signature, copied as they are, claiming
     a clean environment.

The daemon doesn't take the script's word for anything: it looks at the
process that connected, and that process runs python3, an interpreter, which
is never an app. Both requests are refused. The second one names Inforno's
vault, so vaultorno counts it there, and the next time Inforno opens its
keys it tells the user that something tried.

    ./3_ask_vaultorno.py [--statement PATH] [--socket PATH]

--statement is a `<binary>_statement.json` (its `.sig` is read from beside
it). Without it, the script looks where vaultorno_client does: next to
`inforno` on the PATH, then ~/.local/share/vaultorno/statements/inforno/,
then /usr/share/vaultorno/statements/inforno/. An Inforno installed from a
package has none: its package manifest vouches for it instead.

The script never answers a challenge, so whatever the daemon decided, it
can't be handed the daemon's half of a key. Python 3.9 or later.
"""

import argparse
import json
import shutil
import socket
import struct
import sys
from pathlib import Path

PROTOCOL = 2
MAX_FRAME = 1 << 20


def find_statement():
    places = []
    exe = shutil.which("inforno")
    if exe:
        places.append(Path(exe).resolve().parent)
    places.append(Path.home() / ".local/share/vaultorno/statements/inforno")
    places.append(Path("/usr/share/vaultorno/statements/inforno"))
    for folder in places:
        found = folder / "inforno_statement.json"
        if found.is_file():
            return found
    return None


def ask(sock_path, statement, signature):
    """Sends one Hello and returns the daemon's answer, as JSON."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(15)
        s.connect(sock_path)
        hello = {
            "id": 1,
            "body": {
                "type": "hello",
                "protocol": PROTOCOL,
                "statement": statement,
                "signature": signature,
                "succession": None,
                "succession_signature": None,
                # A lie: whatever this process was started with, it claims
                # a clean environment. The daemon trusts the claim only from
                # a process it can vouch for, and it can't vouch for this one.
                "environment": [],
            },
        }
        data = json.dumps(hello).encode()
        s.sendall(struct.pack(">I", len(data)) + data)
        header = s.recv(4, socket.MSG_WAITALL)
        if len(header) < 4:
            return {"type": "closed"}
        (length,) = struct.unpack(">I", header)
        if length > MAX_FRAME:
            sys.exit("the daemon sent an oversized frame")
        body = s.recv(length, socket.MSG_WAITALL)
        return json.loads(body)["body"]


def report(answer):
    kind = answer.get("type")
    if kind == "error":
        print(f"   refused ({answer['code']}): {answer['message']}")
    elif kind == "challenge":
        # Every identity check passed, which shouldn't happen for a script.
        # Stop here: answering would get the daemon's half of the key.
        print("   the daemon challenged this script: its identity checks PASSED.")
        print("   Not answering. Is this a vaultorno from before interpreters")
        print("   were refused (task 9)?")
    elif kind == "closed":
        print("   the daemon closed the connection without answering")
    else:
        print(f"   unexpected answer: {kind}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--statement", type=Path)
    parser.add_argument("--socket", default="/run/vaultorno.sock")
    args = parser.parse_args()

    if not Path(args.socket).exists():
        sys.exit(f"no vaultorno here ({args.socket} doesn't exist); see vaultorno/README.md")

    print("1. Asking for a vault with no statement:")
    report(ask(args.socket, None, None))

    statement_file = args.statement or find_statement()
    print()
    if statement_file is None:
        print("2. No Inforno statement found to copy (a packaged Inforno has a")
        print("   manifest instead); pass --statement to use another app's.")
        return
    sig_file = Path(str(statement_file) + ".sig")
    statement = statement_file.read_text()
    signature = sig_file.read_text() if sig_file.is_file() else None
    print(f"2. Asking with a copy of {statement_file}")
    print(f"   {'and its signature' if signature else 'unsigned: no .sig beside it'}:")
    report(ask(args.socket, statement, signature))
    if signature:
        print()
        print("   This attempt named the app's vault, so vaultorno counted it there.")
        print("   Start Inforno: it reports the refused attempt to the user.")


if __name__ == "__main__":
    main()
