#!/usr/bin/env bash
# Builds a signed apt repository from a directory of .deb files.
#
# Usage: build-apt-repo.sh DEBS_DIR OUT_DIR SIGNING_KEY_ID
#
# The signing key must already be in the gpg keyring. The result is a static
# site (served by GitHub Pages) with this layout:
#   oxitone-archive-keyring.gpg              public key for Signed-By
#   pool/main/<package>_<version>_<arch>.deb
#   dists/sid/{Release,Release.gpg,InRelease}
#   dists/sid/main/binary-<arch>/Packages{,.gz}

set -euo pipefail

SUITE="sid"
COMPONENT="main"
ORIGIN="OxiTone"
KEYRING_NAME="oxitone-archive-keyring.gpg"

die() { echo "error: $*" >&2; exit 1; }

[[ $# -eq 3 ]] || die "usage: build-apt-repo.sh DEBS_DIR OUT_DIR SIGNING_KEY_ID"
debs_dir="$1" out="$2" key="$3"
for tool in apt-ftparchive dpkg-deb gpg; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done
shopt -s nullglob
debs=("$debs_dir"/*.deb)
[[ ${#debs[@]} -gt 0 ]] || die "no .deb files in $debs_dir"

rm -rf "$out"
mkdir -p "$out/pool/$COMPONENT"
cp "${debs[@]}" "$out/pool/$COMPONENT/"
gpg --export "$key" > "$out/$KEYRING_NAME"
[[ -s "$out/$KEYRING_NAME" ]] || die "no public key for $key"

cd "$out"
architectures="$(for deb in pool/"$COMPONENT"/*.deb; do dpkg-deb -f "$deb" Architecture; done |
    sort -u | tr '\n' ' ')"
for arch in $architectures; do
    dir="dists/$SUITE/$COMPONENT/binary-$arch"
    mkdir -p "$dir"
    # Paths in Packages are relative to the repository root.
    apt-ftparchive --arch "$arch" packages "pool/$COMPONENT" > "$dir/Packages"
    gzip -9kn "$dir/Packages"
done

apt-ftparchive \
    -o "APT::FTPArchive::Release::Origin=$ORIGIN" \
    -o "APT::FTPArchive::Release::Label=$ORIGIN" \
    -o "APT::FTPArchive::Release::Suite=$SUITE" \
    -o "APT::FTPArchive::Release::Codename=$SUITE" \
    -o "APT::FTPArchive::Release::Architectures=${architectures% }" \
    -o "APT::FTPArchive::Release::Components=$COMPONENT" \
    release "dists/$SUITE" > "dists/$SUITE/Release.tmp"
mv "dists/$SUITE/Release.tmp" "dists/$SUITE/Release"
gpg --batch --yes --local-user "$key" --clearsign -o "dists/$SUITE/InRelease" "dists/$SUITE/Release"
gpg --batch --yes --local-user "$key" --armor --detach-sign -o "dists/$SUITE/Release.gpg" "dists/$SUITE/Release"

cat > index.html <<'HTML'
<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>OxiTone apt repository</title></head>
<body>
<h1>OxiTone apt repository</h1>
<p>Debian sid packages of <a href="https://github.com/mateusrdp/oxitone">OxiTone</a>.
Installation instructions are in the project README.</p>
</body>
</html>
HTML
# Serve the files as they are; GitHub Pages would otherwise run Jekyll.
touch .nojekyll
echo "apt repository for: ${architectures% }"
