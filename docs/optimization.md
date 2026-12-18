# Optimization and performance guide

How `tongs` stays small (< 10 MB on every release target, R43), fast on interactive and tool paths, and bounded in memory
over long sessions. This guide records the patterns, traps, and measurement gates established during the `0.1.2`
size-and-memory pass (bringing the `x86_64` Linux release binary from **10,129,248 B** to **9,347,216 B**, −7.72 %,
652,784 B under the 10 MB gate with `panic = "unwind"`, while speeding up `grep` 2.84×, `edit8` CPU 2.64×, and
`Session::prices` 6.26× `[m: docs/size.md, 2026-12-14]`).

Read this before adding a dependency, a new `spawn_blocking` site, a sort call, a hot-path parser, or fields to a
per-turn struct.

---

## 1. Non-negotiable rules before optimizing

Every size, speed, or memory change obeys `AGENTS.md` and `docs/rust-quality.md`:

- **E2E contracts first.** Before refactoring a hot path or replacing a crate, make sure behaviour is pinned by
  release-binary tests (`crates/tongs-cli/tests/diet_contracts.rs`), recorded wire goldens (`tests/golden/`), and unit
  tests for edge cases. Never change what a request sends on the wire without a named wire break (R22, R36).
- **One axis per commit (R37, R38).** Keep mechanical refactors, profile tweaks, algorithmic changes, and behaviour
  fixes in separate commits so any size or latency movement is attributable to a single change.
- **Explicit state machines only (R40).** Never trade away type safety for micro-optimizations. When niche-packing a
  struct for size (for example, `Tree::Slot`), keep fields private behind invariant-enforcing constructors and
  exhaustive enum views so impossible states stay unrepresentable.
- **Zero `unsafe` (R1) and zero panics outside tests (R2).** Every optimization stays in safe Rust with checked
  arithmetic (`checked_add`, `saturating_sub`, `try_from`) and named error variants.
- **Measure everything.** Never assume an optimization helped; verify with a ruler (`tools/bench/ab.py` compares the
  candidate against a baseline AND the baseline against a copy of itself). Record measured numbers only.

---

## 2. Release profile and compiler settings (`Cargo.toml`)

The `[profile.release]` configuration in `Cargo.toml` is a measured balance between `.text` size and hot-loop speed:

- **Global defaults:** `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "unwind"`,
  `overflow-checks = true` (cold dependencies inherit `"s"`).
- **Hot crates at `opt-level = 3`:** `tongs-core`, `tongs-tui`, `memchr`, and `serde_json` stay at `3` because the
  session tree, run loop, terminal frame renderer, SIMD byte scanning, and JSON tokenization dominate hot paths
  (`docs/size.md`).
- **Cold binary crate at `opt-level = "z"`:** `tongs-cli` (argument parsing, help text, config, doctor formatting, chat
  orchestration) is built at `"z"`.
  - **Cargo quirk:** any `[profile.release.package.tongs-cli]` override drops the root profile's `strip` setting,
    leaving symbols in the final binary (+2 MB `[m: docs/size.md]`). Always keep `strip = "symbols"` inside the
    `tongs-cli` override block.

### Proven profile traps (do not repeat)

- **Do NOT set `opt-level = "z"` or `"s"` on `tongs-tui`.** In `docs/size.md`, `"z"` regressed frame rendering 3.1×–4.1×
  and `"s"` regressed view/frame by +10 %–11 %. Pin `tongs-tui` to `opt-level = 3` (`view` p50 `11 µs`, `frame` p50
  `15 µs` over 100k tokens `[m: docs/size.md, 2026-12-14]`).
- **Do NOT set `opt-level = "z"` or `"s"` on `tongs-core`.** In `docs/size.md`, `"s"` on `tongs-core` regressed
  `open_session`, `view_session`, and `switch` by +12.6 %–13.5 %; keep `tongs-core` at `opt-level = 3`.

### Why `[profile.release]` stays on `panic = "unwind"`

Switching `[profile.release]` to `panic = "abort"` saves about 1.0 MB of `.eh_frame` / LSDA unwind tables
`[m: docs/size.md]`, but it is **not taken** (`docs/size.md`, `docs/mcp.md`):

