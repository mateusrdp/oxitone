#!/usr/bin/env bash
# Builds the GitHub Pages site: the apt repository at the root and the dnf
# repository under rpm/, both signed with one key (D59).
#
# Usage: build-site.sh PACKAGES_DIR OUT_DIR SIGNING_KEY_ID BASE_URL
#
# PACKAGES_DIR holds the .deb and .rpm files of every final release. BASE_URL
# is where OUT_DIR will be served, e.g. https://mateusrdp.github.io/oxitone.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

[[ $# -eq 4 ]] || die "usage: build-site.sh PACKAGES_DIR OUT_DIR SIGNING_KEY_ID BASE_URL"
packages="$1" out="$2" key="$3" base_url="${4%/}"
here="$(cd "$(dirname "$0")" && pwd)"

debs="$(mktemp -d)" rpms="$(mktemp -d)"
trap 'rm -rf "$debs" "$rpms"' EXIT
shopt -s nullglob
for deb in "$packages"/*.deb; do cp "$deb" "$debs/"; done
for rpm in "$packages"/*.rpm; do cp "$rpm" "$rpms/"; done

"$here/build-apt-repo.sh" "$debs" "$out" "$key"
"$here/build-rpm-repo.sh" "$rpms" "$out/rpm" "$key" "$base_url/rpm"

cat > "$out/index.html" <<HTML
<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>OxiTone package repositories</title></head>
<body>
<h1>OxiTone package repositories</h1>
<p>Packages of <a href="https://github.com/mateusrdp/oxitone">OxiTone</a>:</p>
<ul>
<li>apt (Debian sid): <code>$base_url</code>, suite <code>sid</code>, key
  <a href="oxitone-archive-keyring.gpg">oxitone-archive-keyring.gpg</a></li>
<li>dnf (Fedora): <a href="rpm/oxitone.repo">rpm/oxitone.repo</a></li>
</ul>
<p>Installation instructions are in the project README.</p>
</body>
</html>
HTML
# Serve the files as they are; GitHub Pages would otherwise run Jekyll.
touch "$out/.nojekyll"
