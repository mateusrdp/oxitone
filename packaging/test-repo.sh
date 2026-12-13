#!/usr/bin/env bash
# Installs OxiTone from a built site the way the README tells users to, and
# checks that a wrong key is refused. Run as root in a clean debian:sid or
# fedora container.
#
# Usage: test-repo.sh BASE_URL WRONG_PUBLIC_KEY
#
# BASE_URL serves the output of build-site.sh (http:// or file://).
# WRONG_PUBLIC_KEY is an armored public key that did not sign it.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

[[ $# -eq 2 ]] || die "usage: test-repo.sh BASE_URL WRONG_PUBLIC_KEY"
base_url="${1%/}" wrong_key="$2"
here="$(cd "$(dirname "$0")" && pwd)"

if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends ca-certificates curl gpg >/dev/null
    install -d -m 0755 /etc/apt/keyrings
    sources() {
        cat > /etc/apt/sources.list.d/oxitone.sources <<SOURCES
Types: deb
URIs: $base_url
Suites: sid
Components: main
Signed-By: $1
SOURCES
    }
    gpg --dearmor < "$wrong_key" > /etc/apt/keyrings/wrong.gpg
    sources /etc/apt/keyrings/wrong.gpg
    if apt-get update; then
        die "apt accepted the repository with a wrong key"
    fi
    echo "ok: apt refuses the repository with a wrong key"
    curl -fsSLo /etc/apt/keyrings/oxitone-archive-keyring.gpg "$base_url/oxitone-archive-keyring.gpg"
    sources /etc/apt/keyrings/oxitone-archive-keyring.gpg
    apt-get update
    apt-get install -y oxitone
elif command -v dnf >/dev/null; then
    # The .repo file as published, with gpgkey pointing at the wrong key.
    curl -fsSL "$base_url/rpm/oxitone.repo" |
        sed "s|^gpgkey=.*|gpgkey=file://$(realpath "$wrong_key")|" > /etc/yum.repos.d/oxitone.repo
    if dnf install -y oxitone; then
        die "dnf installed from the repository with a wrong key"
    fi
    echo "ok: dnf refuses the repository with a wrong key"
    dnf clean all
    rm -f /etc/yum.repos.d/oxitone.repo
    # Forget the wrong key dnf may have imported; keep the distribution's.
    rpm -qa 'gpg-pubkey*' --qf '%{NAME}-%{VERSION}-%{RELEASE} %{SUMMARY}\n' |
        awk '!/Fedora/ { print $1 }' | xargs -r rpm -e
    curl -fsSLo /etc/yum.repos.d/oxitone.repo "$base_url/rpm/oxitone.repo"
    dnf install -y oxitone
else
    die "neither apt-get nor dnf found"
fi
"$here/check-installed.sh"
