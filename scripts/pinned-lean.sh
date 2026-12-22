#!/usr/bin/env bash
# Prints the path of the `lean` that tests/verify.rs asks for, downloading its GitHub release once into target/tools/, or
# $PINNED_DIR. It is 0.7 GB to download and 3 GB on the disk. The version is LEAN_VERSION in src/verify/mod.rs; a new one
# needs its archives' SHA-256s here, which `gh api repos/leanprover/lean4/releases/tags/v<version>` has.
#
#   ROK_LEAN=$(scripts/pinned-lean.sh) cargo nextest run --test verify
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^pub const LEAN_VERSION: &str = "\(.*\)";$/\1/p' src/verify/mod.rs)
case "$version $(uname -s) $(uname -m)" in
  "4.37.1 Linux x86_64") name=linux want=dd354d8f12414de3ca9c53290c70c38f4272bd6d6c9b659da24fd3438873bea1 ;;
  "4.37.1 Darwin arm64") name=darwin_aarch64 want=0df6123af7fc756bd9f5688afebf700f1bf6412d997e581b27e341afb45c8a75 ;;
  *) echo "no SHA-256 for Lean '$version' on $(uname -sm) in scripts/pinned-lean.sh" >&2; exit 1 ;;
esac

sum() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

tools=${PINNED_DIR:-target/tools}
mkdir -p "$tools"
tools=$(cd "$tools" && pwd)
# The SHA-256 is in the name, so another version never uses this one. The folder gets its name once it is whole.
home="$tools/lean-$want"
if [[ ! -x "$home/bin/lean" ]]; then
  tmp=$(mktemp -d "$tools/lean.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  # A folder without the program is damaged. It goes now, not after the download: by then another run may have put a whole one there.
  if [[ -e "$home" || -L "$home" ]]; then mv "$home" "$tmp/damaged" || true; fi
  archive="lean-$version-$name.tar.zst"
  # All errors, because a download that was cut isn't among those that `--retry` alone tries again.
  curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --retry-all-errors --retry-max-time 240 --connect-timeout 5 --max-time 180 -o "$tmp/$archive" \
    "https://github.com/leanprover/lean4/releases/download/v$version/$archive" >&2
  got=$(sum "$tmp/$archive" | cut -d' ' -f1)
  [[ "$got" == "$want" ]] || { echo "$archive: SHA-256 $got, expected $want" >&2; exit 1; }
  mkdir "$tmp/home"
  # Without the static libraries, which only a compiled Lean program needs.
  tar -xf "$tmp/$archive" -C "$tmp/home" --strip-components=1 --exclude='*.a'
  # Another run may have been first: then its folder stays, and this one goes with the temporary one.
  [[ -x "$home/bin/lean" ]] || mv "$tmp/home" "$home"
  [[ -x "$home/bin/lean" ]] || { echo "$archive: no bin/lean in $home" >&2; exit 1; }
fi
echo "$home/bin/lean"
