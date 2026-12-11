# The size of the binary

What the release binary is made of, what each way of making it smaller would cost, and what was decided. Every number
here was measured on 2026-12-11 unless it is marked `[derived]`.

## Conditions

- Tree: commit `dd810e6` (version 0.1.0, before the release).
- Target: `aarch64-unknown-linux-gnu`, one 20-core arm64 Linux machine, rustc 1.93.1.
- Profile: the release profile of `Cargo.toml` (`lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`,
  `panic = "unwind"`, `overflow-checks = true`), built as `tools/release/package.sh` builds it.
- Baseline: **7,410,680 bytes**. On this target the file grows in steps of 64 KiB, so a small change can show as zero or
  as one whole step. The deltas below are over the sum of the allocated sections (7,397,995 bytes), which does not
  have that step.
- Timing rows were taken with the variants interleaved on a machine other work was using (CPU pressure 50–70 %). The
  ruler is the same build measured against itself: ±5 % for the start time, ±1–3 % for the loop and tree budgets. A
  difference inside the ruler is written as ±0.
- Other targets were not measured. An x86_64 or macOS binary has a different size.

## Where the bytes are

By section:

| Section | Bytes | Share |
|---|---|---|
| `.text` (code) | 4.97 M | 67 % |
| `.rodata` (constants) | 0.87 M | 11.8 % |
| unwind tables (`.eh_frame`, its header, the LSDA) | 0.80 M | 10.8 % |
| `.rela.dyn` (17,379 relative relocations of 24 bytes) | 0.42 M | 5.6 % |
| `.data.rel.ro` | 0.32 M | |

By owner. Code and unwind bytes are attributed from symbol names after LTO, so the split between crates is an estimate;
the table column is the share of a link map without LTO, scaled to the LTO total.

| Group | Code | Unwind | Tables | Sum | Share |
|---|---|---|---|---|---|
| tongs itself (core 759 K, cli 495 K, tui 370 K) | 1,624 K | 231 K | 257 K | 2,112 K | 28.5 % |
| regex, glob, ignore (the `grep` tool, `.gitignore` rules) | 581 K | 87 K | 374 K | 1,042 K | 14.1 % |
| std, core, alloc, and the backtrace machinery (about 143 K) | 828 K | 146 K | 59 K | 1,033 K | 13.9 % |
| TLS and crypto (rustls 362 K, ring 202 K, webpki 42 K) | 657 K | 86 K | 210 K | 953 K | 12.9 % |
| tokio, futures | 596 K | 139 K | 21 K | 757 K | 10.2 % |
| markdown, Unicode tables, terminal, diff | 184 K | 16 K | 218 K | 419 K | 5.7 % |
| relocations (`.rela.dyn`) | | | 417 K | 417 K | 5.6 % |
| hyper, http, bytes | 265 K | 50 K | 33 K | 348 K | 4.7 % |
| serde, JSON | 222 K | 36 K | 24 K | 281 K | 3.8 % |