- Under `panic = "abort"`, `Drop` guards do not run on panic. That skips `killpg` cleanup on running `shell`
  (`tools/shell/local.rs`) process groups, leaves sandbox temp folders
  (`chat/sandbox.rs`) and editor lock/scratch files (`chat/editor.rs`) behind, turns `tokio::spawn` task panics from an
  orderly `ChatError::Task` into `SIGABRT`, and risks deadlocking a panic hook if a panic occurs while a cleanup mutex
  is held.
- Keeping `panic = "unwind"` lets every RAII drop guard clean up child process groups and temp directories reliably,
  while `chat::term::hold`'s panic hook restores the terminal before the unwind message prints.

---

## 3. De-monomorphization (preventing LLVM code bloat)

In Rust binaries with `lto = "fat"`, generic helpers instantiated at dozens of call sites often cost more `.text` than
entire crates (`docs/size.md` measured 2,156 `drop_in_place`, 668 async closures, 46 tokio poll harnesses, and 179 sort
instances).

### 3.1 Type-erase `spawn_blocking`

Do **not** scatter direct `tokio::task::spawn_blocking(move || ...)` calls across distinct closure types. Each closure
type instantiates a separate tokio `BlockingTask` harness, poll table, and drop glue.

Instead, route blocking work through a single `#[inline(never)]` erased wrapper taking
`Box<dyn FnOnce() + Send + 'static>` and returning the result via `tokio::sync::oneshot::channel`:

- `DirStore::blocking` -> `blocking_erased` -> `spawn_on_runtime` (`crates/tongs-core/src/store/dir.rs`)
- Tool workers -> `tools::support::blocking` -> `blocking_erased` -> `spawn_blocking_erased`
  (`crates/tongs-core/src/tools/support.rs`)
- Chat runtime -> `run_blocking` -> `spawn_erased_blocking` (`crates/tongs-cli/src/chat/runtime.rs`)

