# AGENTS.md — tongs

An agent harness in Rust: a library a desktop app links (`tongs-core`), the terminal UI (`tongs-tui`) and the `tongs`
command (`tongs-cli`) over both. It works with any OpenAI-compatible chat endpoint. This file is the working contract
for everyone who changes the code, people and their agents alike. What the program does is in `README.md`, which maps the
files of `docs/`; the design is `docs/design.md` (part of it is not built: `docs/features.md` says which); the code-shape
rules are `docs/rust-quality.md` (R1–R44); the size, speed and memory patterns are `docs/optimization.md`.

## Never

A machine holds these: its check fails the change, and the R-number's text is in `docs/rust-quality.md`.

| Never | Held by |
|---|---|
| Write `unsafe` (R1) | `unsafe_code = "forbid"`; `tools/check-shape.sh` |
| `unwrap`, `expect`, `panic!`, `assert!`, `todo!`, `unimplemented!`, `unreachable!` outside tests, `tongs-fake` too (R2, R3) | the failure lints; `tools/check-asserts.sh` |
| Change what a request sends without a named break (R22) | `crates/tongs-cli/tests/prefix.rs` |
| Run a live test without `TONGS_LIVE=1` and `TONGS_ENDPOINT` (design §15.4) | `#[ignore]`; `live_gate_closed` in `crates/tongs-cli/tests/live.rs` |
| Hand `shell` the whole environment: it gets a fixed list and the names a person lists, never a pattern, "all" or a value in a record; a person's program starts through `launch::person_command` (design §7.5) | `crates/tongs-cli/tests/environment.rs`; `clippy.toml` |
| Take a released target's binary to 10 MB (R43) | `tools/check-size.sh` |
| Raise the duplicate budget (bytes of tongs functions in more than three copies) without a dated `PIN` | `tools/release/size-dups.sh`, a step of the release checklist (a second build, not run by CI) |
| Add global state (R18) | `clippy.toml`; `tools/check-asserts.sh` |
| Add a dependency without its licence and a one-line reason (R35) | `cargo deny`; `tools/check-shape.sh` |
| Write a comment that is not one `WHY:` line, a `SAFETY:` note or a dated `PIN(`; write any doc comment (R44) | `tools/check-comments.sh` (strict) |
| Commit a local path with a person's name, a tailnet host, a private address or a credential; leave a `TODO` without `(#123)` | `tools/check-text.sh` |

Held by review:

- **Never fall back silently.** A refused fast path (a cache refusal, a missing capability, an engine error the harness
  routes around) emits a named event, and the plain path runs where the host can see it (R4).
- **Never let the default test suite reach an engine or the network.** It runs on the fake server. Nothing stops a
  default test from dialling out.
- **Never run a model-chosen command on your own machine in a test.** The default suite runs `shell` on fixed commands
  in a temporary directory. A test that lets a model choose the command belongs in the VM lane (`tools/vm/`, design
  §15.5), whose guest sets `TONGS_VM_GUEST=1`. No such test exists yet, and nothing in the code refuses a run outside
  the guest.
- **Never open a file tool's path by its name.** A path a tool got from the model is opened through
  `workfolder::beneath::Dir` (a descriptor of the granted folder, nothing followed), never with `std::fs` or `tokio::fs`
  on `WorkPath::as_path()`: a name checked is not the place used later (design §7.4).
- **Never write a number you did not measure.** Mark it [m: source], [d], [r: source] or [u], as `docs/design.md` does.
- **Never commit a fixture with a real conversation.**

## Verification

Every change, before it is pushed (seconds to a few minutes): `just check`, which runs

    tools/check-asserts.sh                     # R2 and the line rules that no lint sees
    tools/check-comments.sh                    # comments are minimal (R44): no comment but a marked one, no doc comment
    tools/strip-comments.py --self-test        # the tool that removes the unmarked ones, and its own plants
    tools/check-text.sh                        # private details, TODOs
    tools/check-shape.sh                       # manifests, lints, toolchain pin, dependency comments, check wiring
    tools/check-size.sh --self-test            # the size gate's own plants (R43)
    python3 tools/bench/harbor/report.py --self-test  # the benchmark report's arithmetic, on batches it makes up
    python3 tools/bench/harbor/tongs_command.py --self-test  # the command a benchmark trial runs, byte for byte
    python3 tools/explore/explore.py --self-test  # the rules of the explorer, on runs it makes up
    python3 tools/explore/chat.py --self-test  # the same for the chat, and the part of a terminal it reads the screen with
    python3 tools/explore/disk.py --self-test  # the same for a disk that fails
    python3 tools/explore/hooks.py --self-test  # the same for a person's hooks, and so are images.py, pair.py and trust.py
    python3 tools/explore/images.py --self-test
    python3 tools/explore/pair.py --self-test
    python3 tools/explore/trust.py --self-test
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo test --workspace
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

