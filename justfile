# The checks of AGENTS.md "Verification". CI runs the same commands (.github/workflows/ci.yml).

# the commands every change passes before it is pushed; the scans first, each with its self-test, since each takes
# well under a second
check:
    tools/check-asserts.sh --self-test
    tools/check-asserts.sh
    tools/check-comments.sh --self-test
    tools/check-comments.sh
    tools/strip-comments.py --self-test
    tools/check-text.sh --self-test
    tools/check-text.sh
    tools/check-shape.sh --self-test
    tools/check-shape.sh
    tools/check-size.sh --self-test
    python3 tools/bench/harbor/report.py --self-test
    python3 tools/bench/harbor/tongs_command.py --self-test
    python3 tools/explore/explore.py --self-test
    python3 tools/explore/chat.py --self-test
    python3 tools/explore/checks.py --self-test
    python3 tools/explore/disk.py --self-test
    python3 tools/explore/hooks.py --self-test
    python3 tools/explore/images.py --self-test
    python3 tools/explore/pair.py --self-test
    python3 tools/explore/trust.py --self-test
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo test --workspace
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# every short order of model and server events, of a person's acts in the chat, of failing file operations, hooks, pictures and several at once, against a tongs binary, with no model (docs/explore.md); Linux only
explore BINARY:
    tools/explore/run.sh {{BINARY}}

# the duplicate budget of the release binary (docs/size.md, "The duplicate budget"): an unstripped second build, Linux only
size-dups:
    tools/release/size-dups.sh

# Every wall budget of design §12 is an `#[ignore]`d test whose name ends in `inside_the_budget`. It prints its p50 and
# p99 and fails past ten times its budget. A time is what the machine did on one run, so a budget gates nothing: this is
# not part of `check` and CI has no step for it, and what a budget stands for is counted in `cargo test --workspace`.
# the wall budgets, on request, one test at a time, on a quiet machine (not a gate)
budgets:
    cargo test --workspace -- --ignored --nocapture --test-threads=1 inside_the_budget

# Needs cargo-deny; a release binary works, `cargo install` needs a rustc newer than the pin. The advisory check fetches
# RustSec's database.
# the dependency policy of deny.toml: licences, advisories, bans and sources
deny:
    cargo deny check

# Needs cargo-about (`tools/third-party-licenses.sh --install`). Commit the file with any change to the dependency tree.
# regenerate THIRD-PARTY-LICENSES from Cargo.lock
notices:
    tools/third-party-licenses.sh

# CI and the release workflow run this.
# fail if THIRD-PARTY-LICENSES is not what `just notices` makes now
notices-check:
    tools/third-party-licenses.sh --check

# The release workflow does the same on every target; the archive lands in dist/ (see tools/release/package.sh). On Linux
# the glibc floor holds only in an old-glibc userland: tools/release/in-container.sh.
# build, pack and smoke-test the release archive of one target triple
package TARGET:
    tools/release/package.sh {{TARGET}}

# The tests of install.sh (the dry run for every target, the refusals, a real install from a fake release), under each
# shell named; none named is `sh`. shellcheck on it and on the release scripts is `shellcheck install.sh tools/release/*.sh`.
# install.sh's tests, e.g. `just install-test sh dash bash`
install-test *SHELLS:
    tools/release/test-install.sh {{SHELLS}}

# The tests of the macOS signing script (stubs for codesign and notarytool) and of the Homebrew formula's generator.
# the tests of tools/release/sign-mac.sh and tools/release/formula.sh
release-scripts-test:
    tools/release/test-sign.sh
    tools/release/test-formula.sh

# format the tree
fmt:
    cargo fmt --all
