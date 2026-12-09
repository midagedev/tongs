# The checks of AGENTS.md "Verification". CI runs the same commands (.github/workflows/ci.yml).

# the four commands every change passes before it is pushed
check:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo test --workspace
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# licences of the dependency tree against deny.toml (needs cargo-deny; a release binary works, `cargo install` needs a
# rustc newer than the pin)
deny:
    cargo deny check licenses

# format the tree
fmt:
    cargo fmt --all
