# Rust code quality — the rules reviews and refactors cite

Each rule has a number (`R1`…). A review finding is written `path:line — R-number — one line — size (XS/S/M/L)`; the
rule number is the classification. `AGENTS.md` holds the project contract; where the two disagree, `AGENTS.md` wins and
this file is fixed. The rules adapt bloomery's `docs/rust-quality.md` (R1–R42, at tag `v0.4.6`): its GPU, kernel and
`unsafe` rules are dropped, the rest are kept and renumbered, and the rules a harness library needs are added. §9 maps
every bloomery rule to its fate.

The repository starts at zero findings, so there is no ratchet number: every lint below is `deny` from the first commit,
and CI runs clippy with `-D warnings`. Lint names are read from clippy's documentation [u]; the pinned toolchain runs
them, and a name the pinned clippy lacks is removed here, with the date.

## 1. Safety and failure

- **R1** No `unsafe`. `#![forbid(unsafe_code)]` in every crate root and `unsafe_code = "forbid"` in the workspace lints.
  A need for `unsafe` is met by a dependency chosen under R35, never by an exception here.
- **R2** No `unwrap`, `expect`, `panic!`, `assert!` (any form), `todo!`, `unimplemented!` or `unreachable!` outside
  tests, in libraries and in the binary alike; `assert!` outside tests is found by a grep. Stricter than bloomery: an
  "impossible" failure is proved by a type (R8) or is an error variant, not an `expect("why")`. Indexing that can panic
  is `get` plus a named error. Recovering a poisoned `std` mutex with `lock().unwrap_or_else(PoisonError::into_inner)`
  is not an unwrap. `catch_unwind` appears only in tests. `tongs-fake` is a library crate and keeps every rule here,
  though only tests use it (design §15.1); a helper in `tests/*.rs` follows `clippy.toml`'s note. The grep for
  `assert!` is `tools/check-asserts.sh`, run in Verification and CI. Its one named exemption is a debug
  build's test seam: a `panic!` marked `// check-asserts: debug seam — <reason>` on its line, inside an item under
  `#[cfg(debug_assertions)]`; the script refuses the marker anywhere else, and a release build has no such item.
- **R3** Errors are enums with names a caller can match: each public function of `tongs-core` returns its module's
  enum (`EngineError`, `StoreError`, `SessionError`, `RunError`, `ToolError`, `ApprovalError`, `JobError`,
  `ConfigError`); `thiserror` is allowed. No
  `Box<dyn Error>`, `anyhow` or `String` error in `tongs-core`. `tongs-cli` maps one top enum to named exit codes.
  Variants split only as far as callers handle them differently. Each carries context a person can read: the endpoint,
  the entry id, the HTTP status and the engine's error object as the engine sent it. Its `Display` is
  `<name>: <what> — <next step>` (design §12).
- **R4** No silent fallback. `Option` means absent by design; a failure is a `Result`. A refused fast path is a named
  variant or event (`fast_path_refused` in the design; no fast path is built yet, so no such event is), never a `None`
  a caller reads as absent. `unwrap_or`, `unwrap_or_default` or
  `.ok()` on a result from the engine or the disk needs a named event beside it or a one-line reason.
- **R5** Floats compare and sort with `total_cmp`; `partial_cmp().unwrap()` is R2.
- **R6** A check-then-unwrap is `if let`, `let`/`else` or `?`. `let x = e.unwrap() else { … }` is dead code. A check
  helper returns a `bool` or a `Result`, not an `ok: &mut bool` argument.

## 2. Types carry the contract

- **R7** Units are types. Token counts, byte counts and durations cross a function boundary as `Tokens`, `Bytes`,
  `Millis` newtypes, converted once at the adapter that reads them. Narrowing goes through `try_from` and a named error;
  arithmetic on counts from the wire is checked.
