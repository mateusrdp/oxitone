#!/usr/bin/env bash
# Installs what building OxiTone and its packages needs, apart from Rust
# (rustup): Debian/Ubuntu (apt) or Fedora/RHEL-likes (dnf).
#
# Usage: install-build-deps.sh [deb|appimage]...
#
# With no argument, only the build dependencies are installed. Each argument
# adds the tools for that package format. Runs as root, as in the CI
# containers; the README lists the same packages.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

formats=("$@")
has() { local f; for f in "${formats[@]}"; do [[ "$f" == "$1" ]] && return 0; done; return 1; }

if command -v apt-get >/dev/null; then
    packages=(ca-certificates curl git build-essential pkg-config libclang-dev
        libpipewire-0.3-dev libfontconfig-dev python3)
    has deb && packages+=(dpkg-dev)
    has appimage && packages+=(file desktop-file-utils appstream zsync)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends "${packages[@]}"
elif command -v dnf >/dev/null; then
    # curl-minimal, which the images ship, conflicts with curl.
    packages=(ca-certificates git gcc make tar gzip pkgconf-pkg-config clang-devel
        pipewire-devel fontconfig-devel python3)
    has appimage && packages+=(file desktop-file-utils appstream zsync)
    # RHEL-likes ship pipewire-devel in CRB and appstream and zsync in EPEL.
    if ! grep -qs '^ID=fedora$' /etc/os-release; then
        dnf install -y dnf-plugins-core epel-release
        dnf config-manager --set-enabled crb
    fi
    dnf install -y "${packages[@]}"
else
    die "neither apt-get nor dnf found"
fi