and each script's own `--self-test` first, which plants a violation and fails on it.

A change that adds code or a dependency also builds the release binary (`cargo build --release --locked -p tongs-cli`),
runs `tools/check-size.sh target/release/tongs`, and puts the size before and after in its description (R43). On Linux
`tools/explore/run.sh target/release/tongs` takes two minutes and a half on 20 cores [m: 140 s, aarch64, 2027-01-01]: every short order of model and
server events, with a stop or a torn journal and `tongs run -c` after it too, 1,200 orders of a person's acts in the chat, each write made to fail, a person's hooks, pictures and several tongs at once, with no model
(`docs/explore.md`); CI runs it on every pull request.
CI runs the same on every pull request, and `cargo deny` (R35). A change to `install.sh`, to `tools/check-size.sh` or to
`tools/release/` also runs `tools/release/test-install.sh sh dash bash`, `tools/release/test-sign.sh`, `tools/release/test-formula.sh` and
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
    crates/tongs-fake/   the fake OpenAI-compatible server with a real prefix model, and the `tongs-fake` command that
                         serves a script file (design §15.1); for tests and measurements, not published, in no
                         release archive, and under every library rule (R2, R16)
    tests/scripts/       session scripts for `tongs run` and the live tests (`m0.txt`, design §15.3)
    tests/golden/        the request bodies each script sends on the fake, compared byte for byte (design §15.2)
    tests/mcp/           the stand-in MCP server and the numbers its tests read
    tests/shapes/        real servers' response shapes, captured by `tools/live/capture.sh`
    tools/               the `check-*.sh` scans (asserts, text, shape, size); `live/`, real servers for the live tests;
                         `vm/`, the VM lane; `explore/`, every short order of events against a binary; `bench/`, the size and speed measurements; `release/`, the release
                         archive, signing, Homebrew-formula and install-script scripts
    docs/                what the program does, how it is built and what is planned, one file each

## Conventions

- **The journal is the truth.** Engine states are copies of path prefixes that may vanish; every request can be rebuilt
  from the journal (design §3.3, D1).
- **Capabilities are facts per EngineId** (backend, served model, model fingerprint), never per URL or port, each with
  its source. Code branches on a fact, never on a server's name or URL (design §4.2).
- **Common code first.** One owner per concept: the wire function, the prefix digest, the capability set, the error
  enums. An adapter holds only what its server's protocol forces.
- **Async is tokio** (`cargo deny` bans the others). A trait a host holds as `dyn` returns `BoxFuture`. Cancellation is by
  token; each public async function has a test for the token and one for a drop (R17, design §6.2).
- **State is one enum** with a variant per phase and one transition function; a type per phase only at a public boundary
  where a caller's wrong order must not compile; a stand-alone fact is a well-named `bool` (R40).
- **Size, speed and memory discipline** (`docs/optimization.md`). Route blocking pool work through the existing
  type-erased helpers (`DirStore::blocking`, `tools::support::blocking`, `chat::runtime::run_blocking`) and always drop
  any captured lock guard before waking a `oneshot` sender. Sort through `crate::sort::{by, ord}` in `tongs-core` and
  `tongs-tui` (`tools/check-asserts.sh`). Keep `Tree::Slot` packed (the test `slot_and_location_layouts_stay_compact`),
  flag any new policy/side event that must survive entry shedding, and keep `[profile.release]` on `panic = "unwind"`
  (`tools/check-shape.sh`) so dropped guards end child process groups and remove temporary files.
- **Comments are minimal** (R44, `tools/check-comments.sh`). Meaning lives in names, types and the names of tests; a comment
  is one `WHY:` line for a reason the code cannot state. A constant chosen from a measurement carries
  `// PIN(YYYY-MM-DD):` and its source (R21).
- **English** in code, docs and commit messages. A change made with AI help says so in its description.
- **Small commits, one axis each** (R37); a refactor never shares a commit with a behaviour change (R38).
