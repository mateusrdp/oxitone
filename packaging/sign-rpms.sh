#!/usr/bin/env bash
# Signs .rpm files in place and checks them against the exported public key.
#
# Usage: sign-rpms.sh SIGNING_KEY_ID RPM...
#
# The key must be in the gpg keyring. rpmsign replaces an existing signature,
# so signing a package again gives an equally valid package.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

[[ $# -ge 2 ]] || die "usage: sign-rpms.sh SIGNING_KEY_ID RPM..."
key="$1"
shift
for tool in gpg rpm rpmsign; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done

rpmsign --addsign --define "_gpg_name $key" "$@"

# Verify with only this key known, in a scratch rpm database.
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
gpg --armor --export "$key" > "$scratch/key.asc"
rpm --dbpath "$scratch" --import "$scratch/key.asc"
for package in "$@"; do
    rpm --dbpath "$scratch" --checksig "$package" | grep -q ': digests signatures OK$' ||
        die "$package does not verify with $key"
done