- **R8** A value with a rule is a type whose constructor checks the rule: `StateName` (bloomery's name rule),
  `HeadName`, `WorkPath` (resolved under a granted root), `BaseUrl` (an absolute `http` or `https` URL). After
  construction nothing checks it again. Identity and place stay apart: `EngineId` names what serves, `Locator` where
  (design §4.2).
- **R9** A function whose result must not be dropped is `#[must_use]`, and so is a builder or a type that exists to be
  consumed. A method that changes state takes `&mut self`. Interior mutability only for a cache or a shared handle, with
  its reason in one line. `Session` is such a handle: the host's UI, the ACP agent and a job runner each hold a clone,
  so its methods take `&self`, serialise inside, and answer `Busy` to a call made while a run is on (design §6.1).
- **R10** More than seven arguments take a parameter struct whose field names carry the unit (R7).
- **R11** A `bool` parameter whose meaning is not obvious at the call is an enum.
- **R12** A signature borrows: `&str`, `&[T]`, `&Path`, `&T`, not `&String`, `&Vec<T>`, `&PathBuf`, `&Box<T>`.
- **R13** A manual impl that a derive expresses is a derive; a method that is a standard trait implements the trait;
  an options struct with public fields implements `Default`; `as_`/`to_`/`into_` take the receiver the name claims.
- **R14** Our public enums and structs stay exhaustive before 1.0, so a new variant breaks every match on purpose
  (design §20). No `_` arm that could name one of our variants. A foreign `#[non_exhaustive]` enum the agent matches
  (ACP's `ContentBlock` in a prompt, `RequestPermissionOutcome`) lists the variants it handles and ends with `_`, which
  is a named refusal or event, never nothing; that arm carries
  `#[expect(clippy::wildcard_enum_match_arm, reason = "foreign non_exhaustive enum")]` where the lint fires.

## 3. Public API

- **R15** Default visibility is `pub(crate)`; `pub` only for what another crate calls. No `#[doc(hidden)] pub` that
  exists so a test can reach an internal function: test it inline or through the public surface.
- **R16** Every public item has a doc comment that says what it takes and returns. A function returning `Result` has an
  `# Errors` section naming the variants. Doc links resolve (`cargo doc` with `-D warnings`). `missing_panics_doc`
  stays denied as a backstop for R2: under R2 no public function needs a `# Panics` section.
- **R17** Every public async function, and every trait method that returns a future, has a `# Cancel safety` section:
  what holds when its cancellation token fires and what holds if the future is dropped at each await (nothing on disk;
  the journal repairable; the request withdrawn). Where design §6.2 names a state, one test fires the token and another
  drops the future in that state, and each reads what the next open sees.

## 4. Async and state

- **R18** No global state: no mutable `static`, no `thread_local!`, no `OnceLock` or lazy static holding configuration,
  no `std::env` read in `tongs-core` (the CLI reads the environment and passes a config), no process-wide TLS provider
  (the HTTP client is given `ring`'s explicitly, design §4.1). Time and ids come from the `Clock` and `Ids` seats
  (design §4.1), so a test is deterministic. Nothing runs before `main`.
- **R19** No blocking in async code: no `std::fs`, `std::net`, `std::thread::sleep` or blocking HTTP inside an async
  function; use tokio's, or `spawn_blocking` with a reason. A `std` lock guard or a `RefCell` borrow never lives across
  an `.await`.
- **R20** Channels are bounded. Every spawned task has an owner that joins or aborts it (a `JoinSet`, or a handle kept
  in a struct). A send to a closed receiver is handled as a named outcome, not dropped with `let _ =`.
- **R21** Timeouts, retry counts and thresholds are values in config or capabilities, not literals at the call. A design
  value is one named `const` with `// PIN(YYYY-MM-DD):` and its source (a measurement, or "design value, design §x").

## 5. Prefix discipline

- **R22** Code that can change what a request sends (the wire function, the header, the tool specs and their order,
  the projection, compaction, context notes, an adapter's request writer) is covered from M0 by the prefix test (design
  §15.2): its scenarios hand their recorded bodies to the in-run check, and the golden bodies under `tests/golden/` are
  compared byte for byte. A deliberate move bumps the wire version, adds a `PREFIX_MOVES` entry with its reason and
  re-records the goldens in the same change; a new kind of break adds a `header` `why`.
- **R23** Bytes that reach the wire or a digest are deterministic: struct field order, or `BTreeMap`/ordered maps;
  never the iteration order of a `HashMap` or `HashSet`.
- **R24** Server strings stay strings: tool-call arguments, error codes and model names are kept as received (design
  §3.2). Code parses them into a view; it never writes a parsed value back to the wire in their place.

## 6. Functions, modules, duplication

- **R25** A function fits on two screens (about 120 lines). A long `match` over our own enum is the exception, one arm
  a variant.
- **R26** The moment a second copy appears, extract the common core; a third copy is forbidden. Adapters share the
  request, stream and outcome code; per-server code holds only what that server's protocol forces.
- **R27** One file, one subject; the split axis is who owns the state. A leaf file need not be the type's snake name;
  an extension trait ends in `Ext`.
- **R28** A glob import is one of three forms: `use super::*` in a child test module, a `pub use …::*` re-export, or an
  enum-variant glob inside the one function that matches that enum.
- **R29** One `use` statement per module: imports from one module merge into one statement (`use a::b::{C, D};`) and
  imports from different modules never share one. This is rustfmt's `imports_granularity = "Module"` shape, kept by
  review because that option is not stable.
- **R30** An assertion in a test carries a message that says what broke and why it should hold; a restatement of the
  condition is not that message. Outside tests there are no assertions (R2).
- **R31** No clone of an owned value that is then dropped; a clone that is used is review. Strings join with `format!`
  or `push_str`, not `+`. `Arc` for state shared between a session and its tasks; not `Rc` in async code.
- **R32** A domain word stays a word: ACP, MCP, KV, SSE, JSON, HTTP, slot, seat, prefix, fork, spill. In a CamelCase
  name an acronym is one word (`AcpAgent`, `SseEvent`, `HttpError`); a concept has one name, never a synonym (a spill
  is not a dump or a snapshot).

## 7. Lints and tooling

- **R33** Lints live in the root `[workspace.lints]`, and every crate sets `lints.workspace = true`. A suppression is
  per item, `#[expect(lint, reason = "…")]`, so an unneeded one fails; a crate-wide or module-wide suppression is
  forbidden except `#[cfg(test)]` modules under R2's test allowances. The starting set is the table below.

| group | lints (all `deny`) |
|---|---|
| rustc | `unsafe_code` (forbid), `missing_docs`, `unreachable_pub`, `unused_must_use`, `rustdoc::broken_intra_doc_links` |
| failure (R2, R4, R6) | `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `unwrap_in_result`, `unnecessary_unwrap`, `get_unwrap`, `manual_let_else`, `let_underscore_must_use`, `float_cmp` |
| output (R4) | `print_stdout`, `print_stderr`, `dbg_macro`, `exit` |
| types (R9–R14) | `must_use_candidate`, `double_must_use`, `return_self_not_must_use`, `too_many_arguments`, `fn_params_excessive_bools`, `ptr_arg`, `borrowed_box`, `should_implement_trait`, `new_without_default`, `wrong_self_convention`, `derivable_impls`, `match_wildcard_for_single_variants`, `wildcard_enum_match_arm` |
| docs (R16) | `missing_errors_doc`, `missing_panics_doc` |
| async (R19, R23) | `await_holding_lock`, `await_holding_refcell_ref`, `iter_over_hash_type` |
| shape (R28–R31) | `wildcard_imports`, `missing_assert_message`, `redundant_clone`, `string_add`, `string_add_assign`, `implicit_clone`, `cloned_instead_of_copied` |
| suppression (R33) | `allow_attributes`, `allow_attributes_without_reason` |

`clippy.toml` sets the test allowances (`allow-unwrap-in-tests`, `allow-expect-in-tests` and their siblings where the
pinned clippy has them). The output lints hold in every crate: the CLI's `main` returns `ExitCode` and writes with
`writeln!` to a locked stdout or stderr, handling the error (`println!` panics on a closed pipe, which R2 forbids).

- **R34** `cargo fmt` before every commit, rustfmt defaults, no `rustfmt.toml`. The toolchain is a stable channel pinned
  in `rust-toolchain.toml`; no `#![feature]`, no `RUSTC_BOOTSTRAP`.
- **R35** A new dependency names its licence (MIT, Apache-2.0, BSD, ISC, Zlib or Unicode) and a one-line reason in the
  change; `cargo deny` runs in CI (`licenses`, `bans` and `sources` fail the run, `advisories` only warns). A
  dependency that only saves a few lines is not added. The list holds without exceptions: TLS is `rustls` with `ring`
  and `rustls-platform-verifier` (no `aws-lc-rs`, no `webpki-roots`), the state directory is found without a directory
  crate (the common ones pull MPL-2.0 `option-ext`), and `deny.toml`'s `[graph] targets` names the shipped targets
  (design §4.1, §11.2).

- **R43** The `tongs` binary of every released target is under 10,000,000 bytes, now and for every feature after (the
  owner's rule, 2026-12-13). The size is the unpacked file, measured by `tools/check-size.sh`, which fails a file of
  10,000,000 bytes or more; CI runs it on the release build of every pull request and the release workflow on every
  archive's binary and on the signed macOS binaries. A change that adds code or a dependency states the size before and
  after in its description. A change that leaves too little room is not met by loosening the limit: the room comes back
  from the cuts `docs/size.md` ranks by what they cost (code nobody waits on first, `opt-level` a package at a time, each
  timed against a copy of itself), and a cut on a path a person waits for must show a cost under 3 % or say what it is.
  Why: tongs is installed by a download and judged first by its size and its start; the harnesses it is compared with
  are between 104 MB and 640 MB (`docs/size.md`), and a limit nobody checks is crossed one feature at a time.

## 8. Changes and review

- **R36** A refactor proves unchanged behaviour with the suite and with the recorded request bodies: the goldens under
  `tests/golden/` are byte-equal before and after (design §15.2). A refactor that changes a golden is a behaviour
  change (R38) and moves the wire version (R22).
- **R37** One round, one axis: a lint sweep, a parameter-struct round and a deduplication round are separate, so a
  regression is attributed to one axis. A mechanical fix that closes a whole lint goes in one round together.
- **R38** A refactor never shares a commit with a behaviour change. One exception: a reachable defect that the
  refactor's new type makes unrepresentable rides with it, because the old behaviour cannot be kept without
  rebuilding the state the type removed. The commit message names each such change, and a test that failed before
  pins each one; a change the message does not name is a finding.
- **R39** Review: a reviewer reads one crate at a time and reports findings in the form above, without fixing code or
  assigning severity. Each finding is disposed of as this change, a tracker item, or rejected with a reason; a rejection
  becomes an exception written into the rule here or an `#[expect(…, reason)]` on the item.

## 9. State

- **R40** No implicit state machine. Where behaviour depends on a phase, the phase is one enum (or a type per state)
  whose variants own exactly the data that exists in that state, and every transition is one named function matched
  exhaustively. A phase is never spread over several fields (two `bool`s, a `bool` beside an `Option`, several `Option`s
  of which one is `Some` at a time, a counter compared with constants, an `Option` whose presence means a mode), never
  derived by a predicate that tests several fields, and never moved by assigning fields one at a time. A combination
  the code calls impossible is one the types cannot hold, not one a comment or a default covers.
- **R41** A feature's correctness is carried by types before tests. A value that was checked is a newtype only its
  checking constructor builds (R8); a set of cases is an enum matched without a `_` arm (R14); steps that have an order
  are a type per step, so calling out of order does not compile. Where the types cannot carry a rule (a process that
  dies, a server that sends the wrong bytes), the rule ends in a named error and a test that names it, and the
  change's report lists which invariants types hold and which tests hold.

- **R42** Deterministic. What a state becomes is a function of the state and the one input that arrived, never of
  when it arrived or what else was in flight: a clock, a random source and an id source are passed in, never read
  inside a transition; two inputs that can arrive in either order have both orders written down as transitions and
  tested, and neither is "cannot happen"; a result that depends on which of two futures finishes first names the
  winner by rule (a biased select, a sequence number), not by scheduling. A test does not wait a length of time for
  something to have happened: it waits for the thing, and a test that passes or fails with the machine's load is a
  defect in the test or in the product, found and fixed, not re-run.

## 10. From bloomery's R1–R42

| bloomery | here | note |
|---|---|---|
| R1–R4 (unsafe scope, invariants as types, `# Safety`, raw pointers) | R1 | no `unsafe` at all; R2's "invariant as a type" lives on as R8 |
| R5 (units are types) | R7 | narrowing through `try_from`; no kernel `as` exemption |
| R6 (shape constants, const asserts) | dropped | no kernel shapes |
| R7, R36 (`must_use`, `&mut self`, interior mutability) | R9 | |
| R8 (parameter structs) and its addendum | R10 | the `#[kernel]` exemption is dropped |
| R9, R11 (error enums, variants by caller) | R3 | `anyhow` and `String` errors stay out of the library |
| R10 (unwrap only in gates, tests, `main`) | R2 | stricter: no `expect("why")`, not in the binary either |
| R12 (two screens) and its addendum | R25 | kernel and gate-`main` exemptions dropped |
| R13, R27 (visibility, no test-only `pub`) | R15 | |
| R14 (second copy, common core) | R26 | |
| R15, R42 (one subject, domain words, naming) | R27, R32 | |
| R16 (lint levels, ratchet) | R33 | everything `deny` from zero; `#[expect]` with a reason replaces `allow` |
| R17 (mechanical round with A/B) | R37 | the bit-identical gate and timing A/B are bloomery's; the one-round sweep stays |
| R18 (fmt, `just deny`) | R34, R35 | |
| R19 (device code) | dropped | no device code |
| R20 (refactor proof: gates, PTX, A/B) | R36 | recorded request bodies replace PTX and timing |
| R21, R22 (one axis, no mixing) | R37, R38 | |
| R23 (`total_cmp`) | R5 | |
| R24, R37 (check-then-unwrap) | R6 | |
| R25 (graph handle drop order) | dropped | no captured device graphs |
| R26 (lint with the feature on) | Verification | `--all-features` in the clippy command |
| R28 (bound-keeping fn is `unsafe fn`) | dropped | no `unsafe` |
| R29 (FMA contraction in device code) | dropped | no device arithmetic |
| R30 (glob forms) | R28 | the `std::arch` form is dropped |
| R31 (one `use` path) | R29 | |
| R32 (borrowed signatures) | R12 | |
| R33 (`bool` to enum) | R11 | |
| R34 (assert messages) | R30 | assertions live only in tests (R2) |
| R35 (public docs, `# Panics`) | R16 | `# Errors` added; `# Panics` should never be needed (R2) |
| R38 (derives, standard traits) | R13 | |
| R39 (clones, string joins) | R31 | |
| R40 (exhaustive enums) | R14 | a foreign `_` arm emits a named event |
| R41 (poisoned locks, `catch_unwind`, nothing before `main`, no `#![feature]`) | R2, R18, R34 | the toolchain-pin clause is bloomery's |
| — | R4, R8, R17–R24, R43 | new: no silent fallback, validated newtypes, cancel safety, async state, design values, prefix discipline, the size limit |
