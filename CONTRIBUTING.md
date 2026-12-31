# Contributing to tongs

Thank you for looking. This page says how a change is checked here and what a pull request must show. The working
contract, for people and agents alike, is [`AGENTS.md`](AGENTS.md); the reasons behind the code are in
[`docs/design.md`](docs/design.md); the code-shape rules (R1 to R42) are in [`docs/rust-quality.md`](docs/rust-quality.md).
Read `AGENTS.md` first: its "Never" list is short and every item in it fails a review.

## Contributions made with agents are welcome

Use a coding agent for the code, the issue or the pull request, as much as you
like. Point it at [`AGENTS.md`](AGENTS.md) first. The bar is the same as for
any other change: it does what the description says, and the checks below were
really run.

## Before you start

- For a bug, open an issue with the template. For a feature, open an issue first and say what you want to do; a change
  that nobody asked for is the likeliest to wait.
- `docs/features.md` lists what exists and what does not, and `docs/ideas.md` holds what is planned and not built.
- A security problem does not go in a public issue: see [`SECURITY.md`](SECURITY.md).
- Everyone who takes part follows [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

## Build and check

The toolchain is the one `rust-toolchain.toml` pins; rustup installs it by itself. Before you push, from the root of the
repository:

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
```

The `tools/check-*.sh` lines are scans of the files: `assert!`, `panic!`, `unwrap()` and the like outside tests and the
line rules no lint sees (R2 and others), the comment policy (R44), private details and TODOs, and the manifests and lint
wiring. Each takes
`--self-test`, which plants a violation and must fail on it; `just check` runs them all. CI runs the same on every
pull request, on Linux and on macOS, and `cargo deny` (licences, bans and sources fail the run, advisories only warn;
the rules are in `deny.toml`). The default tests run on the fake server in `crates/tongs-fake`: they reach no engine and no network, and
they run no command that a model chose.

The live tests are the opt-in check on a real server. They are marked `#[ignore]` and refuse by name without
`TONGS_LIVE=1` and `TONGS_ENDPOINT`:

```
TONGS_LIVE=1 TONGS_ENDPOINT=http://host:port cargo test -p tongs-cli --test live -- --ignored
```

`tools/live/README.md` says how to start a local server for them. A change to the engine adapter or to the reuse
verdicts runs them on a real server and pastes the lines they print (`turn prompt cached reread floor verdict end`) into
its description; say which server and build you ran.

## What a pull request must show

- **What and why**, in the description, and the output of the commands above.
- **A test for the behaviour**, one that fails without the change. A change to what a request sends (the wire function,
  the header, the tool order, the projection, compaction, the context notes) bumps the wire version, adds a
  `PREFIX_MOVES` entry in `crates/tongs-core/src/wire.rs` and re-records the goldens under `tests/golden/`, in the same
  change (R22, which names one exception).
- **One axis per commit.** A refactor never shares a commit with a behaviour change (R37, R38).
- **No new dependency** unless the description names its licence (MIT, Apache-2.0, BSD, ISC, Zlib or Unicode) and says in
  one line why it is needed (R35).
- **No silent fallback and no panic outside tests.** An input that is undefined gets a named error. A refused fast path
  emits a named event and the plain path runs where the user can see it.
- **No fixture with a local path, a user or machine name, a credential or a real conversation.**
- **No number you did not measure.** A number in the docs or in a comment says where it came from: `docs/design.md` marks
  each as measured, derived, reported or unknown, and a constant chosen from a measurement carries `// PIN(YYYY-MM-DD):`
  and its source (R21).
- **English** in code, docs and commit messages. If you made the change with AI help, say so in the description.

## Review

A reviewer reads one crate at a time and reports each finding as `path:line — R-number — one line — size`, without
fixing code (R39). A change is not merged while a finding has no disposition: fixed in this change, a tracker item, or
rejected with a reason.

## Licence

tongs is MIT licensed (`LICENSE`). A contribution is accepted under the same licence.
