# Releasing

Releases are built from `main`, packaged for Debian sid and published in two places: as a GitHub release, and in the apt repository served by GitHub Pages at <https://mateusrdp.github.io/oxitone>.

## One-time setup

1. Apply the repository settings (rulesets, GitHub Pages and its environment):

   ```sh
   scripts/create-github-repo.sh -n oxitone --existing -c check
   ```

2. Create the archive signing key and store it as the `APT_SIGNING_KEY` secret:

   ```sh
   export GNUPGHOME="$(mktemp -d)"
   gpg --batch --passphrase '' --quick-gen-key \
       "OxiTone Archive Signing Key <mateusrdp@users.noreply.github.com>" ed25519 sign never
   gpg --armor --export-secret-keys | gh secret set APT_SIGNING_KEY -R mateusrdp/oxitone
   gpg --armor --export-secret-keys > oxitone-archive-key.secret.asc
   ```

   Keep `oxitone-archive-key.secret.asc` somewhere safe and offline, then delete `$GNUPGHOME`. If the key is lost, every user has to download a new keyring.

## Making a release

1. Open a PR from `develop` into `main` and merge it with **Create a merge commit**, which is the only method `main` accepts.
2. In **Actions → Release → Run workflow**, choose the `main` branch, then either:
   - pick `patch`, `minor` or `major`: this bumps the latest release tag (the first `minor` gives 0.1.0); or
   - pick `custom` and type a version such as `1.0.0` or `1.0.0-rc.1`.

The workflow refuses versions that already exist or are not newer than the latest release.

| Step | Result |
|---|---|
| version | tag `vX.Y.Z`, checked against existing tags |
| build | `oxitone_X.Y.Z-1_amd64.deb`, built in `debian:sid` |
| release | GitHub release with the package and generated notes |
| apt-repository | signed repository rebuilt from all final releases, deployed to Pages |

Pre-releases (`X.Y.Z-something`) stop after the GitHub release, so apt users only get final releases.

## Locally

```sh
cargo install cargo-deb --locked
cargo deb -p oxitone-app                       # target/debian/oxitone_*.deb
packaging/next-version.sh minor                # next version from the tags
packaging/build-apt-repo.sh debs/ site/ KEYID  # signed repository from .debs
```
