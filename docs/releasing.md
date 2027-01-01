# Releasing tongs

The maintainer's checklist for a release. A tag starts a workflow that builds and checks everything, signs and notarizes
the macOS binaries, and makes a **draft** GitHub release. Nothing publishes by itself: the maintainer reads the draft,
publishes it, and then updates the Homebrew tap. What a person installs is described in [`install.md`](install.md).
tongs is not published to crates.io (every crate says `publish = false`).

```
version and changelog  ->  checks  ->  a run by hand with `sign` ticked  ->  tag vX.Y.Z
  ->  workflow: 4 archives (macOS signed and notarized), SHA256SUMS, attestations, draft release
  ->  review the draft  ->  publish the release  ->  smoke test the install  ->  update the tap
```

The order is on purpose. A GitHub release can be edited or deleted, so it goes first; the tap goes last, because what
`brew` installs is the published release.

## 1. Before the tag

On `main`, in a clean checkout.

1. **The version** is written in three places: `version` under `[workspace.package]` in `Cargo.toml`, and the two path
   dependencies of `crates/tongs-cli/Cargo.toml` (`tongs-core` and `tongs-tui`, each with its `version = "X.Y.Z"`).
   Change all three, then refresh the lock file (`cargo check --workspace`) and commit `Cargo.lock` with them. A path
   dependency whose version differs from its crate's is refused by cargo by name, so a forgotten one cannot slip
   through. `0.0.0` is the version of a tree that was never released, and every release script refuses it.
2. **The changelog.** `CHANGELOG.md` needs a section `## X.Y.Z` (the heading the release script reads is the word after
   `## `). Change `unreleased` in its heading to the release date. That section is the body of the draft:
   `tools/release/changelog-section.sh X.Y.Z` prints exactly what the draft will say. It refuses a version with no text.
3. **The text that says what is released**: `README.md` and `docs/install.md` must not say there is no release, and
   `SECURITY.md` ("The release") must describe what the workflow does.
4. **The checks** (AGENTS.md "Verification"), plus the ones only a release needs:

   ```
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets --all-features -- -D warnings
   cargo test --workspace
   RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
   tools/check-asserts.sh
   tools/check-comments.sh
tools/strip-comments.py --self-test
   tools/check-text.sh
   tools/check-shape.sh
   tools/check-size.sh --self-test
   tools/release/size-dups.sh                # the duplicate budget (docs/size.md), on the build host of aarch64-unknown-linux-gnu
   cargo deny check                          # all four checks, advisories included
   tools/third-party-licenses.sh --check     # THIRD-PARTY-LICENSES is what the generator makes now
   tools/release/test-install.sh sh dash bash
   tools/release/test-sign.sh
   tools/release/test-formula.sh
   shellcheck install.sh tools/release/*.sh
   ```

   On Linux, on the release build of the commit that will be tagged, the explorations whole and the long orders of the chat ([promises.md](promises.md)
   says what they hold and what they do not):

   ```
   tools/explore/run.sh target/release/tongs --whole
   TONGS_ORDERS=4 cargo test -p tongs-cli --bin tongs orders:: -- --ignored --nocapture --test-threads 1
   cargo test -p tongs-tui --lib -- --ignored --nocapture --test-threads 1
   ```

5. **The signing secrets** are set in the repository's settings (Secrets and variables, Actions), and are still good:
   `MAC_CERT_P12_BASE64` and `MAC_CERT_PASSWORD` (the Developer ID Application certificate with its private key, a
   `.p12` export in base64, and its password), `NOTARY_KEY_ID`, `NOTARY_ISSUER_ID` and `NOTARY_KEY_P8_BASE64` (an App
   Store Connect API key, its two ids, and its `.p8` file in base64). Only the `sign` job reads them. A certificate has
   an end date and a key can be revoked: the run in the next step is what shows it before the tag does.
