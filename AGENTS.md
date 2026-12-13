# AGENTS.md — tongs

An agent harness in Rust: a library a desktop app links (`tongs-core`), the terminal UI (`tongs-tui`) and the `tongs`
command (`tongs-cli`) over both. It works with any OpenAI-compatible chat endpoint. This file is the working contract
for everyone who changes the code, people and their agents alike. What the program does is in `README.md`, which maps the
files of `docs/`; the design is `docs/design.md` (part of it is not built: `docs/features.md` says which); the code-shape
rules are `docs/rust-quality.md` (R1–R43); the size, speed and memory patterns are `docs/optimization.md`.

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
- **Never run a model-chosen command on your own machine in a test.** The default suite runs `shell` on fixed commands
  in a temporary directory. A test that lets a model choose the command belongs in the VM lane (`tools/vm/`, design
  §15.5), whose guest sets `TONGS_VM_GUEST=1`. No such test exists yet, and nothing in the code refuses a run outside
  the guest, so the rule is held by review.
- **Never hand `shell` the whole environment.** It gets a short fixed list of variables (`SECURITY.md` has it) and the
  names the person lists by `--shell-env` or the config file's `shell_env`, one name each; never a pattern, never "all",
  never a value in a record (design §7.5). tongs's own environment holds only what a library reads, and the CLI starts a
  program of the person's through `launch::person_command`, never by inheritance (design §7.5).
- **Never open a file tool's path by its name.** A path a tool got from the model is opened through `workfolder::beneath::Dir`
  (a descriptor of the granted folder, nothing followed), never with `std::fs` or `tokio::fs` on `WorkPath::as_path()`: a
  name checked is not the place used later (design §7.4).
- **Never land a change that takes a released target's binary to 10 MB or more; a feature round states the size before
  and after.** The limit is 10,000,000 bytes of the unpacked `tongs` file on every target; `tools/check-size.sh` holds it
  in CI and in the release workflow (R43, `docs/size.md`).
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
    tools/check-asserts.sh                     # no `assert!` outside tests (R2)
    tools/check-size.sh --self-test            # the size gate's own plants (R43)

A change that adds code or a dependency also builds the release binary (`cargo build --release --locked -p tongs-cli`),
runs `tools/check-size.sh target/release/tongs`, and puts the size before and after in its description (R43).
CI runs the same on every pull request, and `cargo deny` (R35). A change to `install.sh`, to `tools/check-size.sh` or to `tools/release/` also
runs `tools/release/test-install.sh sh dash bash`, `tools/release/test-sign.sh`, `tools/release/test-formula.sh` and
`shellcheck install.sh tools/check-size.sh tools/release/*.sh`; CI runs all four, and `actionlint` on the workflows. Then a review round on
the diff, by another agent or person, reported as `path:line — R-number — one line — size` (R39); a change is not merged
with an open finding that has no disposition.

Opt-in, never in CI: `TONGS_LIVE=1 TONGS_ENDPOINT=http://host:port cargo test -p tongs-cli --test live -- --ignored`
runs the live scripts on a real server. A change to the engine adapter or to the reuse verdicts runs them on bloomery
and on `llama-server` and pastes the lines (`turn prompt cached reread floor verdict end`) into its description;
`tools/live/` starts those servers. The VM lane (`tools/vm/README.md`) is the other opt-in check: it runs the whole
workspace's tests in a disposable guest.

## Commands

    cargo build --workspace                    # build
    cargo test -p tongs-core                   # one crate
    cargo test -p tongs-cli --test prefix      # the prefix test: in-run checks and goldens
    tongs run --endpoint URL --script FILE     # one session, one line a model turn
    tongs chat | tongs sessions | tongs config # the chat, the journals, the config file (`tongs --help` has all)

## Layout

    crates/tongs-core/   journal and tree, wire function, engine contract and adapter, outcomes and reuse verdicts,
                         run loop, tools, approval and work folder, compaction, MCP client, events
    crates/tongs-tui/    the terminal UI as a pure crate: events in, frames out (composer, transcript, cards, meter)
    crates/tongs-cli/    the `tongs` command: argument parser, help, config file, the chat's controller and terminal
    crates/tongs-fake/   the fake OpenAI-compatible server with a real prefix model; used only by tests, not
                         published, and under every library rule (R2, R16)
    tests/scripts/       session scripts for `tongs run` and the live tests (`m0.txt`, design §15.3)
    tests/golden/        the request bodies each script sends on the fake, compared byte for byte (design §15.2)
    tests/mcp/           the stand-in MCP server and the numbers its tests read
    tests/shapes/        real servers' response shapes, captured by `tools/live/capture.sh`
    tools/               `check-asserts.sh`, `check-size.sh`; `live/`, real servers for the live tests; `vm/`, the VM lane; `bench/`,
                         the size and speed measurements; `release/`, the release archive, signing,
                         Homebrew-formula and install-script scripts
    docs/                what the program does, how it is built and what is planned, one file each

## Conventions

- **The journal is the truth.** Engine states are copies of path prefixes that may vanish; every request can be rebuilt
  from the journal (design §3.3, D1).
- **Capabilities are facts per EngineId** (backend, served model, model fingerprint), never per URL or port, each with
  its source. Code branches on a fact, never on a server's name or URL (design §4.2).
- **Common code first.** One owner per concept: the wire function, the prefix digest, the capability set, the error
  enums. An adapter holds only what its server's protocol forces.
- **Async is tokio.** A trait a host holds as `dyn` returns `BoxFuture`. Cancellation is by token; every public async
  function has a `# Cancel safety` doc section for the token and for a drop, each tested (R17, design §6.2).
- **Size, speed and memory discipline** (`docs/optimization.md`). Route blocking pool work through the existing
  type-erased helpers (`DirStore::blocking`, `tools::support::blocking`, `chat::runtime::run_blocking`) and always drop
  any captured lock guard before waking a `oneshot` sender. Use `crate::sort::{by, by_key, ord}` instead of
  `slice::sort*` in `tongs-core` and `tongs-tui`. Keep `Tree::Slot` packed (`<= 80 B`), flag any new policy/side event
  that must survive entry shedding, hold only `Weak` handles in `panic = "abort"` cleanup hooks, and keep `tongs-tui`
  and `tongs-core` at `opt-level = "s"` (never `"z"`).
- **Comments say what is true now.** A constant chosen from a measurement carries `// PIN(YYYY-MM-DD):` and its source
  (R21). No `TODO` without a tracker item.
- **English** in code, docs and commit messages. A change made with AI help says so in its description.
- **Small commits, one axis each** (R37); a refactor never shares a commit with a behaviour change (R38).
