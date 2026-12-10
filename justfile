# The checks of AGENTS.md "Verification". CI runs the same commands (.github/workflows/ci.yml).

# the commands every change passes before it is pushed; the grep for R2 first, with its self-test, since it takes
# well under a second
check:
    tools/check-asserts.sh --self-test
    tools/check-asserts.sh
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo test --workspace
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# Every wall budget of design §12 is an `#[ignore]`d test whose name ends in `inside_the_budget`. It prints its p50 and
# p99 and fails past ten times its budget. A time is what the machine did on one run, so a budget gates nothing: this is
# not part of `check` and CI has no step for it, and what a budget stands for is counted in `cargo test --workspace`.
# the wall budgets, on request, one test at a time, on a quiet machine (not a gate)
budgets:
    cargo test --workspace -- --ignored --nocapture --test-threads=1 inside_the_budget

# licences of the dependency tree against deny.toml (needs cargo-deny; a release binary works, `cargo install` needs a
# rustc newer than the pin)
deny:
    cargo deny check licenses

# format the tree
fmt:
    cargo fmt --all
