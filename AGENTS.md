# AGENTS.md — tongs

An agent harness in Rust: a library a desktop app links (`tongs-core`), the `tongs` command (`tongs-cli`) and an ACP
agent on the same core. It works with any OpenAI-compatible chat endpoint and takes cheaper paths on a server that
offers more (bloomery first). This file is the working contract for everyone who changes the code, people and their
agents alike. The design is `docs/design.md`; the code-shape rules are `docs/rust-quality.md` (R1–R39).

## Never

- **Never write `unsafe`.** Every crate root has `#![forbid(unsafe_code)]` (R1).
- **Never `unwrap`, `expect`, `panic!`, `assert!`, `todo!` or `unimplemented!` outside tests.** A failure is a named
  error variant a caller can match (R2, R3).
- **Never fall back silently.** A refused fast path (a cache refusal, a missing capability, an engine error the harness
  routes around) emits a named event, and the plain path runs where the host can see it (R4).
- **Never change what a request sends without a named break.** A change to the wire function, the header, the tool
  order, the history policy, compaction or context notes updates the recorded prefix test and `PREFIX_MOVES` in the
  same change (R22, design §4.3, §15.2).
- **Never let the default test suite reach an engine or the network.** It runs on the fake server; live tests are
  `#[ignore]` and read `TONGS_ENDPOINT`.
- **Never run a model-chosen command on your own machine in a test.** Those scripts are `#[ignore]` and run only in the
  VM lane (`tools/vm/`, design §15.5); the default suite runs `shell` on fixed commands in a temporary directory.
- **Never write a number you did not measure.** Mark it [m: source], [d], [r: source] or [u], as `docs/design.md` does.
- **Never add global state.** No mutable statics, no `thread_local!`, no environment reads in `tongs-core` (R18).
- **Never add a dependency without its licence and a one-line reason** in the change (MIT, Apache-2.0, BSD, ISC, Zlib or
  Unicode; R35).
- **Never commit a fixture with a local path, a user or machine name, a credential or a real conversation.**

## Verification

Every change, before it is pushed (seconds to a few minutes):

    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo test --workspace
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

CI runs the same four on every pull request, and `cargo deny check licenses` from M0 (R35). Then a review round on the
diff, by another agent or person, reported as `path:line — R-number — one line — size` (R39); a change is not merged
with an open finding that has no disposition.

Opt-in, never in CI: `TONGS_ENDPOINT=http://host:port cargo test --workspace -- --ignored` runs the live scripts on a
real server. A change to an adapter or to the cache policy runs them on bloomery and on `llama-server` and pastes the
re-read table (`prompt cached reread floor verdict`) into its description.

## Commands

    cargo build --workspace                    # build
    cargo test -p tongs-core                   # one crate
    cargo test -p tongs-core --test prefix     # the recorded prefix test (from M1)
    tongs probe --endpoint URL [--slack]       # what an engine declares and what a probe finds (from M1)
    tongs run --endpoint URL --script FILE     # one session, one outcome line a turn (from M0)
    tongs chat | tongs sessions | tongs acp    # line chat, journals, the ACP agent on stdio (M1, M2)

## Layout

The three crates exist as a frame (lints, CI, the fake server); M0 fills `tongs-core`.

    crates/tongs-core/   journal and tree, wire function, engine contract and adapters, outcomes, cache policy,
                         loop, tools, approval and work folder, compaction, jobs, events
    crates/tongs-cli/    the `tongs` command and `tongs acp` (the ACP agent)
    crates/tongs-fake/   the fake OpenAI-compatible server with a real prefix model; tests only, not published
    tests/scripts/       session scripts for `tongs run` and the live tests
    docs/                design.md, rust-quality.md

## Conventions

- **The journal is the truth.** Engine states are copies of path prefixes that may vanish; every request can be rebuilt
  from the journal (design §3.3, D1).
- **Capabilities are facts per engine key** (endpoint, served model, backend), each with its source. Code branches on a
  fact, never on a server's name or URL (design §4.2).
- **Common code first.** One owner per concept: the wire function, the prefix digest, the capability set, the error
  enums. An adapter holds only what its server's protocol forces.
- **Async is tokio.** A trait a host holds as `dyn` returns `BoxFuture`. Every public async function has a
  `# Cancel safety` doc section (R17).
- **Comments say what is true now.** A constant chosen from a measurement carries `// PIN(YYYY-MM-DD):` and its source
  (R21). No `TODO` without a tracker item.
- **English** in code, docs and commit messages. A change made with AI help says so in its description.
- **Small commits, one axis each** (R37); a refactor never shares a commit with a behaviour change (R38).
