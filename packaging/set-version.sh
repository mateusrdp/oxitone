#!/usr/bin/env bash
# Stamps a release version into the working tree, for a package build only.
#
# Usage: set-version.sh VERSION [DATE]
#
# The version lives in the git tags, so the branches keep a placeholder.
# This writes VERSION into the workspace's Cargo.toml (the binary reports it
# and cargo-deb / cargo-generate-rpm read it) and a release entry dated DATE
# (default: today, UTC) into the AppStream metainfo.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

[[ $# -ge 1 && $# -le 2 ]] || die "usage: set-version.sh VERSION [DATE]"
version="$1"
date="${2:-$(date -u +%F)}"
semver='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'
[[ "$version" =~ $semver ]] || die "'$version' is not a version like 1.2.3 or 1.2.3-rc.1"

root="$(cd "$(dirname "$0")/.." && pwd)"
metainfo="$root/data/io.github.oxitone.OxiTone.metainfo.xml"

sed -i "/^\[workspace.package\]/,/^\[/ s/^version = .*/version = \"$version\"/" "$root/Cargo.toml"
grep -q "^version = \"$version\"$" "$root/Cargo.toml" || die "could not set the version in Cargo.toml"

# AppStream marks pre-releases with type="development".
type=stable
[[ "$version" == *-* ]] && type=development
sed -i "s|<releases/>|<releases>\n    <release version=\"$version\" date=\"$date\" type=\"$type\"/>\n  </releases>|" "$metainfo"
grep -q "<release version=\"$version\"" "$metainfo" || die "could not set the release in the metainfo"
