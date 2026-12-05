#!/usr/bin/env bash
# Signs a vaultorno statement for each example app (README.md; vaultorno
# DESIGN.md §5, §8), the way any app without Inforno's xtask can:
#
#   cd vaultorno_examples
#   cargo build --release
#   ./sign.sh [--days N] [BINARY...]
#
# In the Inforno workspace, `make examples` does all of that. A statement
# names the executable's SHA-256, so every build needs signing again.
#
# Each example is its own app, so each has its own signing key: the key is
# what identifies an app and names its vault (§4). The keys are plain
# ssh-ed25519 keys without a passphrase, made on first use in
# ~/.ssh/vaultorno_examples/ (or $VAULTORNO_EXAMPLE_KEYS). That's fine for
# examples, whose secrets are worth nothing. A real app keeps its release key
# offline and signs development builds with a security key (§8). Losing a key
# only means a new, empty vault.
#
# Build and sign out of reach of your other programs (§8): a binary swapped
# before it was hashed gets a signed statement of its own.

set -euo pipefail

# What each binary may do (§5): binary | app | its "lockers", as JSON.
# Two binaries of one app share its key, its vault and its lockers.
SPECS=(
  'hello_vault|hello_vault|{ "demo": { "access": "write", "lifetime_days": 0.0001 } }'
  'openrouter_chat|openrouter_chat|{ "openrouter_key": { "access": "write", "lifetime_days": 30 } }'
  'mail_unlock|mail_check|{ "mail_key": { "access": "write", "lifetime_days": 0.5 } }'
  'mail_check|mail_check|{ "mail_key": { "access": "read" } }'
)

usage() {
  cat <<'EOF'
usage: sign.sh [--days N] [BINARY...]

Signs the statements of the example binaries already built in
target/release, or only of the BINARYs named.

  --days N   how long the statements are valid (default 7, at most 180)
EOF
}

die() {
  echo "sign.sh: $*" >&2
  exit 1
}

days=7
wanted=()
while (($#)); do
  case $1 in
    --days)
      if ! [[ ${2-} =~ ^[0-9]+$ ]] || ((10#$2 < 1 || 10#$2 > 180)); then
        die "--days needs a number from 1 to 180"
      fi
      days=$((10#$2))
      shift 2
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    -*) die "unknown option $1 (see --help)" ;;
    *)
      wanted+=("$1")
      shift
      ;;
  esac
done

for tool in ssh-keygen sha256sum date; do
  command -v "$tool" >/dev/null || die "$tool isn't installed"
done

# The examples' own workspace: this script's folder.
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
target=${CARGO_TARGET_DIR:-$here/target}
[[ $target == /* ]] || target=$here/$target
release=$target/release
work=$target/vaultorno_examples
keys=${VAULTORNO_EXAMPLE_KEYS:-$HOME/.ssh/vaultorno_examples}

# Statement times are UTC, exactly YYYY-MM-DDTHH:MM:SSZ (§5).
utc() { date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ; }

known=()
for spec in "${SPECS[@]}"; do known+=("${spec%%|*}"); done
for bin in "${wanted[@]}"; do
  [[ " ${known[*]} " == *" $bin "* ]] || die "no example binary $bin (known: ${known[*]})"
done

mkdir -p "$work"
signed=0
for spec in "${SPECS[@]}"; do
  IFS='|' read -r bin app lockers <<<"$spec"
  if ((${#wanted[@]})) && [[ " ${wanted[*]} " != *" $bin "* ]]; then
    continue
  fi
  exe=$release/$bin
  [[ -f $exe ]] || die "$exe isn't built: cargo build --release, in $here"
  # The daemon refuses an interpreter as an app (§5): every script it runs
  # would share its identity. Keep in step with vaultorno_client's
  # names::INTERPRETERS.
  name=$(basename "$(readlink -f "$exe")")
  name=${name,,}
  if [[ $name =~ ^(python|pypy|perl|ruby|node|nodejs|deno|php|lua|luajit|java|tclsh|rscript|guile|pwsh|sh|bash|zsh|ksh|mksh|csh|tcsh|busybox)([.-]?[0-9][0-9.]*)?$ ||
        $name == ld-linux* || $name == ld-musl* || $name == ld.so ]]; then
    die "$exe is an interpreter ($name): every script it runs would share its identity, so vaultorno refuses it as an app"
  fi

  key=$keys/$app
  if [[ ! -f $key ]]; then
    mkdir -p "$keys"
    chmod 0700 "$keys"
    ssh-keygen -q -t ed25519 -N '' -C "vaultorno_example_$app" -f "$key"
    echo "made the signing key of app $app: $key"
  fi
  fp=$(ssh-keygen -lf "$key.pub" | cut -d' ' -f2)

  sha=$(sha256sum "$exe" | cut -d' ' -f1)
  # Dated a minute back, so a clock slightly behind accepts it.
  issued=$(($(date -u +%s) - 60))
  expires=$((issued + days * 86400))
  draft=$work/${bin}_statement.json
  rm -f "$draft.sig"
  cat >"$draft" <<EOF
{
  "format": 1,
  "app": "$app",
  "binary": "$bin",
  "sha256": "$sha",
  "issued": "$(utc "$issued")",
  "expires": "$(utc "$expires")",
  "lockers": $lockers
}
EOF
  # Writes $draft.sig. The namespace keeps a statement's signature from
  # passing for anything else, e.g. a succession (§8).
  ssh-keygen -q -Y sign -f "$key" -n vaultorno/statement "$draft" ||
    die "ssh-keygen couldn't sign $draft"

  # Check the signature over the exact bytes, and that it is by this key.
  # (vaultorno check, below, then checks everything the daemon will.)
  good=$(ssh-keygen -Y check-novalidate -n vaultorno/statement -s "$draft.sig" <"$draft" 2>&1) ||
    die "the new signature of $bin doesn't verify: $good"
  [[ $good == *"$fp"* ]] || die "$bin was signed by another key than $key: $good"
  [[ $(sha256sum "$exe" | cut -d' ' -f1) == "$sha" ]] ||
    die "$exe changed while it was being signed; nothing written"

  mv -f "$draft" "$release/${bin}_statement.json"
  mv -f "$draft.sig" "$release/${bin}_statement.json.sig"
  echo "signed $bin: app $app, key $fp, valid until $(utc "$expires")"
  signed=$((signed + 1))

  if command -v vaultorno >/dev/null; then
    vaultorno check "$exe" | sed 's/^/  /' ||
      echo "  vaultorno check found a problem (above)"
  fi
done

((signed)) || die "nothing to sign"
command -v vaultorno >/dev/null ||
  echo "(no vaultorno command on PATH, so the statements weren't checked with it)"
# What Vault::open looks for: without it, the examples use the Local backend.
[[ -S /run/vaultorno.sock ]] ||
  echo "(no daemon socket at /run/vaultorno.sock: the examples will use the Local backend)"
