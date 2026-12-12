# Installing tongs

There are four ways to get the `tongs` command. Every way ends with `tongs --version` and, to see that it can reach your
server, `tongs doctor`.

The releases are listed at <https://github.com/midagedev/tongs/releases>. **This page is true before and after the first
release exists.** While that page lists no release, there is nothing to download: the install script stops with
`no_release`, the archive URLs answer 404, and Homebrew has no `tongs` formula to install (it is added to the tap when a
release is out). Build from source (the last way) until a release is listed.

| way | what it needs | what you get |
|---|---|---|
| [the install script](#1-the-install-script) | a POSIX shell, `curl` or `wget`, `tar`, and `sha256sum`, `shasum` or `openssl` | the release archive of your machine, checked against the release's `SHA256SUMS`, one binary in one folder |
| [an archive by hand](#2-an-archive-by-hand) | the same tools, and the GitHub CLI `gh` if you verify the attestation | the same archive, checked by you against the checksums and the build provenance |
| [Homebrew](#3-homebrew) | Homebrew, on macOS or Linux | the same archive, installed and updated by `brew` |
| [build from source](#4-build-from-source) | Rust 1.93 or newer, `git` and a C compiler | a build made on your machine, **not the same binary** as the archive's (read the section) |

## What a release holds

Four archives, one for each machine tongs is built for, `SHA256SUMS`, and `THIRD-PARTY-LICENSES`:

| archive for | needs |
|---|---|
| `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | glibc 2.28 or newer |
| `aarch64-apple-darwin`, `x86_64-apple-darwin` | macOS 11 or newer |

glibc 2.28 is the oldest C library a Linux archive asks for: it is built and run in a glibc 2.28 userland, and the
release script refuses a binary that needs a newer symbol. `ldd --version` tells you the glibc of a machine; the
install script reads it and refuses by name below 2.28. There is no archive for musl (Alpine) and none for Windows: the
`shell` tool and MCP servers are not supported there. On those, build from source.

Each archive holds the `tongs` binary, `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES`. Each archive and
`SHA256SUMS` carry a signed build-provenance attestation made by the release workflow, which says which commit and
which workflow run built the file (`gh attestation verify`, below). The Linux binaries are not otherwise signed.

### The macOS binaries are signed and notarized

The `tongs` binary in a macOS archive is signed with a Developer ID Application certificate, with the hardened runtime
and a secure timestamp, and Apple's notary service has accepted it. The signature is made before the archive is packed,
so the checksums and the attestation are of the signed archive. Two things follow from the binary being a bare
command-line program and not an app:

- **The notarization ticket cannot be stapled to it.** It stays with Apple, and Gatekeeper looks it up online the first
  time a copy that a browser downloaded is opened, so that first run may need a network connection. A file fetched with
  `curl`, the tool of the install script, carries no `com.apple.quarantine` attribute (looked at on macOS 27), and the
  first-run check is for files that have it.
- **`codesign` is the check, not `spctl`.** On a copy of the binary:

  ```
  codesign --verify --strict --verbose=2 tongs
  codesign -dvv tongs 2>&1 | grep -E '^(Authority|TeamIdentifier|CodeDirectory)'
  ```

  The first prints `tongs: valid on disk` and `tongs: satisfies its Designated Requirement` and exits 0. The second
  must show an `Authority=Developer ID Application: …` line, the same `TeamIdentifier=` on every release, and a
  `CodeDirectory` line whose flags name `runtime`. `spctl --assess` is built to judge apps and installers; what it says
  about a bare command-line binary is not something this page promises, and the release workflow prints it into its log
  for a person to read.

## 1. The install script

```
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh
```

A version other than the latest, and a look at what would happen without doing it:

```
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh -s -- --version 0.1.0
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh -s -- --dry-run
```

To read the script before it runs, save it (`curl -fsSLO <the URL>`), read it, and run `sh install.sh`. It is one shell
function called on its last line, so a download cut short runs nothing.

What it does, in order:

1. Works out the machine's target from `uname` and, on Linux, from `ldd --version` (glibc 2.28 or newer, else it stops).
2. Downloads the release's `SHA256SUMS` (the latest release's, or `--version`'s) and finds the archive of that target in
   it.
3. Downloads the archive and compares its SHA-256 with the line in `SHA256SUMS`. A mismatch stops it before anything is
   unpacked or written (`checksum_mismatch`). A machine with no `sha256sum`, `shasum` or `openssl` is refused: the check
   is never skipped.
4. Unpacks only the `tongs` binary into a temporary folder and runs `tongs --version` there. A binary that does not run
   here stops it (`binary_does_not_run`).
5. Copies the binary to `${TONGS_INSTALL_DIR:-$HOME/.local/bin}/tongs` (the folder is made if it is missing), replacing
   a `tongs` already there in one rename, and prints what it did and how to remove it.

What it never does: use `sudo`, edit a shell startup file, or write anywhere but that one file, the folder if it had to
be made, and its temporary folder. If the folder is not on your `PATH` it says so and leaves the rest to you. Every
refusal starts with a name (`unsupported_libc`, `unsupported_os`, `unsupported_arch`, `no_release`,
`no_archive_for_target`, `checksum_mismatch`, `binary_does_not_run`, `install_dir_not_writable`, `no_download_tool`,
`no_checksum_tool`) and exits non-zero. `sh install.sh --help` has the options.

The checksum proves that the archive is the file the release lists and that the download was not damaged. It does not
prove who built it, because whoever can change the archive on the release can change `SHA256SUMS` beside it. For that,
verify the attestation (next section).

## 2. An archive by hand

Pick the target of your machine from the table above, then:

```
VERSION=0.1.0
TARGET=x86_64-unknown-linux-gnu
BASE=https://github.com/midagedev/tongs/releases/download/v$VERSION
curl -fsSLO "$BASE/tongs-$VERSION-$TARGET.tar.gz"
curl -fsSLO "$BASE/SHA256SUMS"
grep " tongs-$VERSION-$TARGET.tar.gz\$" SHA256SUMS | sha256sum --check     # macOS: shasum -a 256 --check
gh attestation verify "tongs-$VERSION-$TARGET.tar.gz" --repo midagedev/tongs
tar -xzf "tongs-$VERSION-$TARGET.tar.gz"
install -m 755 "tongs-$VERSION-$TARGET/tongs" ~/.local/bin/tongs               # or any folder on your PATH
tongs --version
```

`sha256sum --check` must print `OK`. `gh attestation verify` asks GitHub for the attestations of that file's digest,
checks their signatures, and checks that they were made by a workflow of the repository `midagedev/tongs`; it exits
non-zero otherwise. `gh attestation verify --help` lists stricter checks, such as pinning the workflow file or the tag.
The attestation of `SHA256SUMS` is checked the same way.

`--version` prints `tongs VERSION (COMMIT TARGET)`. On macOS a file downloaded by a browser is marked as downloaded; the
signature and the notarization (above) are what let the system open it. If it still stops the binary, `xattr -d
com.apple.quarantine tongs` removes the mark once the checksum matches.

## 3. Homebrew

```
brew install midagedev/tap/tongs
```

The formula is in the tap <https://github.com/midagedev/homebrew-tap>; the full name taps it first. It installs the
release archive of your OS and CPU, and Homebrew checks the download against the formula's SHA-256, which is the one in
the release's `SHA256SUMS`. It works on macOS and on Linux (a Linux machine needs the glibc of the table above).
`brew upgrade tongs` takes a new release once the tap has it, and `brew uninstall tongs` removes it.

The tap is updated by the maintainer after a release is published, so a release is out a little before `brew` offers
it; the install script and the archives are there at once. Homebrew's own repository has no formula named `tongs` (looked
up on 2026-12-12); the full name above means this one whatever is added there later.

## 4. Build from source

```
cargo install --locked --git https://github.com/midagedev/tongs tongs-cli
```

This builds the repository's default branch; add `--tag v0.1.0` for a release. It was run from a local copy of the tree
and a folder outside it, with the default toolchain of the machine (Rust 1.99.1), and it built with the repository's
release profile (fat LTO, one codegen unit, stripped symbols, overflow checks on), installed `~/.cargo/bin/tongs`, and
`tongs --version` printed the commit and the target. `--locked` builds with the dependency versions of the repository's
`Cargo.lock`; without it cargo takes the newest that fit.

The compiler is the one your `cargo` has, not the one the repository pins, and the build paths are not remapped, so it
is not the same file as the archive's binary. To build as the archives are built, use a checkout:

```
git clone https://github.com/midagedev/tongs && cd tongs
cargo build --release --locked -p tongs-cli
./target/release/tongs --version
```

`rust-toolchain.toml` pins the Rust version and rustup installs it. `just package TARGET` makes the archive of a target
as the release does (on Linux the glibc floor holds only inside `tools/release/in-container.sh`). Remove a `cargo
install` build with `cargo uninstall tongs-cli`.

tongs is not published to crates.io: the name `tongs` there belongs to another project, and every crate here says
`publish = false`.

## Where tongs keeps its files, and removing it

Installing puts one file on your machine, the `tongs` binary: `$TONGS_INSTALL_DIR/tongs` or `~/.local/bin/tongs` for the
script, the folder you chose for an archive, Homebrew's `bin` for `brew`, `~/.cargo/bin/tongs` for `cargo install`.
Removing tongs is deleting that file (`brew uninstall tongs` and `cargo uninstall tongs-cli` for those ways). Running it
creates two more places, which removing the binary leaves:

- **The config file**, which only exists if you made one (`tongs config --init` writes a starter): `--config FILE`, else
  `$TONGS_CONFIG`, else `$XDG_CONFIG_HOME/tongs/config.json`, else `~/.config/tongs/config.json` (on macOS too). `tongs
  config` prints the place as `config_path`.
- **The state directory**: `--state-dir DIR`, else `$XDG_DATA_HOME/tongs` or `~/.local/share/tongs` on Linux, and
  `~/Library/Application Support/tongs` on macOS. Under it, `sessions/<id>/journal.jsonl` is each session,
  `sessions/history/` is the prompts you typed, and `memory/` is the notes the model kept. These are plain text and hold
  everything the model read and every command's output (`SECURITY.md`, "What tongs keeps, and where"). Delete the
  directory when you want them gone, at the place you use: `rm -rf ~/.local/share/tongs` (Linux), `rm -rf
  ~/Library/Application\ Support/tongs` (macOS).

The installer touches neither place. It reads no config file and no environment variable of tongs's own, only
`TONGS_INSTALL_DIR`.

## Seams of the install script

For the script's own tests and for a mirror, not for a person installing: `TONGS_INSTALL_UNAME_S`,
`TONGS_INSTALL_UNAME_M` and `TONGS_INSTALL_LIBC` give the machine instead of asking it, and `TONGS_INSTALL_BASE_URL`
replaces the releases address (`https://github.com/midagedev/tongs/releases`, with `download/vX.Y.Z/` and
`latest/download/` below it; a `file://` address works with `curl`). `tools/release/test-install.sh` runs the script
against a fake release with them.
