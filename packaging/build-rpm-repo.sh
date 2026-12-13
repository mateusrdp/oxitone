#!/usr/bin/env bash
# Builds a signed dnf repository from a directory of .rpm files.
#
# Usage: build-rpm-repo.sh RPMS_DIR OUT_DIR SIGNING_KEY_ID BASE_URL
#
# The signing key must already be in the gpg keyring; it is the same key that
# signs the apt repository (D59). Packages are signed in the output, not in
# RPMS_DIR. BASE_URL is where OUT_DIR will be served. The result:
#   RPM-GPG-KEY-oxitone        public key (gpgkey= in the .repo file)
#   oxitone.repo               repository file for /etc/yum.repos.d
#   packages/<name>-<version>-<release>.<arch>.rpm   signed packages
#   repodata/repomd.xml{,.asc} metadata and its detached signature

set -euo pipefail

KEY_NAME="RPM-GPG-KEY-oxitone"

die() { echo "error: $*" >&2; exit 1; }

[[ $# -eq 4 ]] || die "usage: build-rpm-repo.sh RPMS_DIR OUT_DIR SIGNING_KEY_ID BASE_URL"
rpms_dir="$1" out="$2" key="$3" base_url="${4%/}"
for tool in createrepo_c gpg; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done
shopt -s nullglob
rpms=("$rpms_dir"/*.rpm)
[[ ${#rpms[@]} -gt 0 ]] || die "no .rpm files in $rpms_dir"

rm -rf "$out"
mkdir -p "$out/packages"
cp "${rpms[@]}" "$out/packages/"
gpg --armor --export "$key" > "$out/$KEY_NAME"
[[ -s "$out/$KEY_NAME" ]] || die "no public key for $key"

"$(dirname "$0")/sign-rpms.sh" "$key" "$out"/packages/*.rpm

createrepo_c --quiet "$out"
gpg --batch --yes --local-user "$key" --armor --detach-sign -o "$out/repodata/repomd.xml.asc" \
    "$out/repodata/repomd.xml"

cat > "$out/oxitone.repo" <<REPO
[oxitone]
name=OxiTone
baseurl=$base_url
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$base_url/$KEY_NAME
REPO
echo "dnf repository: ${#rpms[@]} packages"
