# AGENTS.md — tongs

An agent harness in Rust: a library a desktop app links (`tongs-core`), the `tongs` command (`tongs-cli`) and an ACP
agent on the same core. It works with any OpenAI-compatible chat endpoint and takes cheaper paths on a server that
offers more (bloomery first). This file is the working contract for everyone who changes the code, people and their
agents alike. The design is `docs/design.md`; the code-shape rules are `docs/rust-quality.md` (R1–R41).

## Never

- **Never write `unsafe`.** Every crate root has `#![forbid(unsafe_code)]` (R1).
- **Never `unwrap`, `expect`, `panic!`, `assert!`, `todo!`, `unimplemented!` or `unreachable!` outside tests**, in
  `tongs-fake` too. A failure is a named error variant a caller can match (R2, R3).
- **Never fall back silently.** A refused fast path (a cache refusal, a missing capability, an engine error the harness
  routes around) emits a named event, and the plain path runs where the host can see it (R4).
- **Never change what a request sends without a named break.** A change to the wire function, the header, the tool
  order, the projection, compaction or context notes bumps the wire version, adds a `PREFIX_MOVES` entry and
  re-records the goldens under `tests/golden/` in the same change (R22, design §3.4, §15.2).
- **Never let the default test suite reach an engine or the network.** It runs on the fake server. Live tests are
  `#[ignore]` and refuse by name (`live_gate_closed`) without `TONGS_LIVE=1` and `TONGS_ENDPOINT` (design §15.4).
- **Never run a model-chosen command on your own machine in a test.** Those tests live in `tongs-cli`'s `vm` target, are
  `#[ignore]`, and refuse by name (`vm_guest_only`) without `TONGS_VM_GUEST=1`, which only the VM lane's guest sets;
  the test harness refuses a session that lists `shell` on a real engine outside the guest (design §15.4, §15.5).
  The default suite runs `shell` on fixed commands in a temporary directory.
- **Never hand `shell` the whole environment.** It gets the variables the session lists and those named by
  `--pass-env`, never an API key by default (design §7.5).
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
    tools/check-asserts.sh                     # from M0: no `assert!` outside tests (R2)

CI runs the same on every pull request, and `cargo deny check licenses` from M0 (R35). Then a review round on the
diff, by another agent or person, reported as `path:line — R-number — one line — size` (R39); a change is not merged
with an open finding that has no disposition.

Opt-in, never in CI: `TONGS_LIVE=1 TONGS_ENDPOINT=http://host:port cargo test -p tongs-cli --test live -- --ignored`
runs the live scripts on a real server. A change to an adapter or to the cache policy runs them on bloomery and on
`llama-server` and pastes the lines (`turn prompt cached reread floor verdict end`, design §11.2) into its description.
Model-chosen commands run only through the VM lane: `tools/vm/remote.sh test -- --test vm -- --ignored`.

## Commands

    cargo build --workspace                    # build
    cargo test -p tongs-core                   # one crate
    cargo test -p tongs-cli --test prefix      # the prefix test: in-run checks and goldens (from M0)
    tongs run --endpoint URL --script FILE     # one session, one line a model turn (from M0)
    tongs probe --endpoint URL [--reuse]       # the EngineId and each fact with its source (from M1)
    tongs chat | tongs sessions | tongs acp    # line chat, journals, the ACP agent on stdio (M1, M1, M2b)

## Layout

The three crates exist as a frame (lints, CI, the fake server); M0 fills `tongs-core`.

    crates/tongs-core/   journal and tree, wire function, engine contract and adapters, outcomes, cache policy,
                         loop, tools, approval and work folder, compaction, jobs, events
    crates/tongs-cli/    the `tongs` command and `tongs acp` (the ACP agent)
    crates/tongs-fake/   the fake OpenAI-compatible server with a real prefix model; used only by tests, not
                         published, and under every library rule (R2, R16)
    tests/scripts/       session scripts for `tongs run` and the live tests (`m0.txt`, design §15.3)
    tests/golden/        the request bodies each script sends on the fake, compared byte for byte (design §15.2)
    tools/               `check-asserts.sh` (from M0); `vm/`, the VM lane (design §15.5)
    docs/                design.md, rust-quality.md

## Conventions

- **The journal is the truth.** Engine states are copies of path prefixes that may vanish; every request can be rebuilt
  from the journal (design §3.3, D1).
- **Capabilities are facts per EngineId** (backend, served model, model fingerprint), never per URL or port, each with
  its source. Code branches on a fact, never on a server's name or URL (design §4.2).
- **Common code first.** One owner per concept: the wire function, the prefix digest, the capability set, the error
  enums. An adapter holds only what its server's protocol forces.
- **Async is tokio.** A trait a host holds as `dyn` returns `BoxFuture`. Cancellation is by token; every public async
  function has a `# Cancel safety` doc section for the token and for a drop, each tested (R17, design §6.2).
- **Comments say what is true now.** A constant chosen from a measurement carries `// PIN(YYYY-MM-DD):` and its source
  (R21). No `TODO` without a tracker item.
- **English** in code, docs and commit messages. A change made with AI help says so in its description.
- **Small commits, one axis each** (R37); a refactor never shares a commit with a behaviour change (R38).