6. **A run of the workflow before the tag.** Start the `release` workflow by hand on the commit that will be tagged,
   with `sign` ticked:

   ```
   gh workflow run release.yml --ref main -f sign=true
   gh run list --workflow release.yml --limit 1          # then: gh run watch <id>
   ```

   Everything the tag runs except `attest` and `draft` runs in a real checkout then: `plan` (as a branch run it plans the
   manifest's version), `deny`, `notices`, all four builds, the two `sign` jobs and the two `verify-mac` jobs. Nothing is
   released and no draft is made; the signed archives are artifacts of the run. A green run shows:
   - in each `sign` job: `Authority=Developer ID Application: …` among the `codesign -dvv` lines, then the line
     `sign-mac: notarized: submission …, status Accepted` (it follows notarytool's own JSON answer), and last
     `sign-mac: … signed and notarized`; and what `spctl --assess --type execute` says of the binary, printed for you to
     read;
   - in each `verify-mac` job: the same Authority line, a `sandbox_machine` line that is not `unavailable` (the signed
     binary spawned `sandbox-exec`), and the smoke test passing on the signed binary.

   The run builds all four targets and waits for `deny` and `notices`, like the tag's run; only `attest` and `draft` are
   left out. A run without `sign` builds the unsigned archives only (artifacts named `unsigned-…`) and signs nothing.

   Then look at the signed archive as Gatekeeper sees a download, before the tag: from the run's page, download the
   artifact `tongs-aarch64-apple-darwin` in a browser, unpack it (the Finder, or `unzip` and `tar -xzf`), and do the
   check of section 5 on the binary.
7. **One archive by hand** if the build changed (`just package TARGET`; on Linux the glibc floor holds only in the
   `manylinux_2_28` container, `tools/release/in-container.sh`). The workflow does all four anyway.

## 2. The tag

```
git tag -a vX.Y.Z -m "tongs X.Y.Z"
git push origin vX.Y.Z
```

Pushing the tag is the decision to release. The `release` workflow runs, in this order:

| job | what it does, and what stops the release |
|---|---|
| `plan` | the tag must be `v` + the `Cargo.toml` version, the version must not be `0.0.0`, and `CHANGELOG.md` must have a section for it (`tools/release/plan.sh`); any other tag stops here, by name |
| `deny`, `notices` | every `cargo deny` check, advisories included; `THIRD-PARTY-LICENSES` is current |
| `linux` | `x86_64` and `aarch64` glibc archives, built and smoke-tested in a glibc 2.28 userland |
| `macos` | the `aarch64` archive, and the `x86_64` one built on it and smoke-tested through Rosetta; both unsigned, kept as `unsigned-…` artifacts |
| `sign` | the only job with the signing secrets, and it builds nothing: signs the `tongs` binary of each macOS archive (Developer ID, hardened runtime, secure timestamp), has Apple's notary service accept it, packs the archive again (`tools/release/sign-mac.sh`). A missing secret, a refused signature or an answer that is not `Accepted` fails the job by name and prints the service's log |
| `verify-mac` | no secrets: the signed archives, as a person gets them: strict verification, the Authority line, the runtime flag, and the smoke test on the signed binary |
| `attest` | `SHA256SUMS` of the four archives as they will be released (the signed macOS ones), and a signed build-provenance attestation for each archive and for `SHA256SUMS` (`contents: read`, `id-token: write`, `attestations: write`) |
| `draft` | checks the files against `SHA256SUMS` again, then `gh release create --draft` with the four archives, `SHA256SUMS`, `THIRD-PARTY-LICENSES` and the changelog section as the body (`contents: write`) |

A manual run of the workflow (`workflow_dispatch`, no tag) builds the same archives and keeps them as artifacts of that run, and
makes no release; ticking `sign` also signs and notarizes the two macOS archives and keeps the signed ones.

No job holds both the OIDC token and write access to the repository, and no job that builds holds a secret. An unsigned
macOS archive is never a release asset: the release takes `tongs-*` artifacts, and the macOS ones with that name come
only from `sign`. A wrong tag is removed with `git push --delete origin vX.Y.Z` and `git tag -d vX.Y.Z` before the next
one; a job that failed for a reason outside the code (a runner, a network, the notary service) is re-run from the
workflow's page.

A run started by hand (`workflow_dispatch`) builds the same archives and keeps them as artifacts of the run. It has no
attestation and no draft, and it signs only when `sign` is ticked.

## 3. Review the draft

The draft is visible to the maintainers only. Download its files and check them:

```
gh release download vX.Y.Z --repo midagedev/tongs --dir /tmp/tongs-draft     # or from the draft's page
cd /tmp/tongs-draft
sha256sum --check SHA256SUMS                                  # macOS: shasum -a 256 --check SHA256SUMS
for f in tongs-*.tar.gz SHA256SUMS; do gh attestation verify "$f" --repo midagedev/tongs; done
```

Then read the draft's page: four archives, `SHA256SUMS`, `THIRD-PARTY-LICENSES`, and a body equal to the changelog
section. Unpack the archive of each operating system on a machine of that kind and run `tongs --version`; it must print
the version and the first nine digits of the tagged commit (`SHOWN` in `crates/tongs-cli/build.rs`). On a Mac, run the
two checks of `docs/install.md` ("The macOS binaries are signed and notarized") on the unpacked binary.

## 4. Publish the release

Publish the draft on GitHub (its page, or `gh release edit vX.Y.Z --draft=false --repo midagedev/tongs`), and leave it
as the latest release: the install script reads `releases/latest/download/SHA256SUMS`. A draft's files are not public,
so the install script cannot be tested against a draft.

## 5. Smoke test the install

On a machine or container that has never had tongs, one of each kind the release supports. Not on the build machine.

```
# the script, latest and pinned
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh -s -- --version X.Y.Z
~/.local/bin/tongs --version
~/.local/bin/tongs doctor --help
```

For example a Debian container (install `curl` and `ca-certificates` first), a container whose `ldd --version` says 2.28
(the oldest C library the Linux archives ask for), and a Mac that has no Rust. `tongs --version` must print
`tongs X.Y.Z (COMMIT TARGET)`. The script must print the removal line, and `~/.local/bin` must hold nothing else. A
refusal here is a defect of the script, not of the release: fix `install.sh` on `main`.

**On a Mac, the macOS archive as a browser leaves it.** Download `tongs-X.Y.Z-aarch64-apple-darwin.tar.gz` from the
release page in a browser (Safari or Chrome, not `curl`), unpack it with the Finder or `tar -xzf` (on macOS 27, looked
at with a test archive, `tar -xzf` copies the archive's `com.apple.quarantine` to the files it unpacks), and:

```
xattr -l tongs-X.Y.Z-aarch64-apple-darwin/tongs        # shows com.apple.quarantine: the mark a browser sets
tongs-X.Y.Z-aarch64-apple-darwin/tongs --version        # must run, with no Gatekeeper dialog
```

The first run may need a network connection, because the notarization ticket is looked up online; whether it runs
offline is not something this page can say, and the first run of the workflow with the secrets is the first time it can
be seen. A dialog that says the developer cannot be verified means the signature or the notarization did not take: do
not announce the release, and read the `sign` job's log. Do the same on an Intel Mac, or through Rosetta, for the
`x86_64` archive.

## 6. Update the tap

The formula is `Formula/tongs.rb` in <https://github.com/midagedev/homebrew-tap>. It is written from the published
release's own `SHA256SUMS`, never by hand, with a clone of the tap beside this one:

```
gh release download vX.Y.Z --repo midagedev/tongs --pattern SHA256SUMS --dir /tmp/tongs-sums
tools/release/formula.sh X.Y.Z /tmp/tongs-sums/SHA256SUMS > ../homebrew-tap/Formula/tongs.rb
git -C ../homebrew-tap add Formula/tongs.rb
git -C ../homebrew-tap commit -m "tongs vX.Y.Z"
git -C ../homebrew-tap push
```

`formula.sh` stops with a named line, and prints nothing, unless the file lists exactly the four archives of that
version. The first release also adds a line for `brew install midagedev/tap/tongs` to the tap's `README.md`. Then, on a
Mac that has never had tongs: `brew install midagedev/tap/tongs`, `brew test tongs`, `tongs --version`, and
`brew audit --strict midagedev/tap/tongs`. The tap's other formulas are written by their repositories' release steps;
for tongs it is this section, until a step in the release workflow with a token that may push to the tap replaces it.

## If something is wrong afterwards

- **A bad release** is edited or deleted on GitHub, and a fixed one is the next patch version with the next tag. Do not
  move a tag that was pushed. Put the tap's formula back to the previous release (`git revert` its commit) while it is
  wrong.
- **A refused notarization** prints the notary service's log in the `sign` job. Fix what it names, and run the
  workflow again by hand with `sign` ticked before a new tag.
- **The install script** is not part of a release: it is `install.sh` on `main`, and a fix to it needs no tag.

## What is run where

| what | where it runs |
|---|---|
| fmt, clippy, tests on Linux x86_64 and aarch64 and on macOS, docs, `cargo deny`, notices, the release build and its smoke run | `ci` workflow, every pull request |
| shellcheck and the tests of `install.sh`, `sign-mac.sh` and `formula.sh` on Linux and macOS; actionlint on the workflows | `ci` workflow, every pull request |
| the archives, the signing and notarization, the attestations, the draft | `release` workflow, a tag (the signing also by hand, with `sign` ticked) |
| everything after the draft, and the tap | the maintainer, by this page |
