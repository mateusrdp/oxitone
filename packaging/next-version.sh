#!/usr/bin/env bash
# Prints the next release version, derived from the git tags (vX.Y.Z).
#
# Usage: next-version.sh major|minor|patch
#        next-version.sh custom VERSION
#
# Bumps start from the highest final release tag (pre-release tags such as
# v1.2.0-rc.1 are ignored), or from 0.0.0 if there is none, so the first
# "minor" release is 0.1.0. A custom version must be X.Y.Z or X.Y.Z-PRE,
# must not exist yet, and must be newer than the highest release tag.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

kind="${1-}"
custom="${2-}"
semver='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.]+)?$'

latest="$(git tag --list 'v*' | sed 's/^v//' |
    grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -n 1 || true)"
IFS=. read -r major minor patch <<< "${latest:-0.0.0}"

case "$kind" in
    major) next="$((major + 1)).0.0" ;;
    minor) next="$major.$((minor + 1)).0" ;;
    patch) next="$major.$minor.$((patch + 1))" ;;
    custom)
        custom="${custom#v}"
        [[ "$custom" =~ $semver ]] || die "'$custom' is not a version like 1.2.3 or 1.2.3-rc.1"
        next="$custom"
        ;;
    *) die "usage: next-version.sh major|minor|patch|custom [VERSION]" ;;
esac

if git rev-parse -q --verify "refs/tags/v$next" >/dev/null; then
    die "v$next already exists"
fi
# A pre-release of a version sorts before that version, so compare the
# version core: it must be strictly newer than the latest release.
core="${next%%-*}"
if [[ -n "$latest" && "$(printf '%s\n%s\n' "$latest" "$core" | sort -V | tail -n 1)" != "$core" ||
      "$core" == "$latest" ]]; then
    die "$next is not newer than the latest release $latest"
fi

echo "$next"
