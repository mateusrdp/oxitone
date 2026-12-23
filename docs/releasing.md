# Releasing

Releases are built from `main`. Each one produces a `.deb` (Debian sid), an `.rpm` (Fedora) and an AppImage, published as a GitHub release; final releases also update the apt and dnf repositories served by GitHub Pages at <https://mateusrdp.github.io/oxitone>.

## One-time setup

Two things, by hand, once:

1. **Repository settings** (rulesets, GitHub Pages deployed by workflows, its environment). The script is safe to run again; skip it if it has already run:

   ```sh
   scripts/create-github-repo.sh -n oxitone --existing -c check
   ```

2. **The signing key**, stored as the `APT_SIGNING_KEY` secret. One key signs both the apt and the dnf repository (D59); if the secret already exists, there is nothing to do.

   ```sh
   export GNUPGHOME="$(mktemp -d)"
   gpg --batch --passphrase '' --quick-gen-key \
       "OxiTone Archive Signing Key <mateusrdp@users.noreply.github.com>" ed25519 sign never
   gpg --armor --export-secret-keys | gh secret set APT_SIGNING_KEY -R mateusrdp/oxitone
   gpg --armor --export-secret-keys > oxitone-archive-key.secret.asc
   ```

   Keep `oxitone-archive-key.secret.asc` somewhere safe and offline, then delete `$GNUPGHOME`. If the key is lost, every apt and dnf user has to import a new one.

## Making a release

1. Open a PR from `develop` into `main` and merge it with **Create a merge commit**, which is the only method `main` accepts.
2. In **Actions → Release → Run workflow**, choose the `main` branch, then either:
   - pick `patch`, `minor` or `major`: this bumps the latest release tag (the first `minor` gives 0.1.0); or
   - pick `custom` and type a version such as `1.0.0` or `1.0.0-rc.1`.

The workflow refuses versions that already exist or are not newer than the latest release.

| Job | Result |
|---|---|
| version | the version `X.Y.Z`, checked against existing tags; fails early without the signing key |
| packages | the Packages workflow: builds the three formats and install-tests them (below) |
| release | tag `vX.Y.Z` and a GitHub release with the generated notes and these assets: |
| | `oxitone_X.Y.Z-1_amd64.deb` |
| | `oxitone-X.Y.Z-1.x86_64.rpm`, signed |
| | `OxiTone-X.Y.Z-x86_64.AppImage` and its `.zsync` (for AppImage updates) |
| repositories | the Pages workflow (below): apt and dnf repositories rebuilt from every final release, signed, deployed to Pages |

Pre-releases (`X.Y.Z-something`) stop after the GitHub release, so repository users and AppImage updates only get final releases. In package versions a pre-release is written `X.Y.Z~something`, which sorts before `X.Y.Z`.

## The Packages workflow

| Job | Container | Does |
|---|---|---|
| deb | `debian:sid` | validates the desktop entry and metainfo, `packaging/build-deb.sh` |
| rpm | `fedora:latest` | `packaging/build-rpm.sh` (unsigned; the release signs it) |
| appimage | `almalinux:9` (glibc 2.34) | `packaging/build-appimage.sh` |
| site | Ubuntu | both repositories from the new packages, with a throwaway key |
| test | `debian:sid`, `fedora:latest`, `almalinux:9` | installs the package file, then from the repository (and checks that a wrong key is refused), then runs the AppImage |

It also runs on pull requests that change packaging (`packaging/`, `data/`, the manifests, the workflows), so breakage shows before a release (D61).

## The Pages workflow

| Job | Does |
|---|---|
| build | downloads the `.deb` and `.rpm` of every final release, `packaging/build-site.sh`, uploads the site as `github-pages-<attempt>` |
| deploy | deploys that artifact to Pages |

Release calls it for final releases. It can also be started by hand (**Actions → Pages → Run workflow**, on `main`) to redeploy the repositories without releasing, for example after a failed deployment. Re-running a failed `deploy` job works too: each attempt uploads its own artifact.

## The site

```
/                               apt: dists/sid/…, pool/main/*.deb, oxitone-archive-keyring.gpg
/rpm/                           dnf: packages/*.rpm, repodata/ (repomd.xml.asc), RPM-GPG-KEY-oxitone, oxitone.repo
```

## Locally

The scripts run on Debian/Ubuntu or Fedora/RHEL-likes, after `packaging/install-build-deps.sh [deb|appimage]` and rustup:

```sh
packaging/build-deb.sh [VERSION]            # dist/*.deb (cargo install cargo-deb)
packaging/build-rpm.sh [VERSION]            # dist/*.rpm (cargo install cargo-generate-rpm)
packaging/build-appimage.sh [VERSION]       # dist/*.AppImage{,.zsync} (APPIMAGETOOL=…)
packaging/build-site.sh dist/ site/ KEYID https://mateusrdp.github.io/oxitone
packaging/test-repo.sh BASE_URL WRONG_KEY.asc   # in a clean debian:sid or fedora container
packaging/next-version.sh minor             # next version from the tags
packaging/notices.py check                  # docs/Credits.md against the manifests, as in CI
```

Every package carries `docs/Credits.md` and the licences of all linked Rust libraries, which `packaging/notices.py` (Python 3) collects while building (D177). After adding a dependency, add it to `docs/Credits.md`.

`VERSION` is stamped into `Cargo.toml` and the metainfo (`packaging/set-version.sh`); commit neither change.