No one function is large: the largest is 53 KB (the TUI's event reducer). The binary carries no root certificates (it
uses the platform's verifier) and links only libc, libgcc_s and the loader. Crates that appear twice in `Cargo.lock`
add nothing: the second copies are used by proc macros only or contribute under 1 KB.

The largest constant tables:

| Table | Bytes |
|---|---|
| regex-syntax Unicode tables | 376 K, and about 106 K of relocations |
| ring: P-256 precomputed points | 151,552 |
| unicode-normalization | 113 K |
| panic locations (4,352 of them) | 104 K, and 104 K of relocations |
| tongs's own strings | 93 K |
| pulldown-cmark entity table | 68,000, and about 102 K of relocations |
| ring: Curve25519 precomputed points | 24,576 |

About three quarters of the relocations come from three tables that hold pointers (panic locations, the markdown
entities, the regex name tables): in a position-independent executable each pointer costs 24 more bytes.

The largest families of generated code: 2,156 `drop_in_place` instances (500 K), 668 async closures (573 K), 46 tokio
task poll functions (208 K), 487 `Debug` impls (196 K), 179 sort instances (169 K).

## What each cut costs

"Tree" is the session tree's open / view / switch budgets, "turn" the loop's turn p50, both from `tools/bench`. The
start time is `tongs --version` (child CPU p50: baseline 450 µs; a hello-world built the same way is 307 µs).

| Change | File bytes | Size | Start | Budgets |
|---|---|---|---|---|
| `opt-level = "s"` everywhere | 5,837,816 | −21.6 % | ±0 | tree +14 % / +15 % / +7–9 %, turn +7–9 % |
| `opt-level = "z"` everywhere | 5,379,064 | −28.0 % | ±0 | tree open and view at least 2× slower, switch 1.4×, turn +11–17 % |
| tongs crates at 3, every dependency at `s` | 6,951,928 | −6.5 % | ±0 | tree +4 % / +6 % / +1 %, turn ±0 |
| the same, with the binary crate at `s` too | 6,427,640 | −13.7 % | ±0 | tree +5 % / +5 % / +3 %, turn +1 % |
| only the cold dependencies at `s` (rustls family, regex family, ignore, globset, similar) | 7,148,536 | −3.9 % | ±0 | tree +1–3 % / +1 % / −1 % |
| `opt-level = 2` | 7,083,000 | −4.4 % | ±0 | tree +4–8 % / +3 % / 0 |
| `panic = "abort"` | 6,427,640 | −13.7 % | ±0 | not measurable: the test profile forces unwinding |
| regex: Unicode age, bool, general category, script, segment tables off | 7,148,536 | −3.6 % | ±0 | `\p{L}`, `\p{Hangul}` stop compiling |
| regex: all Unicode off | 6,951,928 | −6.9 % | CPU −6–9 % | `\w`, `\d`, `\s`, `\b`, `(?i)` stop compiling |
| regex: the `perf-*` features off | 7,410,680 | 0 | | `ignore` and `globset` turn regex-automata's `hybrid`, `dfa-onepass`, `nfa-backtrack`, `perf-inline` and `perf-literal` on again; the `regex` crate's own reach only `Regex::replace`'s `$` scan (`find_byte`), which tongs never calls, so the line is gone from `tongs-core`'s `Cargo.toml` (`cargo tree -e features`, 2026-12-11: the same regex-automata features, `Cargo.lock` unchanged) |
| TLS by aws-lc-rs instead of ring | 8,721,416 | +17.6 % | CPU +4.5 % (one run) | |
| bundled root certificates (webpki-roots) | 7,476,216 | +0.4 % | ±0 | |
| no TLS at all (a build that reaches `http://` servers only) | 6,296,568 | −15.2 % | ±0 | `https://` endpoints become a named error |
| not position-independent | 7,017,392 | −5.5 % | CPU −23 % | no address space layout randomization |

Notes on the rows:

- The price of unwinding is the `panic = "abort"` row: about 1.0 MB.
- The no-TLS build was a 133-line experiment (a `tls` feature); only `--version` was run on it, not the test suite.
- With the regex Unicode features off the workspace tests still passed, because a dev-dependency turns the features on
  again in test builds. A separate probe showed the patterns failing. The test suite did not cover those patterns.
- A package override in `[profile.release.package.<the binary crate>]` drops `strip`: that build comes out at 8.7 MB
  with its symbol table until it is stripped by hand. The byte counts above are after stripping.
- Ceiling measurements with the standard library rebuilt (`build-std`, not a supported configuration): rebuilt alone
  +1.2 %; with `optimize_for_size` and `panic=immediate-abort` 5,638,728 bytes; also dropping panic locations and
  `Debug` output 5,442,120; and `opt-level = "z"` on top 3,803,728. The last three remove the named panic messages.
- Packed relative relocations (RELR) would save about 390 K `[derived]`; the linker used ignored the flag on this
  target, and RELR needs glibc 2.36, above the release's floor of 2.28.

Compressed, as a download: the baseline is 3.52 MB with gzip -9, 2.87 MB with zstd -19, 2.46 MB with xz. At
`opt-level = "s"` it is 2.75 / 2.31 / 1.99 MB; `"z"` compresses to the same size as `"s"`.

## Floors

The same profile on the same machine:

| Program | File bytes |
|---|---|
| hello world | 332,384 |
| one HTTP GET with tokio and hyper, no TLS | 856,808 |
| one HTTPS GET with tokio, hyper and rustls | 1,970,936 |
| tongs without TLS | 6,296,568 |
| tongs | 7,410,680 |

The stack tongs is built on starts at about 2 MB. The other 5.4 MB is tongs's own code and the dependencies its
features need: the regex engine behind `grep`, the markdown renderer, the terminal layer, JSON.

## Decisions

- **Taken:** only the cold dependencies at `opt-level = "s"` (about −285 KB), once a TLS handshake and a `grep` over a
  large tree have been timed and show no loss. Until those two timings exist the release profile is unchanged.
- **Not taken:** `opt-level = "s"` or `"z"` for the whole binary (the tree and the loop get slower by more than the
  3 % a budget may move); `panic = "abort"` (a panic must still unwind, so the drop guards end the MCP server groups
  and give the terminal back); turning off regex Unicode (searching for `\p{Hangul}` is a feature); a build that is
  not position-independent.
- **Left open:** a second, TLS-free build for people who only ever talk to a server on their own machine (−1.1 MB). One
  binary per target is simpler to explain, so 0.1.0 ships one.
- **Not worth doing:** aws-lc-rs, bundled roots, removing duplicate crate versions. (The regex `perf-*` features: nothing to
  cut, they were a no-op and the line is removed; see the table.)

Places in tongs's own code where bytes could come out, not measured: the generic blocking-task helper of the session
store is instantiated for 11 closures (an estimated 60–100 KB of duplicated task code `[derived]`).

## Other harnesses

The same day, on the same machine, the installed size of other agent CLIs was between 104 MB and 640 MB, and their
`--version` start between 2 ms and 750 ms; tongs's was 0.59 ms, for an unstripped default-profile build of an earlier
commit (12.5 MB, before the release profile). Those rows, with each tool's version, how it was installed and what was
counted, are in `tools/bench/results/`.