The first two erase the result type too: the work returns a `Box<dyn Any + Send>`, so the wait (the gate or the
cancellation token, the `oneshot` channel and its receiver) is one non-generic `async fn`, and the generic shell left per
result type only boxes the closure and downcasts the answer; a downcast that fails maps to the helper's existing error
(`StoreError::ShutDown`, `ToolError::WorkerLost`), never a panic. A helper generic over its result type compiles the whole
wait once per type: −70,752 section bytes for these two on `aarch64-apple-darwin` (`docs/size.md`, 2026-12-18, "The
blocking helpers' result type erased"). The chat runtime's `run_blocking` has two callers and is left generic.

> **Critical concurrency trap with `oneshot` + mutex guards:**
> When a type-erased `spawn_blocking` closure captures a lock guard (such as `DirStore`'s per-session `OwnedMutexGuard`),
> **always `drop(held)` BEFORE calling `tx.send(result)`**. With `JoinHandle::await`, Tokio drops closure captures
> before waking the caller; with `oneshot`, `tx.send(result)` wakes the caller immediately while the blocking thread is
> still tearing down its frame. If the guard is dropped after `tx.send`, the next operation on the same session can
> race and observe the gate still locked.

### 3.2 Type-erase cold `tokio::spawn` tasks

For cold background tasks (MCP servers, chat runtime loops), spawn a boxed future
(`Pin<Box<dyn Future<Output = ()> + Send + 'static>>`) through one `#[inline(never)]` helper rather than monomorphizing
`tokio::spawn` per async state machine.

### 3.3 Use `crate::sort::*` instead of `slice::sort*` in production code

Calling `slice::sort`, `slice::sort_unstable`, or `slice::sort_by` across dozens of element/key types instantiates
`core`'s multi-kilobyte `driftsort` separately for each one.

In `tongs-core` (`crates/tongs-core/src/sort.rs`) and `tongs-tui` (`crates/tongs-tui/src/sort.rs`), use:

- `crate::sort::by(&mut slice, cmp)`
- `crate::sort::by_key(&mut slice, key)`
- `crate::sort::ord(&mut slice)`

It is a compact, zero-allocation, checked-arithmetic heapsort (`O(N log N)`) that avoids `driftsort` bloat. Add an
`if !slice.is_sorted()` fast path first when inputs are usually already ordered (for example, `DirStore::read_ranges`).

`collect()` into a `BTreeMap` or `BTreeSet` sorts too: `FromIterator` instantiates a stable sort and a bulk build for
every key and value type. In `tongs-core` code nobody waits on, build the map with `crate::sort::sorted_map(items)` and
the set with `crate::sort::sorted_set(items)` (an insert loop). `insert` keeps the first of two equal keys and `collect` the last, so use them for a key type whose equal keys are the same value (a derived `Ord`); the later value wins in both.
Measured on `aarch64-unknown-linux-gnu`, 8 sites moved: `slice::sort` instances 205 -> 156 and 117,456 -> 97,832 bytes of
code, allocated sections −34,976 bytes (`docs/size.md`, "The duplicate budget"). The maps of the session tree
(`chat::tree`, `EntryId` keys) and of the TUI tree model stay `collect()`: they are timed and are not cold.

### 3.4 An `async fn` that two crates await is built twice

A closure or an `async fn` body can be inlined across crates, so a caller in `tongs` (`opt-level = "z"`) builds its own copy
of the future of a `tongs-core` (`opt-level = 3`) `async fn` that it reaches, next to the copy `tongs-core` built for
itself. Two copies of the same function are in the binary, and the bigger the future, the bigger the waste: `tools::page::open`
was awaited from `PageTool::run` and, through `Session::run`, from `run::check::stop_check`, and 45,812 bytes of the
`tools::page` chain were built twice. A `pub(crate)` function that returns `BoxFuture` (`#[inline(never)]`, the body in an
`async fn` of its own that it boxes) is built once, in `tongs-core`; the call pays one allocation, which a page open (a
browser round trip) does not feel. Use it for an `async fn` that a second crate reaches through a generic or a closure and
that is not on a path somebody waits on.

> **Measured, not taken (2026-12-14), then taken another way (2026-12-18):** splitting the generic shell of
> `DirStore::blocking` into a non-generic `launch` took 2.5 KB off 16 instances, and the same split of
> `tools::support::blocking` 340 bytes off 19, because the result type was kept and the channel and the wait on it were
> still compiled per type. Erasing the result type, so that the wait itself is one function, took 37,856 and 32,896
> section bytes (section 3.1). The work bodies (`FnOnce` vtable shims) are still one per operation, and no wrapper can
> make them one.

---

## 4. Dependency discipline and PIE relocation cost

Before adding or keeping a crate, check three hidden costs:

1. **Static pointer tables in PIE binaries:** Every pointer inside `.rodata` or `.data.rel.ro` adds a **24-byte**
   entry to `.rela.dyn`. On `0.1.0`, just two third-party tables (`pulldown-cmark`'s HTML entity table and
   `regex-syntax`'s Unicode name tables) added over 200 KB of relocations alone (`docs/size.md`).
2. **Duplicate transitives (`cargo tree -d`):** Overlapping crates (such as `ignore` + `globset` pulling a second
   regex/glob layer on top of `regex`) duplicate matching engines and feature flags.
3. **Licence & supply-chain rules (R35):** Every dependency must pass `cargo deny check` and have an updated
   `THIRD-PARTY-LICENSES` (`tools/third-party-licenses.sh --check`).

When `tongs` only needs a focused subset of a heavy crate, prefer a clean, zero-`unsafe`, well-tested internal module:

- **Markdown (`crates/tongs-tui/src/markdown/parser.rs`):** Replaced `pulldown-cmark` with a compact internal
  CommonMark + GFM table parser with explicit state (`in_code: Option<usize>`, R40).
- **Glob & `.gitignore` (`crates/tongs-core/src/tools/glob.rs`):** Replaced `ignore` + `globset` with a compact glob
  and `.gitignore` matcher over `beneath::Dir` directory walks.
- **TLS (`rustls + ring`):** Kept intentionally embedded so release binaries stay portable across Linux distributions
  without OpenSSL SONAME breakage.

---

## 5. Hot-path CPU and I/O patterns

### 5.1 Filesystem walking and `grep`

- **Open files from the parent `beneath::Dir` descriptor.** Never re-walk from the workspace root per file; it avoids
  redundant `openat` path-component lookups *and* satisfies the TOCTOU security rule (design §7.4).
- **Prefilter before line-by-line regex scanning (`crates/tongs-core/src/tools/files/grep.rs`).** Extract literal
  substrings or run a whole-text `memchr` / regex prefilter to skip non-matching files quickly.
  - **Edge case:** Keep patterns containing `$` on the line-by-line path (`LineOnly`) and do not enable `.crlf(true)` on
    whole-text prefilters unless line semantics match identically.
- **Batch worker items.** Hand batches of paths to worker threads rather than sending one file at a time across a
  channel. Combined, these cut `grep` wall time **2.84×** (`0.352×` wall, `0.642×` CPU vs `770d4c4` `[m: docs/size.md, 2026-12-14]`).

### 5.2 File `read`, `edit`, and `diff`

- Avoid cloning whole file buffers or splitting an 8 MiB file into `Vec<String>` when `&str` slices and `memchr` line
  indices suffice.
- Search for literal `old_string` needles with `memchr::memmem` before scanning line boundaries (`edit8` CPU improved
  **2.64×**, `0.379×` CPU vs `770d4c4` `[m: docs/size.md, 2026-12-14]`).

### 5.3 Algorithmic complexity in session tree and pricing

- **Eliminate `O(N²)` ancestor walks.** `Session::prices` previously walked back to the root for every node; caching
  the held-chain prefix via `HeldIndex` / `Last::chain` (`crates/tongs-core/src/run/price.rs`) made pricing `O(N)` and
  cut `Session::prices` on the 10k-entry fixture from **67.644 ms to 10.812 ms** (**6.26× faster** `[m: docs/size.md, 2026-12-14]`).
- Prefer binary search over linear scans when slot indices are monotonic (`materialize_window_with`), and short-circuit
  sorted inputs (`is_sorted()`).

### 5.4 Journal replay and disk range reads

- **Borrow JSON keys on replay (`crates/tongs-core/src/entry/line.rs`).** Deserialize keys as borrowed `&str` /
  `Cow<'a, str>` rather than allocating a `String` per field.
- **Reuse a single pre-sized `FieldBuf`** across lines during journal replay and reload verification instead of
  allocating fresh buffers for every line.
- **Skip unused hashes on read-only paths.** `Journal::view` and `Journal::peek` replay with `ReplayBacking::Unbacked`,
  skipping per-entry SHA-256 verification that is only needed for backed shedding/reloading (`view_session` dropped
  from `19.492 ms` to `16.152 ms`, −17.14 % `[m: docs/size.md, 2026-12-14]`).
- **Coalesce nearby byte-range reads (`DirStore::read_ranges`).** Sort ranges only if `!is_sorted()`, merge ranges
  separated by at most `READ_RANGES_COALESCE_GAP` (4 KiB, one OS page) into a single `seek` + `read_exact`, and move
  the read buffer without copying when a span contains a single range.

---

## 6. Memory footprint and struct packing

Long agent sessions must stay bounded in RAM regardless of turn count.

### 6.1 Entry shedding and on-demand reload

`Tree` keeps full `Entry` bodies in memory only for the active window and reloads cold entries on demand by byte range
from `DirStore::read_ranges` (`crates/tongs-core/src/tree.rs`, `journal.rs`).

- **Preserve every queryable fact on shed slots.** When a new entry kind or policy event must survive shedding (like
  `PolicyEvent::Always` and `PolicyEvent::GrantDir` for Agent Skills), record a flag on `Slot` so the query path knows
  which shed slots to reload without scanning the whole journal.
- **No `O(N)` scratch allocations inside shedding loops.** Avoid `vec![false; self.slots.len()]` per shed pass; check
  membership against the small active set directly.

### 6.2 Hot struct packing (`Tree::Slot` = 80 bytes)

`Tree::Slot` is allocated once per journal entry and pinned to **80 bytes** (down from 104 B, zero padding) by tests in
`crates/tongs-core/src/tree.rs`:

- **Niche packing:** Store `Option<Arc<Entry>>` alongside `Option<EntryLocation>` inside a private `Body` struct
  (40 B instead of a 48 B enum) while enforcing the invariant ("at least one of entry or location is `Some`") through
  constructors and accessors (R40).
- **Bitflags and right-sized integers:** Pack boolean/tally metadata into `Slot::flags: u8`, bound pending counts to
  `waiting: u16`, and map `EntryId -> u32` instead of `usize` in `Tree::index`.
- **Out-of-line sparse side tables:** Rare fields (such as compaction tails, present on < 1 % of entries) live in
  `Tree::compaction_tails: Vec<(u32, u32)>` rather than bloating every `Slot`.

Measured on `memory_bound` (`crates/tongs-core/tests/memory_bound.rs`, recorded in `docs/size.md`): a 2,000-turn
compacted session stays under 2 MiB total accounted heap (`1.21 MiB`, `0.62 KiB/turn` `[m: docs/size.md, 2026-12-14]`).

---

## 7. Quick-reference checklist for future changes

| When you are about to… | Do this instead | Why |
|---|---|---|
| Call `tokio::task::spawn_blocking` | Use `DirStore::blocking`, `tools::support::blocking`, or `chat::runtime::run_blocking` | Avoids monomorphizing a new tokio task harness per closure; drops guards before `tx.send` |
| Call `slice::sort*` in `tongs-core` or `tongs-tui` | Call `crate::sort::{by, by_key, ord}` (after `!is_sorted()` if mostly sorted) | Avoids instantiating `driftsort` per type |
| `collect()` into a `BTreeMap` or `BTreeSet` in cold `tongs-core` or `tongs` code | Call `crate::sort::{sorted_map, sorted_set}` | `FromIterator` instantiates a stable sort and a bulk build per key and value type |
| Write an `async fn` that a generic, a closure or a second crate reaches, on a path nobody waits on | Return `BoxFuture` from a `#[inline(never)]` function (`tools::page::open`) | The `tongs` crate builds its own copy of an `async fn` it awaits |
| Add an entry kind, a tool or a store operation | Run `tools/release/size-dups.sh`; a pin that moves needs a dated `PIN` line | Each one adds a reader, an `Args` visitor or a vtable shim, one per type, and the duplicate budget counts them |
| Add a new `Option<T>` or `bool` to `Tree::Slot` | Pack into `Slot::flags` or a sparse side `Vec<(u32, T)>` | Keeps `Tree::slot_size() <= 80 B` and per-turn heap bounded |
| Add a new `PolicyEvent` or side entry | Check whether shed slots need a flag in `Tree::Slot` to reload it | Prevents silent data loss after entry shedding |
| Add a new crate dependency | Audit size (`cargo bloat`), PIE relocations, `cargo tree -d`, `cargo deny`, and consider a small internal module | Keeps release binaries well under 10,000,000 B (R43) |
| Consider `panic = "abort"` in `[profile.release]` | Keep `panic = "unwind"` | Drop guards must end `shell`/MCP process groups, delete temp folders/locks, and keep `ChatError::Task` live |
| Tune `[profile.release]` | Keep `tongs-core` and `tongs-tui` at `3` (cold deps at `"s"`, `tongs-cli` at `"z"` with `strip = "symbols"`) | `"s"` on `tongs-core`/`tongs-tui` slows tree +13 % and TUI +10 %; `"z"` on `tongs-tui` slows frames 3×–4×; missing `strip` adds ~2 MB `[m: docs/size.md]` |
| Touch `grep`, `edit`, `journal`, or `tree` | Re-run `ab.py`, `tree_overhead`, `memory_bound`, `diet_contracts`, and `check-size.sh` | Catches regressions before merge |

---

## 8. How to measure

Run release measurements on a quiet Linux host (the same release profile `tools/release/package.sh` builds):

```sh
# 1. Release binary size gate (must be < 10,000,000 bytes, R43)
cargo build --release --locked -p tongs-cli
tools/check-size.sh target/release/tongs

# 2. Release-binary E2E & diet contract suite (absolute path: cargo runs tests in crates/tongs-cli)
TONGS_TEST_BIN="$(pwd)/target/release/tongs" cargo test --release -p tongs-cli --test diet_contracts --test prefix --test doctor

# 3. End-to-end A/B timing with ruler (version, help, grep, read8, edit8, https)
python3 tools/bench/ab.py --base /path/to/baseline/tongs --alt target/release/tongs

# 4. Core session-tree and pricing budgets (open, view, switch, Session::prices)
cargo test --release -p tongs-core --test tree_overhead -- --ignored --nocapture

# 5. Bounded session memory gate (2,000-turn heap & Slot size)
cargo test --release -p tongs-core --test memory_bound -- --nocapture

# 6. TUI frame-time budget (100k tokens: view / frame / reduce p50)
cargo run --release -p tongs-tui --example demo -- --frame-time

# 7. Binary composition inspection when size jumps unexpectedly
size -A target/release/tongs
cargo bloat --release -p tongs-cli --crates -n 25
cargo tree -d
```
