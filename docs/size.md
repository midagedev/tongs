# The size of the binary

What the release binary is made of, what each way of making it smaller would cost, and what was decided. For the
enduring size, speed, and memory patterns to follow on future changes, see [`docs/optimization.md`](optimization.md).

**The size of the released 0.1.0 is in the next section: the `tongs` file is 7.7 to 9.7 MB by target (7,722,704 bytes
on aarch64 macOS, signed), read from the published archives of tag `v0.1.0`, commit `2c0b78b`.** The section after it
measures a pre-release build, `b32c9e1`, in more detail (what it links, where the growth came from). The sections after
those are the
measurements of 2026-12-11 on `aarch64-unknown-linux-gnu` at earlier commits, where the binary was 7.4 to 7.5 MB; they
stay as the record of what was cut and what each cut cost, and their sizes are not 0.1.0's. Every number below the next
section was measured on 2026-12-11 unless it is marked `[derived]`.

## The released 0.1.0

Read on 2026-12-13 from the four archives of the published release `v0.1.0` (commit `2c0b78b`, `tongs --version` prints
`tongs 0.1.0 (2c0b78b8e <target>)`), as a person downloads them: the archive's bytes, and the bytes of the `tongs` file
unpacked from it. The macOS files are the signed and notarized ones. Smaller than the pre-release build of the next
section on every target; which commits between the two made the difference was not measured.

| Target | Archive, bytes | `tongs`, bytes |
|---|---|---|
| `x86_64-unknown-linux-gnu` | 4,377,564 | 9,728,136 |
| `aarch64-unknown-linux-gnu` | 4,151,885 | 8,525,760 |
| `aarch64-apple-darwin` | 3,892,329 | 7,722,704, signed |
| `x86_64-apple-darwin` | 4,242,309 | 8,830,832, signed |

## A pre-release build, 2026-12-13

Conditions:

- Tree: commit `b32c9e1`, before the tag, the build the 16-task benchmark ran on. The archives are the release workflow's: the release
  profile of `Cargo.toml` (fat LTO, one codegen unit, stripped symbols, overflow checks, panic unwinds, the fourteen cold
  dependencies at `opt-level = "s"`), built as `tools/release/package.sh` builds it, the Linux targets in the glibc 2.28
  container of `tools/release/in-container.sh`. The 2026-12-11 measurements below were native builds on one machine, so
  the two environments differ; what that difference is worth was not measured.
- The archive is the `.tar.gz` of `tongs`, `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES`, measured as bytes of the
  file. The bytes of the shipped archive differ from the ones below: it carries the `README.md` of the tag, and a
  macOS `tongs` is signed and notarized after this measurement (the two macOS figures are of the binary before signing,
  and a signature adds bytes that were not measured). The `tongs` bytes of the two Linux targets are those of the build
  of `b32c9e1`, which `tongs --version` names (`tongs 0.1.0 (b32c9e1d0 <target>)`).
- What the binary links was read with `objdump -p` on the Linux files (`NEEDED` and `Version References`) and `otool -L`
  and `otool -l` (`LC_BUILD_VERSION`) on the macOS files. The section sizes are `objdump -h`.

| Target | Archive, bytes | `tongs`, bytes | Links | Needs |
|---|---|---|---|---|
| `x86_64-unknown-linux-gnu` | 4,769,749 | 10,724,056 | `libgcc_s.so.1`, `libpthread.so.0`, `libdl.so.2`, `libc.so.6` and the loader | glibc symbols up to `GLIBC_2.28` |
| `aarch64-unknown-linux-gnu` | 4,484,860 | 9,377,728 | the same four and the loader | glibc symbols up to `GLIBC_2.28` |
| `aarch64-apple-darwin` | 4,243,287 | 8,732,560, before signing | `Security`, `CoreFoundation`, `libiconv`, `libSystem` | macOS 11.0 or newer |
| `x86_64-apple-darwin` | 4,548,541 | 9,651,396, before signing | the same four | macOS 11.0 or newer |

The Linux binaries are dynamic, position-independent executables, not static ones: `file` says `dynamically linked`, and
they need the loader and the four libraries above. Since glibc 2.34 `libpthread` and `libdl` are stubs of `libc` (glibc's
release notes for 2.34), which is why a machine newer than the 2.28 floor still has them. The binary carries no root
certificates (it uses the platform's verifier). Each archive is 44.5 to 48.6 % of its binary `[derived]`. The x86_64 Linux
binary is 1,346,328 bytes (14.4 %) larger than the aarch64 one `[derived]`: its `.text` is 7,791,049 bytes against
6,385,528 and its `.rodata` 1,082,021 against 1,014,088, and its unwind tables are about the same size (1,024,536 and
1,033,580).

Where the growth since the 7.4 MB baseline of the sections below came from, as far as it was measured. On
`aarch64-unknown-linux-gnu` the binary is 1,967,048 bytes larger than the baseline's 7,410,680 (+26.5 %, about 30 steps
of 64 KiB) and 1,901,512 larger than the 7,476,216 bytes of the cold-dependency cut (+25.4 %) `[derived]`.

- By section, from `objdump -h` of this binary against the 2026-12-11 section table below (whose figures are rounded to
  0.01 M) `[derived]`: `.text` 6.39 M against 4.97 M (+1.42 M, 72 % of the growth), `.rodata` 1.01 M against 0.87 M
  (+0.14 M), the unwind tables (`.eh_frame`, its header, the LSDA) 1.03 M against 0.80 M (+0.23 M), `.rela.dyn` 0.45 M
  against 0.42 M (+0.03 M), `.data.rel.ro` 0.35 M against 0.32 M (+0.03 M).
- Two parts were measured when they were added, on aarch64 Linux builds: the check of the file after `write` and `edit`
  (commit `94ac9db`), +196,608 bytes (3 steps of 64 KiB), and the `page` tool (commit `9010f68`), +393,216 bytes (6
  steps). Those two measurements are not recorded in this tree, so the figures cannot be checked from it.
- The rest, about 1.38 million bytes `[derived]` (1,967,048 less the two above), is not attributed. The changelog lists
  what was built since the baseline (the sandbox, the notes memory, the inbox and outbox, `tongs doctor`, the speed
  figures, the retries, the `show` keys, the empty-answer ask and more), and no one of them was measured alone. The only
  crates `Cargo.lock` has gained since commit `dd810e6` are `landlock`, `seccompiler` and `enumflags2` (with its
  derive), which the Linux sandbox uses (`crates/tongs-core/Cargo.toml` builds them for Linux only); their bytes were
  not measured.

## Conditions

- Tree: commit `dd810e6` (version 0.1.0, before the release).
- Target: `aarch64-unknown-linux-gnu`, one 20-core arm64 Linux machine, rustc 1.93.1.
- Profile: the release profile of `Cargo.toml` at that commit (`lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`,
  `panic = "unwind"`, `overflow-checks = true`, and no package override), built as `tools/release/package.sh` builds it.
  The package overrides taken since are in "The cold dependencies, timed".
- Baseline: **7,410,680 bytes**. On this target the file grows in steps of 64 KiB, so a small change can show as zero or
  as one whole step. The deltas below are over the sum of the allocated sections (7,397,995 bytes), which does not
  have that step.
- Timing rows were taken with the variants interleaved on a machine other work was using (CPU pressure 50–70 %). The
  ruler is the same build measured against itself: ±5 % for the start time, ±1–3 % for the loop and tree budgets. A
  difference inside the ruler is written as ±0.
- Other targets were not measured that day. An x86_64 or macOS binary has a different size; the four release targets
  are in "The release build, 2026-12-13".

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
uses the platform's verifier) and, in this native build, links only libc, libgcc_s and the loader (the release
archives' link lists are in "The release build, 2026-12-13"). Crates that appear twice in `Cargo.lock`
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
- The cold-dependencies row is the cut that was taken. Its own measurements, on a later tree, are in "The cold
  dependencies, timed".

Compressed, as a download: the baseline is 3.52 MB with gzip -9, 2.87 MB with zstd -19, 2.46 MB with xz. At
`opt-level = "s"` it is 2.75 / 2.31 / 1.99 MB; `"z"` compresses to the same size as `"s"`.

## The cold dependencies, timed

The cut "Decisions" had left open until a TLS handshake and a `grep` over a large tree were timed. It gives fourteen
dependencies `opt-level = "s"` and leaves the rest of the profile alone: the TLS stack (`rustls`, `rustls-webpki`,
`rustls-pki-types`, `rustls-native-certs`, `rustls-platform-verifier`, `hyper-rustls`, `tokio-rustls`), the `grep` engine
(`regex`, `regex-automata`, `regex-syntax`, `aho-corasick`) and the matchers of `.gitignore` rules, globs and diffs
(`ignore`, `globset`, `similar`).

Conditions:

- Tree: commit `167116a`. Same machine, target and toolchain as above; the release profile built as
  `tools/release/package.sh` builds it (`TONGS_BUILD_SHA` set and the build paths remapped as that script remaps them),
  with `cargo build --release --locked -p tongs-cli`.
- Size: **7,738,360 bytes** without the overrides and **7,476,216** with them: −262,144 bytes, −3.4 % (four steps of
  64 KiB). The sum of the allocated sections goes from 7,697,031 to 7,415,543 bytes: −285,488, −3.7 %.
- The two binaries ran in turn, A B A B, the first seat changing every round, on the machine's ten Cortex-X925 cores.
  A run is one `tongs` process, clocked from its start to its exit. The wall time is the clock around it; the CPU time is
  the process's own, all its threads. The ruler is the base binary run against a copy of itself the same way, right
  after: the column "base / base".
- Other work was on the machine for every row but search 2 (`some` CPU pressure 54–84 % over ten seconds; 0 % for that
  row).

What was run:

- The four searches: `tongs run PROMPT` with the chat's tools, against the repository's own fake server answering with
  one `grep` call and then a text. The work folder is the cargo registry's sources on the machine: 512 crates, 30,322
  files, 633 MB. A run includes the process start, the state directory and a new session written in it, the connection
  to the server and its requests, the search and the exit. 40 runs a binary. The patterns, and what the tool answered:
  - Search 1, every file: `deny\(unsafe_op_in_unsafe_fn\)`, 27 matches in 27 files.
  - Search 2, files named `*.rs` (`glob`): `unsafe_op_in_unsafe_fn`, 69 matches in 58 files.
  - Search 3, files named `*.rs`: `[Uu]nsafe_op_in_[Uu]nsafe_fn`, 69 matches in 58 files.
  - Search 4, files named `*.rs`: `\b[a-z]+_[a-z]+_in_[a-z]+_fn\b`, 65 matches in 58 files.
- Two prompt runs: `tongs run -p`, one prompt and no tools, 150 runs a binary. The server is the same fake behind a TLS
  listener on the machine, with a self-signed certificate for `127.0.0.1`. tongs has no flag for a certificate file, and
  without one the run ends as `connect: … invalid peer certificate: UnknownIssuer` (exit 69). The platform's verifier on
  Linux reads its roots from `SSL_CERT_FILE`, so each process was given the certificate that way. The `http` row is the
  same run to the same fake with no TLS; what the handshake adds to a run is the difference between the two rows.
- In one process, 1,200 times a binary after 20 unrecorded: a transport for the endpoint and its first request
  (`GET /v1/models`), which is how `OpenAi::connect` begins. Every time is a new connection and a new handshake.

Wall time of one run, in milliseconds: median (minimum–maximum).

| Measurement | runs | base | cold dependencies | cold / base | base / base |
|---|---|---|---|---|---|
| search 1 | 40 | 494.79 (483.50–512.04) | 498.89 (485.62–523.86) | 1.008 | 1.002 |
| search 2 | 40 | 372.83 (356.78–384.51) | 377.79 (365.82–384.67) | 1.013 | 1.000 |
| search 3 | 40 | 382.72 (373.76–394.78) | 383.96 (375.35–394.99) | 1.003 | 1.000 |
| search 4 | 40 | 616.81 (605.45–636.47) | 622.90 (612.18–648.04) | 1.010 | 0.999 |
| one prompt over `https` | 150 | 17.64 (14.55–38.67) | 17.67 (14.62–56.57) | 1.001 | 0.990 |
| one prompt over `http` | 150 | 17.12 (13.70–48.25) | 16.44 (13.08–147.68) | 0.961 | 1.002 |

CPU time of one run, in milliseconds: median (minimum–maximum).

| Measurement | runs | base | cold dependencies | cold / base | base / base |
|---|---|---|---|---|---|
| search 1 | 40 | 462.67 (457.84–479.13) | 467.74 (464.08–489.70) | 1.011 | 1.006 |
| search 2 | 40 | 336.77 (334.98–342.21) | 341.86 (340.26–347.39) | 1.015 | 0.999 |
| search 3 | 40 | 355.20 (352.83–362.25) | 357.81 (354.48–369.94) | 1.007 | 0.999 |
| search 4 | 40 | 586.61 (580.30–594.99) | 592.84 (587.58–600.62) | 1.011 | 1.002 |
| one prompt over `https` | 150 | 2.58 (2.46–3.25) | 2.58 (2.45–3.29) | 1.001 | 0.989 |
| one prompt over `http` | 150 | 1.52 (1.08–1.91) | 1.52 (1.10–1.86) | 1.003 | 1.007 |

A prompt run waits more than it computes: 13–148 ms of wall time around 1.1–3.3 ms of CPU. Its wall-time ratios are
scheduling noise, and its CPU column is the one to read.

In one process, the first request over `https`: 1,200 samples a binary.

| | base | cold dependencies | cold / base | base / base |
|---|---|---|---|---|
| wall, µs, median (minimum–maximum) | 2,257 (2,165–5,420) | 2,256 (2,160–6,629) | 1.000 | 1.000 |
| CPU a request, µs `[derived]` | 1,447 | 1,447 | 1.000 | 1.000 |

The CPU a request is each process's own CPU time over its sixty requests.

**Outcome: the cut is taken.** The rule was to take it if the binary was at least 3 % smaller and no median was slower
by more than 5 % and by more than the run-to-run spread. The binary is 3.4 % smaller. The cost is on the searches: search
2 takes 1.5 % more CPU and 1.3 % more wall time, the others from 0.3 % to 1.1 %, where the ruler moves at most 0.6 % of
CPU and 0.2 % of wall time. So the searches are slower by more than the spread and by less than 5 %. The TLS rows do not
move: over `https` the ratio of the medians is 1.001 in CPU and in wall time, where the ruler gives 0.989 and 0.990, and
in one process 1.000, where the ruler gives 1.000.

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

- **Taken:** only the cold dependencies at `opt-level = "s"` (−3.4 % of the binary). Timed, a `grep` over a large tree
  takes at most 1.5 % longer and a TLS handshake with its first request the same within the noise ("The cold
  dependencies, timed").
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
commit (12.5 MB, before the release profile; with the release profile the same target was 7,410,680 to 7,476,216 bytes on
2026-12-11, as measured above, and is 9,377,728 bytes in the 0.1.0 build of 2026-12-13). Those rows, with each tool's
version, how it was installed and what was counted, are in `tools/bench/results/`. The Linux result file's own sentence,
"7.2–7.4 MB" for that target, is an older figure that this page does not support; the file is left as it was written.

## The gate (2026-12-13)

**The rule** (the owner's, 2026-12-13; `docs/rust-quality.md` R43, `AGENTS.md` "Never"): the unpacked `tongs` file of
every released target is under 10,000,000 bytes, now and for every feature after. A file of exactly 10,000,000 bytes is
over it. `tools/check-size.sh FILE...` prints each size and the room left, and exits 1 on a file at or over the limit; its
self-test mode plants files at 0 and 7,000,000 bytes, one byte under the limit, at it, one byte over, and 12,000,000 bytes, a run of three
with the middle one over, and the three misuses (missing path, a directory, no argument). It runs:

**0.1.1 is the one exception, by the owner's call:** its x86_64 Linux binary is 10,107,688 bytes (skills, the thinking view, the lookup fold, the title), and the
gate's limit is 10,250,000 for that release only (`tools/check-size.sh`, `PIN(2026-12-13)`). The way back under 10,000,000
is in [`roadmap.md`](roadmap.md), 0.1.2.

- in `ci.yml`, on `target/release/tongs` of the `release-build` job of every pull request, and its self-test and
  shellcheck in `release-scripts`;
- in `release.yml`, on the unpacked binary of the archive of every target right after its build (`linux`, `macos`), and on
  the signed macOS binaries (`verify-mac`), because a signature adds bytes to the file that ships. A release over the
  limit stops before the archive is uploaded.

A feature round states the size before and after in its description. The room comes back by the cuts below, in this
order: code nobody waits on first (a crate at `"z"`, then `"s"`), a package at a time, each timed against a copy of
itself with `tools/bench/ab.py` (and the budget tests of `tongs-core`, `tree_overhead`, `loop_overhead` and `overhead`,
run with their ignored tests and their output shown, and the frame-time mode of the `tongs-tui` `demo` example). A cut that costs more than 3 % on a path a person waits for is not taken without saying so.

### Where the bytes went

Conditions: tree `b32c9e1`, target `aarch64-unknown-linux-gnu` on the same 20-core arm64 Linux machine as above, rustc
1.93.1, the release profile built as `tools/release/package.sh` builds it (the same path remapping, `TONGS_BUILD_SHA`
set), one target directory a variant. "File" is the unpacked binary; "alloc" is the sum of its allocated sections,
which does not have the 64 KiB steps of this target's file size. Baseline: **9,311,224 bytes** (alloc 9,251,182). The
release workflow's archive of the same tree has 9,377,728 on this target (manylinux userland, measured from that archive): 66,504
more, one 64 KiB step and the other toolchain.

The binary grew from 7,410,680 bytes (`dd810e6`, 2026-12-11) to this in 56 commits: `.text` from 4.97 to 6.38 MB, `.rodata`
0.87 to 1.01, the unwind tables (`.eh_frame`, its header and the LSDA) 0.80 to 1.03, `.rela.dyn` 0.42 to 0.45 (an unstripped
build of this tree, `size -A`; no new crate but `landlock` and `seccompiler` for the sandbox). The three largest terms,
`.text` by crate (`cargo-bloat` 0.12.1, by crate with the standard library split out, an estimate from symbol names; 6.1 MiB in all):

| Term | `.text` | Share | What it could give |
|---|---|---|---|
| `tongs_core` | 1.2 MiB | 19.8 % | the loop, the session tree, the file tools: `"s"` gives −478,092 and costs 13 % on the tree (below). Not taken |
| `core`, `alloc`, `std` generics | 1.0 + 0.14 + 0.15 MiB | 21.8 % | instantiated by whichever crate uses them, so they shrink with that crate's level; no lever of their own |
| `tongs` (the CLI) | 862.8 KiB | 13.8 % | arguments, help, config, `doctor`, the chat controller, the headless printing: nobody waits on it. `"z"` gives −1,174,392 |

Then `tokio` 632 KiB (10.1 %; `"s"` gives only −29,668: its generics are instantiated in the crates that use them),
`tongs_tui` 383 KiB (6.1 %), `rustls` 283 KiB (already at `"s"`), `regex_automata` 215 KiB, `ring` 149 KiB, `regex_syntax`
119 KiB, `serde_json` 113 KiB, `pulldown_cmark` 106 KiB, `hyper` and `hyper_util` 84 and 83 KiB. Duplicate versions
(`cargo tree -d`): `syn` 2 and 3 and `thiserror` 1 and 2 are macros only, `windows-sys` is not built here: nothing to take.

### The levers

Each row is one build against the baseline (alloc bytes; the "cost" column is from the runs of the next section, and
"not timed" means the row was only sized). `z` and `s` are `opt-level`; "set" names the packages given the level.

| Lever | File | Alloc | Cost |
|---|---|---|---|
| `tongs-cli` `s` | 8,459,256 (stripped by hand) | −843,236 (−9.1 %) | not timed |
| `tongs-cli` `z` | 8,131,576 | −1,174,392 (−12.7 %) | start +1.5 % and +1.3 %, `grep` +0.3 % CPU, `https` ±0.4 % |
| `tongs-cli` `z` and `ring` `s` (**taken**) | 8,000,504 | −1,257,520 (−13.6 %) | next section |
| `ring` `s` alone, on top of `z` | | −83,128 | `https` CPU +3.3 %, wall ±0 |
| the HTTP client's wire at `s` (11 packages) on top | 8,000,504 | −56,540 | `grep` +1.9 %, tree view +2.5 %: not taken |
| the HTTP wire without `tokio`, `tokio-util`, `futures-util` | 8,000,504 | −27,768 | `grep` CPU +7.9 %: not taken (layout, see below) |
| `serde`, `serde_json`, `serde_core` `s` | | −3,292 | nothing to gain |
| `tongs-tui`, `pulldown-cmark`, the `unicode-*` crates `s`, on top of the HTTP row | 7,869,432 | −133,212 | view +10 %, frame +11 %, reduce +8.8 % (10 to 11 µs; measured with every TUI-side crate at `s`): the first lever to take if room is needed |
| the same at `z`, with `crossterm`, `landlock`, `seccompiler` and the small crates, on top of the HTTP row | 7,738,360 | −221,188 | view 4.1×, frame 3.1×, reduce 2.0× (10 to 41 µs): not taken |
| `tongs-tui` `s` alone | 9,114,616 | −146,896 | not timed |
| `tokio` `s` alone | 9,245,688 | −29,668 | |
| `tongs-core` `s` | 8,786,936 | −478,092 (−5.2 %) | tree open +13.5 %, view +13.0 %, switch +12.6 %; CLI paths ±1 %: not taken |
| cli, tui, HTTP, cold crates `s`, `tongs-core` `s` | | −1,815,576 (−19.6 %) | the floor of this table |
| linking with the toolchain's `lld` | | +5,345 | |
| `lld` with identical-code folding set to all | | −69,588 (−0.85 %) | not taken: a linker change on a target where `bfd` is the default, and a per-target flag |
| `panic = "abort"` | | about −1.0 MB (the 2026-12-11 row, not measured again) | not taken: the reason holds. A panic must unwind so the drop guards end the MCP server groups (`docs/mcp.md` "A panic") and the terminal hook gives the terminal back (`chat/term/hold.rs`, `chat/runtime/tasks.rs`) |

`opt-level = "z"` on the binary crate beats `"s"` by 309,496 bytes (`tongs-cli` `s` with the same other levels: 8,246,618
against 7,937,122). An override on the binary crate drops the profile's `strip` (the 2026-12-11 note): the override
carries `strip = "symbols"` itself, and the file comes out stripped (cli `s` without it: 10,712,880 bytes; with it:
8,328,184 for `tongs-cli` and `tongs-tui` at `s`).

### What the taken set costs

`tools/bench/ab.py`, 60 rounds (read, edit: 100) of base, taken and a third file that is a copy of the base, the first
seat changing every round, on the ten Cortex-X925 cores (`taskset`), machine at CPU pressure about 1 %. Each run is one
process; the table gives the median of the wall time and of the process's own CPU time in ms, and the ratio to the base.
The last column is the ruler: the copy of the base against the base. Every arm runs from its own copy in one folder:
with the base file in the build directory and the copy elsewhere the ruler read 0.89 on `--version` (two files of one
build start at different speeds), and the first runs of this round were discarded for it. `grep`: `tongs run` with the
chat's tools over the cargo registry's sources (30,322 files, 633 MB) against a scripted server (`ab.py` has one) that
answers one `grep` call and then a text; `read`, `edit`: the same with an 8,000,000-byte file (the file tools refuse more
than 8 MiB; the first version of this runner measured a refused call, and now stops unless the scripted call finished);
`https`: `tongs run -p` against the same server behind TLS, the certificate given as `SSL_CERT_FILE`.

| Measurement | Base | Taken | Taken / base | Ruler |
|---|---|---|---|---|
| `--version`, wall | 1.08 | 1.10 | 1.019 | 0.993 |
| `--version`, CPU | 1.00 | 1.02 | 1.019 | 1.001 |
| `--help`, wall | 0.97 | 0.98 | 1.013 | 0.998 |
| `--help`, CPU | 0.90 | 0.91 | 1.013 | 0.998 |
| `grep`, wall | 447.84 | 449.23 | 1.003 | 0.997 |
| `grep`, CPU | 409.66 | 413.42 | 1.009 | 0.998 |
| `read`, wall | 38.45 | 38.47 | 1.001 | 1.009 |
| `read`, CPU | 11.67 | 11.87 | 1.017 | 0.997 |
| `edit`, wall | 57.66 | 58.30 | 1.011 | 1.018 |
| `edit`, CPU | 16.73 | 16.90 | 1.010 | 1.006 |
| `https`, wall | 26.31 | 26.21 | 0.996 | 1.003 |
| `https`, CPU | 4.78 | 4.94 | 1.033 | 0.999 |

Nothing waited for is over 3 %. `--version` and `--help` start 0.01 to 0.02 ms later. The `https` CPU is 0.16 ms of a run
that waits 26 ms, and is the handshake's C code at `-Os`; its wall time does not move, which is why `ring` stays in.
`tools/bench/tui.py` (first screen, three runs each, base then taken): 23, 17, 22 ms and 21, 18, 17 ms; idle memory 10.4 and
9.3 MB; idle CPU 0 ms both.

The budget tests of `tongs-core` and the TUI's frame time, 20 rounds, the same interleaving, the test build of the taken
set's `ring` override (`cli` is not in those binaries): loop run 0.4585 ms (ratio 0.918, ruler 0.819: the machine
drifted under that run, and it reads as no difference), tree open 18.93 ms (0.980, ruler 0.984), view 13.70 (0.980,
0.986), switch 8.459 (0.963, 0.980), `Session::tree` 1.644 (0.958, 0.969), `Session::prices` 52.01 (0.814, 0.998: faster,
not explained: `ring` is the only change in that build). The TUI, with its crates at 3: view p50 10 µs (1.000), frame
17 µs (1.000), reduce 7,893 ns (1.001), tree overlay 86 µs (1.000). The rows that price the levers not taken come from
the same runner, in earlier runs of 20 rounds each: the TUI at `s` and at `z` (table above), `tongs-core` at `s` (tree
open, view, switch +13 % against a ruler of +1 to +2 %, loop run +4.6 %, `Session::prices` +7.6 %).

One result to read with care. The HTTP wire without `tokio` (`grep` +7.9 % CPU, ruler 0.998) measured worse than the same
wire with `tokio` (`grep` +1.9 %), and neither package is on the path of a file search. The `grep` loop is tight
`memchr` and automaton code, and a tight loop can move with where the linker puts it (a hypothesis, not tested): any change of the binary can draw
±2 % there. So the set was chosen by the measured cost of the finished binary, not of a package, and a later cut is
judged by the same runner on its own build.

### Decision, and what is predicted for the other targets

- **Taken:** `tongs-cli` at `"z"` (with `strip = "symbols"` in the same block) and `ring` at `"s"`, in `[profile.release.package]`:
  the file goes from 9,311,224 to **8,000,504 bytes (−14.1 %)**, the allocated sections from 9,251,182 to 7,993,662
  (−13.6 %). Built from `Cargo.toml` alone, the binary is byte-identical to the build made with the same overrides on the command line
  and has no symbol table.
- **Not taken, in the order to take them if more room is needed:** `tongs-tui` and its markdown and Unicode crates at `"s"`
  (−133,212, view +10 % of 10 µs); the HTTP wire (−56,540, `grep` +1.9 %); `tongs-core` at `"s"` (−478,092, tree +13 %); the
  TUI at `"z"` (4× on the view); `lld` with identical-code folding on the Linux targets (−0.85 %, where `lld` is already the linker on
  x86_64 since rustc 1.90 `[derived]`); `panic = "abort"` (refused).
- **Predicted for the other targets** `[derived]`, from the release workflow's archives of `b32c9e1` (x86_64 Linux 10,724,056;
  aarch64 Linux 9,377,728; x86_64 macOS 9,651,396; aarch64 macOS 8,732,560 bytes). Two readings: the same share off
  (×0.8592, the file ratio here) and the same bytes off (−1,310,720). The code is bigger on x86_64, so the bytes saved are
  probably more than here, and the share is the likelier of the two for the text and the bytes for the tables:

  | Target | Today | Same share | Same bytes |
  |---|---|---|---|
  | x86_64 Linux | 10,724,056 | 9,214,455 | 9,413,336 |
  | aarch64 Linux | 9,377,728 | 8,057,646 | 8,067,008 |
  | x86_64 macOS | 9,651,396 | 8,292,791 | 8,340,676 |
  | aarch64 macOS | 8,732,560 | 7,503,297 | 7,421,840 |

  The macOS rows are before the signature, which adds about 75 KB of page hashes (32 bytes for each 4 KiB page) and the
  certificate chain `[derived]`.
  The x86_64 Linux band, 9.21 to 9.41 MB, is for the release workflow to confirm, and the owner's 9.3 MB is inside
  it. Its room under the limit, 0.59 to 0.79 MB, holds the 0.2 to 0.4 MB guessed for the features landing.

### The duplicate budget

**Why, and what the copies are.** An `nm` listing of the release binary showed the same generic function many times (`TopFields::read_as` 19 times, `DeserializeSeed::deserialize` 84, `parse_args` 9,
`DirStore::blocking` 16, `FnOnce` vtable shims 72). Measured on 2026-12-14 on the tree `f3f09e4e`
(`aarch64-unknown-linux-gnu`, rustc 1.93.1, an unstripped build with `-C symbol-mangling-version=v0`, whose names carry the
type arguments), nearly all of those are different bodies of one generic function, one per type: 19 entry types' derived
readers (83,112 bytes; the glue they share is about 0x150 bytes each), 69 types behind the 84 seed readers (a type has two only
in `engine::openai::chunk`), nine `Args` visitors, 16 store operations, 11 `act` async blocks. A wrapper cannot make them one,
and routing them through `serde_json::Value` would keep the visitor count, move the work onto the journal read and change the
text of the `Malformed` and `BadArguments` errors, so none of it was taken. What is a copy is the same instance built twice:
`tongs-core` is built at `opt-level = 3` and the `tongs` crate at `"z"`, and a closure or an `async fn` body is inlined across
crates, so the `tongs` crate builds its own copy of the future of a `tongs-core` `async fn` that it reaches. At `f3f09e4e`
110,284 bytes of tongs functions were such twins (`tools::page` 45,812, `engine::openai` 34,556, the rest under 3,400 each).

**What was taken, step by step** (one build per row, the same commands as the baseline: `cargo build --release --locked -p
tongs-cli`, stripped by the profile; "code" is the sum of the sizes of the function symbols of the v0 build of the same tree):

| Step | File | Alloc | Code | Result |
|---|---:|---:|---:|---|
| baseline `f3f09e4e` | 8,590,344 | 8,532,018 | 5,701,776 | |
| `tools::page::open` returns a boxed future | 8,459,272 (−131,072) | 8,452,622 (−79,396) | 5,648,680 (−53,096) | the 132 page-chain symbols that the `tongs` crate built were 47,636 bytes; the page twins are gone |
| `sorted_map` and `sorted_set` (or an insert loop) at eight cold sites | 8,459,272 | 8,417,646 (−34,976) | 5,622,908 (−25,772) | `slice::sort` instances 205 to 156, 117,456 to 97,832 bytes; `BTreeMap::insert` stays 18 copies |
| total | −131,072 | −114,372 | −78,868 | |

The file of this target moves in steps of 64 KiB, so the allocated sections are the finer measure. Not taken, each under the
3 KB that was the floor for a step, or not a copy: the generic shell of `DirStore::blocking` moved into a non-generic `launch` (16
state machines 21,672 to 19,120 bytes, −2.5 KB; reverted), the same for `tools::support::blocking` (−340 bytes), `read_as` and
`parse_args` (distinct bodies), the 69 seed readers, the 72 `FnOnce` shims (the work bodies of two families already erased:
19 in `tools::support::blocking`, 17 in `DirStore::blocking`), the 11 `act` closures, and direct `spawn_blocking` sites through the
erased helpers (predicted under 3 KB from the two experiments above). What was left, and is not ours to change in this round:
the 34,600 bytes of `engine::openai` twins (the chunk types' readers, built in both crates; measured and left, in files another
change was editing); and 151,392 bytes of duplicated names of dependencies (`core::slice::sort`, `hyper`, `rustls`
instances), each under 8 KB.

Hot paths on the same host (a 20-core arm64 machine; load average 1.08 to 2.03 at the readings before the runs), the three
budget tests with their ignored tests, on one test thread. `B` is `f3f09e4e`, `N` is this change, and `C` is a copy of `B`'s
own test file, which is the ruler: what two runs of identical code differ by on this machine. Ten blocks of `B N C C N B`
(20 runs of each file), medians:

| Metric | `B` | `N` | `C` | `N / B` | `C / B` |
|---|---:|---:|---:|---:|---:|
| `overhead` request p50 (ms) | 0.009 | 0.009 | 0.009 | 1.000 | 1.000 |
| `overhead` whole turn p50 (ms) | 0.014 | 0.014 | 0.014 | 1.000 | 1.000 |
| `overhead` run-API whole turn p50 (ms) | 0.019 | 0.020 | 0.019 | 1.053 | 1.000 |
| `overhead` `DirStore` synced append p50 (ms) | 4.498 | 4.530 | 4.700 | 1.007 | 1.045 |
| `loop_overhead` per run p50 (ms) | 0.5865 | 0.5895 | 0.532 | 1.005 | 0.907 |
| `loop_overhead` per model turn p50 (ms) | 0.293 | 0.295 | 0.266 | 1.007 | 0.908 |
| `loop_overhead` tool plan+run p50 (ms) | 9.479 | 8.476 | 9.622 | 0.894 | 1.015 |
| `tree_overhead` `open_session` / `view_session` / `switch` p50 (ms) | 22.16 / 12.27 / 7.951 | 22.17 / 12.24 / 7.951 | 22.17 / 12.25 / 7.971 | 1.000 / 0.998 / 1.000 | 1.000 / 0.999 / 1.003 |
| `tree_overhead` `Session::tree` / `Session::prices` p50 (ms) | 2.312 / 10.91 | 2.312 / 10.89 | 2.316 / 10.90 | 1.000 / 0.998 | 1.002 / 0.999 |

`N / B` is inside `C / B` wherever the ruler is wide (the loop rows: identical code differs by 9 %, with runs from 0.287 to
0.715 ms in one arm). The `run-API` turn shows two levels in all three files, 0.019 to 0.020 ms and 0.041 to 0.044 ms (4 of 20
runs of `B`, 4 of 20 of `C`, 2 of 20 of `N` at the higher one), so its 5 % is the step between two 1 µs readings. An earlier
paired `B N N B` × 3 run of a tree that also changed the always-allow key and the stop check's map (both since put back) gave
the same picture, with a `DirStore` append of 5.746 ms for `B` and 6.342 ms for `N`, which the ruler of the later run
(4.498, 4.530, 4.700 ms) did not reproduce; `store/dir.rs` is the same file in every arm. The append is an `fsync`, the device's
wait and not the CPU's, so a wrapper's few nanoseconds are under it.

**The guard.** `tools/release/size-dups.sh` builds the release profile unstripped with v0 names in `target/size-dups`
(`RUSTFLAGS="-C symbol-mangling-version=v0" cargo rustc … -- -C strip=none`), lists it with GNU `nm` (`-S -C`, sizes in decimal), and
`tools/check-size.sh --dups TRIPLE LISTING` adds up the sizes of the tongs functions that exist in more than three copies:
a symbol is a tongs one when its name or its type arguments have a `tongs`, `tongs_core` or `tongs_tui` path; two symbols are
copies of one function when their names are equal with every generic argument cut; `drop_in_place` is left out, because the glue
of a type is one copy by nature. The sum is pinned per target (`DUPS_PIN_AARCH64_LINUX` in `tools/check-size.sh`,
`PIN(2026-12-14)`) with the table behind it (`tools/release/size-dups.aarch64-unknown-linux-gnu.tsv`: bytes, copies, function). A
change that raises the sum fails with exit 1 and names each function that grew (bytes and copies, now and in the table) or is
new. A new entry kind, tool or store operation adds one reader, visitor or shim and so moves the sum: that is the point, and
the move is a new pin with a dated `PIN` line and the reason. A target with no pin (x86_64 and the macOS ones are not measured
here) is refused by name, exit 2. The budget counts copies of one function name, so a two-copy twin, which is what `tools::page::open` was, is outside it
(64,676 bytes of tongs functions with a name that appears twice remain, 34,600 of them in `engine::openai`), and its pin is this tree's: a change merged beside it needs the script's repin mode and a new pin. The listing needs GNU `nm`, which reads v0 names, so it runs on Linux. The script took 84 s on the 20-core arm64 build host from an empty `target/size-dups`, dependencies
included (the stripped release build of the same tree took 78 s there); a CI runner's time was not measured, and it is a second
full build, so it is a step of the release checklist (`docs/releasing.md`, `just size-dups`) and not of every pull request. Two builds
of the same tree, in two target directories, gave the same 647,608 bytes.
The self-test of `tools/check-size.sh` plants listings (a grown copy, a fifth copy, a function the table does not know, a function
that falls to three copies, a listing that is not v0, a table that does not sum to its pin, a target with no pin) and needs no build.

## 2026-12-14 — Release profile on x86_64 Linux (`opt-level = 3` on `tongs-core` and `tongs-tui`, `panic = "unwind"`)

Conditions: 64-core `x86_64-unknown-linux-gnu` host, comparing `770d4c4` (`B`, the `0.1.1` baseline before the
`0.1.2` size-and-memory pass) against `1d4d94f` + `hydrate_tree_in_place` + `[profile.release]` with `panic = "unwind"`,
`opt-level = "s"` globally, `opt-level = 3` on `tongs-core`, `tongs-tui`, `memchr`, and `serde_json`, and `opt-level = "z"`
(with `strip = "symbols"`) on `tongs-cli` (`N`).

Earlier in the `0.1.2` pass, letting `tongs-core` and `tongs-tui` inherit global `opt-level = "s"` shrank the binary to
8,099,488 bytes (with `panic = "unwind"`), but regressed the session-tree, loop, and TUI frame budgets by 4 %–15 %
(matching the 2026-12-12 `docs/size.md` table above). Pinning `tongs-core` and `tongs-tui` back to `opt-level = 3` keeps
the release binary comfortably under 10,000,000 bytes while matching or beating `770d4c4` on the hot paths:

- `target/release/tongs` on `x86_64-unknown-linux-gnu`: **10,129,248 bytes** (`770d4c4`) -> **9,335,496 bytes** (`N`),
  **−793,752 bytes (−7.84 %)**, **664,504 bytes** under the 10,000,000-byte gate (R43).

### Paired interleaved `B N N B` × 3 budget run (6 samples per arm, 1 warmup each)

Single-threaded execution of the ignored budget tests (`tree_overhead`, `loop_overhead`, `overhead`) and the
`tongs-tui` `demo` frame-time runner, interleaved in `B N N B` order for three blocks (6 samples per arm; medians and
all six raw samples per arm reported):

| Metric | `B` (`770d4c4`) median | `N` (candidate) median | Delta | Raw 6 samples (`B` vs `N`) |
|---|---:|---:|---:|---|
| `tree_overhead` `open_session` p50 (ms) | 25.376 | 26.005 | +2.48 % | B: `[25.888, 25.390, 25.492, 25.361, 25.238, 25.209]` / N: `[28.233, 26.067, 25.901, 25.949, 25.951, 26.060]` |
| `tree_overhead` `view_session` p50 (ms) | 19.492 | 16.152 | −17.14 % | B: `[20.006, 19.470, 19.514, 19.441, 19.599, 19.217]` / N: `[16.136, 16.396, 16.279, 16.142, 16.034, 16.162]` |
| `tree_overhead` `switch` p50 (ms) | 9.476 | 7.423 | −21.67 % | B: `[9.414, 9.489, 9.556, 9.361, 9.471, 9.482]` / N: `[7.507, 7.229, 7.703, 7.339, 7.272, 7.657]` |
| `tree_overhead` `Session::tree` p50 (ms) | 2.279 | 2.917 | +27.99 % (+0.64 ms; memory-bound cost) | B: `[2.245, 2.263, 2.296, 2.312, 2.366, 2.240]` / N: `[2.888, 2.987, 2.886, 2.947, 2.887, 3.087]` |
| `tree_overhead` `Session::prices` p50 (ms) | 67.644 | 10.812 | −84.02 % (6.26× faster) | B: `[67.433, 67.937, 67.527, 67.268, 68.222, 67.761]` / N: `[10.967, 10.819, 10.777, 10.804, 10.767, 11.275]` |
| `loop_overhead` per run p50 (ms) | 0.554 | 0.493 | −11.09 % | B: `[0.504, 0.516, 0.581, 0.574, 0.587, 0.535]` / N: `[0.453, 0.547, 0.495, 0.491, 0.477, 0.496]` |
| `loop_overhead` per model turn p50 (ms) | 0.277 | 0.246 | −11.17 % | B: `[0.252, 0.258, 0.291, 0.287, 0.294, 0.268]` / N: `[0.226, 0.274, 0.248, 0.245, 0.238, 0.248]` |
| `loop_overhead` tool plan+run p50 (ms) | 17.483 | 17.621 | +0.79 % | B: `[17.531, 17.440, 17.417, 17.475, 17.491, 17.584]` / N: `[17.571, 17.695, 17.403, 17.534, 17.701, 17.671]` |
| `overhead` request p50 (ms) | 0.018 | 0.0185 | under 1 µs resolution | B: `[0.018, 0.018, 0.019, 0.018, 0.019, 0.018]` / N: `[0.019, 0.018, 0.020, 0.023, 0.018, 0.018]` |
| `overhead` whole turn p50 (ms) | 0.024 | 0.0255 | under timer resolution (+1.5 µs on a 1 µs step) | B: `[0.023, 0.024, 0.025, 0.023, 0.025, 0.024]` / N: `[0.026, 0.024, 0.027, 0.032, 0.024, 0.025]` |
| `overhead` run-API whole turn p50 (ms) | 0.0255 | 0.026 | under 1 µs resolution | B: `[0.025, 0.028, 0.026, 0.025, 0.025, 0.028]` / N: `[0.026, 0.027, 0.026, 0.028, 0.026, 0.026]` |
| `tongs-tui` 100k `view` p50 (µs) | 11 | 11 | 0.00 % | B: `[11, 11, 11, 11, 11, 11]` / N: `[11, 11, 11, 11, 11, 11]` |
| `tongs-tui` 100k `frame` p50 (µs) | 15 | 15 | 0.00 % | B: `[15, 15, 15, 15, 15, 15]` / N: `[15, 15, 15, 16, 15, 15]` |
| `tongs-tui` 100k `apply` mean (ns) | 110 | 99 | −10.00 % | B: `[116, 107, 120, 111, 105, 109]` / N: `[100, 102, 96, 108, 96, 98]` |
| `tongs-tui` 100k `apply+render` mean (ns) | 19,886.5 | 19,817.0 | −0.35 % | B: `[19704, 20106, 19633, 20037, 19993, 19780]` / N: `[19650, 19677, 19843, 20205, 19791, 19887]` |
| `tongs-tui` tree overlay, 200 nodes (µs) | 45.0 | 41.0 | −8.89 % | B: `[44, 45, 44, 45, 45, 45]` / N: `[40, 41, 41, 41, 41, 40]` |

Two notes on reading the table:

- `Session::tree` (+27.99 %, 2.279 -> 2.917 ms, +0.64 ms on a 5,000 ms budget) is the price of bounded session memory,
  not of a size cut (the +3 % gate governs size cuts): `open_session` sheds 2,030 inactive side and off-path entries
  (`Started`, `Head`, and 10 branch answers) on the 10k-entry fixture, and `Session::tree` reloads and SHA-256-verifies
  them on demand. `hydrate_tree_in_place` eliminated two redundant 10k-entry `Tree` clones, bringing `Session::tree`
  down from 3.273 ms to 2.917 ms and `Session::prices` from 11.363 ms to 10.812 ms.
- `overhead` whole turn (`0.024 -> 0.0255 ms`, +1.5 µs on a 1 µs reporting step), `overhead` request (+0.5 µs), and
  `overhead` run-API whole turn (+0.5 µs) sit under the timer's reporting resolution rather than representing a
  regression or a speedup.

### `tools/bench/ab.py` (20 rounds, `770d4c4` vs candidate, with `copy / base` ruler)

| Scenario & metric | `base` (`770d4c4`) | `alt` (`N`) | `alt / base` | `copy / base` (ruler) |
|---|---:|---:|---:|---:|
| `version`, wall (ms) | 1.45 (0.97–2.07) | 1.39 (0.92–2.05) | 0.961 | 0.998 |
| `version`, CPU (ms) | 1.37 (0.90–2.00) | 1.31 (0.84–1.92) | 0.962 | 1.003 |
| `help`, wall (ms) | 1.40 (1.00–2.37) | 1.43 (0.93–2.20) | 1.022 | 1.059 |
| `help`, CPU (ms) | 1.33 (0.92–2.28) | 1.36 (0.86–2.12) | 1.023 | 1.064 |
| `grep`, wall (ms) | 859.62 (846.85–868.44) | 302.57 (284.25–319.79) | 0.352 | 1.006 |
| `grep`, CPU (ms) | 768.94 (765.23–778.12) | 493.75 (487.50–499.48) | 0.642 | 1.008 |
| `read8`, wall (ms) | 99.14 (95.85–101.10) | 97.66 (94.39–103.13) | 0.985 | 0.995 |
| `read8`, CPU (ms) | 16.44 (14.82–17.23) | 15.01 (13.57–16.01) | 0.913 | 1.000 |
| `edit8`, wall (ms) | 183.00 (175.81–190.63) | 145.25 (139.47–152.72) | 0.794 | 0.996 |
| `edit8`, CPU (ms) | 58.98 (56.78–65.03) | 22.37 (20.49–24.28) | 0.379 | 0.985 |
| `https`, wall (ms) | 48.90 (43.88–107.17) | 49.22 (44.15–102.58) | 1.007 | 1.003 |
| `https`, CPU (ms) | 6.64 (5.86–7.91) | 6.66 (6.05–8.01) | 1.002 | 1.013 |

After the Markdown parser fixes (Series 3, +15,848 B) and removing unwired staged modules (Series 4, −4,128 B), the
`x86_64-unknown-linux-gnu` release binary stands at **9,347,216 bytes** (**−782,032 bytes / −7.72 %** vs `770d4c4`,
**652,784 bytes** under the 10,000,000-byte limit).

### Bounded session memory (`memory_bound`, 2,000 compacted turns on x86_64 Linux)

Verbatim output of `bench_2000_turns_heap_by_kind` (`crates/tongs-core/tests/memory_bound.rs`, release build on the
64-core `x86_64-unknown-linux-gnu` host, 2026-12-14):

```
=== 2,000-turn bench (2000 turns, 100 compactions, 10101 total entries, 6 resident, 10095 shed, slot 80 B) ===
journal on disk: 12.71 MiB (13322790 B)
Tree entries heap: 0.04 MiB (45603 B), container+index est: 1.16 MiB (1212120 B)
Projection messages: 9.19 KiB (9406 B), path pointers: 5 (40 B)
TOTAL accounted heap: 1.21 MiB (0.62 KiB/turn)
Linux RssAnon: before 0.45 MiB -> after 2.32 MiB (delta +1.87 MiB)
Breakdown by entry kind:
  header    :     2 entries |    0.03 MiB |    17.3 B/turn |  76.0%
  tool      :     1 entries |    0.01 MiB |     3.9 B/turn |  17.1%
  assistant :     2 entries |    0.00 MiB |     1.2 B/turn |   5.4%
  user      :     1 entries |    0.00 MiB |     0.4 B/turn |   1.6%
```

## 2026-12-14 — Post-0.1.2 breakdown and `regex` Unicode table trim (`B1`)

After hooks, `--freeze`, and `--output-schema` landed in `0.1.2` (`49d80be`), the released glibc-2.28 `x86_64-unknown-linux-gnu`
binary stood at **9,821,496 bytes** (178,504 under 10,000,000 B), and the native `x86_64-unknown-linux-gnu` release build
on the 64-core Linux build host stood at **9,826,752 bytes** (173,248 under 10,000,000 B).

### Unstripped ELF breakdown at `49d80be` (`x86_64-unknown-linux-gnu`)

- Sections: `.text` 6,905,441 B, `.rodata` 1,135,269 B, unwind tables (`.eh_frame` + `.eh_frame_hdr` +
  `.gcc_except_table`) 1,143,216 B, `.rela.dyn` 346,680 B, `.data.rel.ro` 278,008 B.
- Largest `.text` owners: `tongs_core` 1,818,561 B, `core`+`alloc`+`std` 1,414,844 B, `tongs` 1,081,200 B, `tongs_tui`
  845,418 B, `rustls` 271,254 B.

### Candidate cuts measured at `49d80be` (64-core `x86_64-unknown-linux-gnu`, interleaved 3-round budgets + 15-round `ab.py`)

| Variant | Stripped bytes | Delta vs `49d80be` | Room under 10 MB | Speed impact | Decision |
|---|---:|---:|---:|---|---|
| `49d80be` baseline | 9,826,752 | — | 173,248 | — | — |
| **`B1`**: `regex` drops `unicode-age`, `unicode-bool`, `unicode-segment` (keeps `unicode-case`, `unicode-gencat`, `unicode-perl`, `unicode-script`, `perf-dfa`, `perf-inline`) | **9,665,568** | **−161,184** | **334,432** | 0 % (within noise) | **Taken** |
| `P2`: `B1` + `tongs-tui` at `opt-level = "s"` | 9,281,576 | −545,176 | 718,424 | TUI 100k `view` 11 → 12 µs, `frame` 15 → 17 µs | Not taken |
| `P3`: `B1` + `tongs-core` `2`, `tongs-tui` `"s"`, `serde_json` `"s"` | 9,197,680 | −629,072 | 802,320 | `tree_overhead` `open_session` +4.3 %, `view_session` +7.1 % | Not taken |
| `P4`: `B1` + `tongs-core` `"s"`, `tongs-tui` `"s"` | 8,347,392 | −1,479,360 | 1,652,608 | `tree_overhead` +15 %–19 % | Not taken |

**Decision:** take **`B1` only**, keeping speed ahead of size while headroom remains comfortable.
- Kept Unicode classes (pinned in `crates/tongs-core/tests/tools_suite/files.rs` and
  `crates/tongs-cli/tests/diet_contracts.rs`): `\w`, `\d`, `\s`, `\b`, `(?i)`, `\p{L}`, and `\p{Hangul}`.
- Dropped Unicode classes (pinned on the standalone release binary in `crates/tongs-cli/tests/smoke.rs` and
  `crates/tongs-cli/tests/diet_contracts.rs`): `\p{Age:15.0}`, `\p{Emoji}`,
  and `\p{Grapheme_Cluster_Break:Extend}`, each failing explicitly by name as `bad_pattern` rather than silently
  matching nothing.
- Measured on `0.1.3` development (`7d571d72`, `x86_64-unknown-linux-gnu`): **9,831,120 B → 9,670,000 B**
  (**−161,120 B / −1.64 %**, **330,000 B** under the 10,000,000-byte gate).

### Medium-term architectural lever (deferred)

Inside `tongs_core` (compiled at `opt-level = 3`), five cold subprocess/CDP modules account for ~570 KiB of `.text`
at `49d80be`: `tools::page` (207 KiB), `tools::check` (101 KiB), `mcp` (98 KiB), `tools::shell` (84 KiB), and `hooks`
(79 KiB). Extracting those cold modules into a sibling workspace crate compiled at `opt-level = "s"` can reclaim
headroom later without slowing `tongs-core`'s hot journal/tree/wire/grep loops or `tongs-tui`'s renderer.

## 2026-12-14 — The window and status-view code: three cuts taken, one not

Conditions: `aarch64-unknown-linux-gnu`, native build, the release profile of `Cargo.toml`, symbols kept (`cargo rustc`
of the `tongs` binary of `tongs-cli` with `-C strip=none` in its own target directory, then `nm -S -C`, sorted by size), and
the section total of the stripped file (`size -A`). The stripped file itself moves in 64 KiB steps on this target
(8,590,344 B for every row below), so the totals are the sections' sum. The x86_64 file was not measured.

| Step | Section total, bytes | Change | What moved |
|---|---:|---:|---|
| `f3f09e4e`, before the window commit | 8,536,228 | — | — |
| `193e7485`, the window commit | 8,580,408 | +44,180 | `doctor::report::text` +6,868, `count_input` closure +4,980, `OpenAi::connect` closure +4,708, `Run::turns` closure +3,556 |
| the window tree with its review fixes | 8,577,944 | −2,464 | which of the fixes moved the bytes was not measured |
| 1. no float parser | 8,561,896 | −16,048 | `POWER_OF_FIVE_128` 10,416 B and `<f64 as FromStr>::from_str` 3,040 B, and every other `dec2flt` symbol, are gone |
| 3. one `Sheet::block` | 8,556,488 | −5,408 | `rows::report` 9,072 → 5,872 B, plus one 912 B `block`; `block` was a generic instantiated for every section type |
| 4. one `Asker::body` future | 8,550,020 | −6,468 | six `section::<T>` futures, each with its parser inlined, became one body future and plain parse calls; the `Aim::read` closure grew 8,484 → 20,064 B because the parsers are now inlined into it, and the sum fell |

- **Step 1.** A metric value is read from its first 19 digits as a whole number and scaled once by a power of ten of
  at most 22 (an exact double), so no copy of the standard library's float parser is linked; `serde_json` brings none
  of its own into the binary. Up to 2^53 in the digits the result is the nearest double. Past it the digits round once
  more, so the value is within one unit in the last place [derived]. A first version took only the exact span and
  rejected the line past 2^53; bloomery-serve prints the shortest round trip, and in 400,000 simulated rates 50.9 % of
  the values passed 2^53, so it was dropped. With the 19-digit rule none of them was rejected and 11.7 % differed from
  the nearest double by one unit in the last place, none by more [simulated with the same IEEE operations, not run
  on the binary]. A power of ten past 22 either way is still a line counted as unreadable. The 19-digit rule cost no
  bytes in the section total (8,550,020 B with it and with the first version).
- **Step 4, a loop tried.** One `poll_fn` loop over an array of the six body futures, in place of `tokio::join!`: 8,550,396 B
  (+376 B), the `Aim::read` closure 20,096 → 19,924 B and a new drop glue for the array. Not taken. The `watch` closure is
  6,476 B in every build: its calls are the JSON serializer of `ServerStatus` (26 `begin_object_value`, 11
  `serialize_map`, 9 `serialize_key`, 7 `serialize_field`), not the read loop.
- **Step 2, not taken.** `tongs-core` at `opt-level = "s"` as a whole: 8,561,896 → 7,849,408 B (−712,488; `.text`
  −633,856, `.eh_frame` and `.gcc_except_table` −63,800), against the speed pin of the release profile. The symbols of
  the status parsers and `props` are 29,152 B at `opt-level = 3` and 19,208 B at `"s"`: −9,944 B. That is a bound read from the
  whole-crate build, not a build of the split, and it leaves out parser code inlined into `Aim::read`; it is under the 20,000 B
  a crate of their own would have to earn. The row printer is already in `tongs-cli`, built at `"z"`.
- **Where the whole-crate gain sits, by module** (symbol bytes at `3` → `"s"`): `tools::page` 138,488 → 73,076, `engine::openai`
  126,296 → 94,880, `tools::check` 78,644 → 60,168, `mcp::connect` 16,240 → 0, `tools::guard` 62,696 → 47,108,
  `tools::files` 59,892 → 45,864, `tools::shell` 59,500 → 47,904. These are symbol sums by module path from the two
  builds, not one-to-one, because inlined code is counted where it was inlined.
- **A non-PIE link, measured and not taken.** `RUSTFLAGS="-C relocation-model=static"` on the tree of step 4: 8,550,020 →
  8,219,067 B (−330,953; `.rela.dyn` 340,488 → 312, `.data.rel.ro` no longer appears and `.rodata` grew 286,720; the
  stripped file 8,262,592 B). `file` then reads `ELF 64-bit LSB executable`: the main image has a fixed load address, where the
  Linux binaries above are position-independent executables.

## 2026-12-16 — The page tool, the page check and `move` leave the binary

Conditions: `x86_64-unknown-linux-gnu`, native build, `cargo build --release -p tongs-cli` with the release profile of
`Cargo.toml`, the size of `target/release/tongs` as built. One build each; the aarch64 and macOS files were not measured.

| Tree | Bytes | Change |
|---|---:|---:|
| main at `98cd8167` (0.1.4 with the repeat rule) | 9,907,616 | — |
| the same without `tools::page`, the page kind of the stop check, the browser config and `move`, with the `browser-check` skill's two files and `skills_off` added | 9,630,624 | −276,992 |

The symbols of `tools::page` in an unstripped build of the first tree were 169,217 B (the largest tool module; `mcp`
146,194, `tools::check` 129,407). The two files of the skill the binary now holds are 12,538 B of text [d: the sum of
the two files' sizes]. The most memory `tongs config` held was the same for both files (5,120 kB in 3 of 3 runs against
5,120 and 5,632): a start reads none of the removed code, so there was nothing to gain there. Why the tool left is in
`docs/records/2026-12-16-tools-and-skills.md`.

## 2026-12-18 — Rust 1.100.1, measured and held

Conditions: the release workflow run by hand (`workflow_dispatch`, which builds the archives and publishes nothing) on
main at `af46b86d`, once as it is (Rust 1.93.1) and once with only `rust-toolchain.toml` set to 1.100.1, the
2026-11-25 stable release. The bytes are those of the `tongs` binary in each archive. One build each.

| Target | 1.93.1 | 1.100.1 | Change | Under 10,000,000 B with 1.100.1 |
|---|---:|---:|---:|---:|
| `x86_64-unknown-linux-gnu` | 9,844,392 | 9,956,368 | +111,976 (+1.14 %) | 43,632 |
| `x86_64-apple-darwin` | 9,011,656 | 9,085,312 | +73,656 (+0.82 %) | 914,688 |
| `aarch64-apple-darwin` | 7,883,264 | 7,965,776 | +82,512 (+1.05 %) | 2,034,224 |
| `aarch64-unknown-linux-gnu` | 8,525,784 | 8,525,920 | +136 | 1,474,080 |

All four built, passed their smoke runs and the size check. A local build on an arm64 Mac gave 7,965,824 bytes with
1.99.1 against 7,965,808 with 1.100.1, so the growth came before 1.99. Where it comes from was not looked into.

Decision: the toolchain stays at 1.93.1 (`rust-toolchain.toml`). Nothing in the tree needs a newer compiler: the
`setsid` that background jobs would use is still unstable in 1.100.1 (`process_setsid`, rust-lang/rust#105376), and
`CommandExt::process_group`, stable since 1.64, does the job. The bump waits for a dependency that needs it, a fix the
tree needs, or a feature it uses, and is measured again then.

## 2026-12-18 — The engine's futures built once, and helpers written many times

Conditions: `aarch64-apple-darwin` (an Apple-silicon Mac), rustc 1.93.1, `cargo build --release --locked -p tongs-cli`
with the release profile of `Cargo.toml` and `CARGO_INCREMENTAL=0`, one build per row. "File" is the stripped
`target/release/tongs`; its `__TEXT` segment moves in 16 KiB pages, so "sections" (the sum of the section sizes `llvm-size -m`
prints) is the finer measure, and the one the 1,000-byte floor for a step was judged by. The x86_64 Linux file, which the
gate measures, was not built.

| Commit | File | Sections | Change (sections) |
|---|---:|---:|---:|
| `af46b86d` (main when the work began) | 7,883,264 | 7,754,460 | — |
| `connect`, `status` and `sample` return boxed futures; the stop check's shell call is boxed | 7,733,328 | 7,606,500 | −147,960 |
| `system/core.md` embedded once | 7,733,328 | 7,602,560 | −3,940 |
| `tongs_core::text::{cut_chars, fit_chars, first_line}` for six character cuts and three first lines | 7,733,328 | 7,600,982 | −1,578 |
| `str::floor_char_boundary` for seven hand loops | 7,733,328 | 7,600,850 | −132 |
| one `first_line` in the TUI for its three copies | 7,733,328 | 7,600,454 | −396 |
| `BudgetField::name_or_default` for four getters | 7,733,328 | 7,600,454 | 0 |
| the `!` command's `run_line` call is boxed | 7,716,704 | 7,579,402 | −21,052 |
| total on `af46b86d` | −166,560 | −175,058 | |
| `1e88452f` (main after #72 and #73) | 7,916,400 | 7,776,640 | — |
| the commits above, rebased onto it | 7,733,280 | 7,599,858 | −176,782 |
| `grant::<StdProbe>` reached through a non-generic `grant_here` | 7,733,248 | 7,594,618 | −5,240 |
| one `capped::read` in the cli for six capped reads | 7,733,248 | 7,595,206 | +588 |
| `LaunchError::Hardening` on Linux only | 7,733,248 | 7,594,966 | −240 |
| the editor's read-back, a seventh capped read, through `capped::read` | 7,733,248 | 7,593,914 | −1,052 |
| total on `1e88452f` | −183,152 | −182,726 | |

**Why the cli built the engine twice.** `Transport::status` (the server line), `OpenAi::connect` (every start) and
`OpenAi::sample` (the effort probe, through `probe::ask_budget`) were `pub async fn`s that the `tongs` crate awaited, so it
built their futures, and the hyper client, page readers and chunk readers under them, a second time at `"z"`. The same held
for `ShellTool::execute`, reached from the stop check through `Run::turns` and from the `!` command through
`Session::run_command_outcome`. An unstripped v0 build of each tree, listed with `llvm-nm`, put the `tongs`-crate copies of
names `tongs-core` also builds at 57,804 bytes before and 12,404 after (what is left is `serde_json` and `BTreeMap` glue that
both crates use; `workfolder::folder::grant::<StdProbe>`, 3,288 bytes reached through the generic `WorkFolder::new`, was the
last tongs function among them and is now built once).
The three engine boxes are needed together: with any one of them left an `async fn`, the cli's copy of the hyper stack comes
back (+108,882 to +154,340 section bytes, one build each). `connect_ready` takes `&mut dyn FnMut(Loading)` (−2,232 against
`impl FnMut`). `#[inline(never)]` on an `async fn`, as `Transport::fetch_page` has, does not stop this: it keeps the
call that makes the future out of line, not the future's body. `sample` now reads through the same `Relay` sink as
`Engine::stream`, with a sink that drops every delta, so `Receiver::event::<Relay>` is still the one per-chunk instance and
keeps the chunk reader inlined (10,828 bytes in both builds); LLVM now keeps `ChatStream::read`'s poll as a function of its
own and inlines `SseDecoder::feed` into `Machine::step`, and no allocation or `dyn` call is added per chunk.
Boxing the whole of `Session::run_command_outcome` was measured at +6,436 section bytes (its own body moves from the cli at
`"z"` into tongs-core at `3`, with nothing to share), so only its `run_line` call is boxed.

**The streamed reply, timed.** `tongs run -p` of `1e88452f` (B) and of this branch at its last code commit (N),
stripped release files, against a loopback server (Python, standard library) that streams one reply of 3,000 content
chunks (465,478 bytes; at 20,000 the printer falls behind and the run ends `events_lagged`), either in one write or with
each event in a write of its own, so that the reader wakes more often (about 1 ms more cpu a run; how many reads the
client made was not counted, and sends on loopback can coalesce). Blocks of B N N B and N B B N alternating, 40 blocks (80 runs an arm) a pass. The ruler is
the same pass with two builds of `1e88452f`, byte-identical files at two paths, as B and N. The machine's load average
was 8.7 to 10.3 from other builds. Child cpu (user + system), medians and range, ms:

| Pass | Writes | B cpu | N cpu | N / B | paired N / B | ruler N / B, paired |
|---|---|---:|---:|---:|---:|---|
| 1 | each event | 15.6 (13.1–23.5) | 15.4 (12.8–26.6) | 0.983 | 1.001 | 0.989, 0.998 |
| 1 | one | 14.4 (12.6–22.4) | 14.1 (12.9–16.7) | 0.980 | 0.992 | 0.992, 0.998 |
| 2 | each event | 14.6 (12.9–17.2) | 14.1 (12.9–19.0) | 0.966 | 0.992 | 1.001, 0.996 |
| 2 | one | 14.2 (12.9–20.2) | 13.9 (12.8–19.2) | 0.984 | 0.988 | 1.006, 1.001 |
| 3 | each event | 15.2 (13.9–18.3) | 15.0 (13.8–18.8) | 0.986 | 0.989 | 1.001, 0.999 |
| 3 | one | 13.6 (12.4–20.9) | 13.5 (12.4–16.9) | 0.990 | 0.996 | 0.995, 0.994 |

N is not slower: its paired cpu ratio is 0.988 to 1.001 where two copies of one file give 0.994 to 1.001, and the wall
time's N / B is 0.998 to 1.004 against a ruler of 0.978 to 1.002 (single wall times reached 213.8 ms under the load). The
process start is most of a run (a 1,500-chunk reply took 10.8 ms of cpu against 12.8 ms at 3,000 in an earlier pass),
so the per-chunk part is about a third of a run, and a change in it of more than about 5 % would show above the ruler.

**Taken under the floor, and not taken.** `capped::read(&mut dyn Read, limit)`, in the cli for its seven capped reads,
costs +588 for the first six, since each was one call into a shared `Take::read_to_end` instance and the helper only adds
a frame, and saves 1,052 on the seventh, whose take and limit check sat in two functions; it was taken for R26.
`LaunchError::Hardening` behind `cfg(target_os = "linux")`, −240, was taken because only Linux builds the variant and
clippy warned of it on macOS. The same helper for tongs-core's own capped reads (the two skill readers, and the file
tools' and grep's, which read into a buffer sized ahead) was measured at +1,808 before the rebase and not taken: those
copies stay, an R26 breach left open.

**Linker folding, measured on the Linux targets and not taken.** The release workflow run by hand on main `4c57eae2`,
Rust 1.93.1, with the linker flags added to the `RUSTFLAGS` of `tools/release/package.sh`; all four targets built and
passed their smoke runs. Stripped files, bytes:

| Target | Default | `lld`, `--icf=all` | `lld`, `--icf=safe` | `gold`, `--icf=safe` | `gold`, `--icf=all` |
|---|---:|---:|---:|---:|---:|
| x86_64 Linux | 9,860,520 | 9,803,368 (−57,152) | unchanged | 9,824,720 (−35,800) | |
| aarch64 Linux | 8,525,784 | | | 8,395,128 (−130,656) | 8,395,128 (−130,656) |

On aarch64 `gold` gives the same file with either folding, so the bytes come from `gold` itself, not from folding. Not
taken: this branch makes more room than either, and the reason of the `lld` row in the levers of "The gate (2026-12-13)"
holds (a linker change on a target where another linker is the default, and a flag per target).

## 2026-12-18 — The blocking helpers' result type erased

Conditions: those of the section above (`aarch64-apple-darwin`, rustc 1.93.1, `cargo build --release --locked -p
tongs-cli` with `CARGO_INCREMENTAL=0`, one build per row; "file" is the stripped binary, "sections" the sum of the section
sizes `llvm-size -m` prints). Main at `d12ebff6` built here to the file of that section's last row and to 28 section bytes
fewer than it, in another target directory; where the 28 bytes come from was not looked into. The x86_64 Linux file, which
the gate measures, was not built, and the duplicate budget of `aarch64-unknown-linux-gnu` (its listing needs GNU `nm`) was
not measured again.

| Commit | File | Sections | Change (sections) |
|---|---:|---:|---:|
| `d12ebff6` (main) | 7,733,248 | 7,593,886 | — |
| `DirStore::blocking` waits in one non-generic `blocking_erased` | 7,683,664 | 7,556,030 | −37,856 |
| `tools::support::blocking` the same | 7,650,528 | 7,523,134 | −32,896 |
| total | −82,720 | −70,752 | |

**What changed.** Both helpers were `async fn`s generic over the result `T` of the work they hand to the blocking pool. The
work now returns a `Box<dyn Any + Send>`, the wait (the session gate or the child cancellation token, the `oneshot` channel,
its receiver) is one `async fn` with no type parameter, and the generic shell left per `T` boxes the closure, awaits that
function and downcasts the answer. The downcast cannot fail, since the box holds the `T` the shell's own closure made; if it
did, it would read as the helper's existing error (`StoreError::ShutDown`, `ToolError::WorkerLost`), and no panic path was
added. A call pays two more allocations (the work's box and the result's box) and a type-id comparison.

**Where the bytes went.** Unstripped builds of `d12ebff6` and of this branch (`-C strip=none` on the `tongs` crate, legacy
names, a symbol's size read as the gap to the next one in `llvm-nm -n`): the 16 per-type futures of `DirStore::blocking` are
21,720 bytes before and 10,784 after, beside one 2,268-byte `blocking_erased`; the symbols with `oneshot` in their names
(drop glue included) go from 155 and 27,084 bytes to 83 and 11,316. `tools::support::blocking` has no symbol of its own in the first build: its
future was inlined into the futures of its 19 callers (the file, memory, skill, tell and check tools, three in the shell
tool: its directory recheck, its log and its memory-kill reader, and two in `run::turn`), so what it saves is spread over them (the `tongs_core::tools` symbols,
309,848 → 305,348 bytes) and over the unwinding tables (`__eh_frame` −8,800, `__gcc_except_tab` −8,968 over both steps).
After it, the wait is two functions of 976 and 1,492 bytes. The shell files were not edited: the callers' code is the same.

**Why the 2026-12-14 attempt saved so little.** That one moved the generic shell of `DirStore::blocking` into a
non-generic `launch` and kept the result type (its code was reverted and is not in the history), so the `oneshot` channel
of `Result<T, StoreError>`, the wait on it and their drop glue were still compiled once per `T`: 21,672 → 19,120 bytes for
the 16 futures on `aarch64-unknown-linux-gnu`, and 340 bytes for the same split of `tools::support::blocking`. Erasing `T`
across the await is what makes the wait one function. The work bodies (the `FnOnce` shims) are
still one per operation, as that section says.

**Timed.** `B` is `d12ebff6`, `N` this branch at its second commit, and the ruler is the same with a byte-identical copy of
`B`'s files at another path as `N`. A run executes, on one thread, the ignored tests of the three budget test files and a
store test written for this measurement and not committed, on a `DirStore` in a temporary folder: a session of 10,000
entries made by `Journal::append` with `Durability::Written`, then "append" (the p50 of the last 2,000 of those appends),
"open" (the p50 of 30 `Journal::open` of that session: the lock, a read of the 10,000 lines and the tree) and "list" (the
p50 of 30 rounds of `Store::list` over 301 sessions and `read_first_line` of each: one store call a session, the shape of
a listing, where `tongs sessions` reads each whole journal). Blocks of
`B N N B` and `N B B N` alternating, 24 blocks (48 runs an arm); a block's ratio is the sum of its two `N` readings over the
sum of its two `B` readings, and the table gives the median and the 10th to 90th percentiles of the 24 ratios. The load
average was 7.4 to 49.4 (other builds on this 14-core machine), so the spread is wide:

| Metric (p50, ms) | `B` | `N` | `N / B`, paired | ruler, paired |
|---|---:|---:|---:|---:|
| `DirStore` append, 10,000-entry session | 0.0375 | 0.0364 | 0.936 (0.576–1.151) | 0.976 (0.755–1.272) |
| `DirStore` open, the same session | 12.91 | 13.02 | 1.003 (0.782–1.060) | 1.001 (0.810–1.092) |
| `DirStore` list and first lines, 301 sessions | 8.727 | 8.266 | 0.894 (0.668–1.470) | 0.997 (0.592–1.299) |
| `overhead` `DirStore` synced append | 4.045 | 4.072 | 1.007 (0.669–1.164) | 1.001 (0.897–1.330) |
| `overhead` request / whole turn / run-API turn | 0.012 / 0.016 / 0.021 | 0.012 / 0.016 / 0.021 | 1.000 / 1.000 / 0.988 | 1.000 / 1.000 / 1.000 |
| `loop_overhead` per run | 0.356 | 0.280 | 0.874 (0.590–1.241) | 1.081 (0.517–1.581) |
| `loop_overhead` tool plan+run | 9.762 | 9.766 | 0.974 (0.732–1.080) | 1.001 (0.807–1.206) |
| `tree_overhead` `open_session` / `view_session` / `switch` | 21.66 / 12.90 / 6.953 | 21.83 / 12.89 / 7.041 | 0.998 / 0.993 / 0.989 | 1.018 / 1.005 / 1.013 |
| `tree_overhead` `Session::tree` / `Session::prices` | 2.876 / 9.222 | 2.878 / 9.136 | 0.999 / 0.990 | 1.012 / 1.032 |

No paired median of `N` is above its ruler's by more than 0.6 % (the synced append, an `fsync`), and none is above 1.007.
That is the reading, not a bound: the block ratios spread over ±15 % to ±45 %, and the ruler's own medians, which should
read 1.000, read 0.976 to 1.032 and 1.081 for the loop's per run, so a slowdown of 2 % on the store and loop rows could
not have been told from the load, and was not seen. The first commit alone, in the same
blocks: the `turn` rows at 1.000, 1.000 and 1.024 (the run-API turn steps between 1 µs readings), where an earlier pass on
`af46b86d` had read them at 1.5 (they run on `MemStore` and reach neither helper), and the loop's per run 1.196 against its
ruler's 1.081 (0.728 to 1.488 between blocks); its store rows were append 0.930 (0.773–1.182), open 0.995
(0.931–1.124) and list 1.036 (0.795–1.340). The first commit alone and both commits have the same `store/dir.rs`, so the
gap between their list readings, 1.036 and 0.894, is a second ruler: at this load the list row cannot tell 2 %.

A second pass of the store test alone, at a load average of 5.7 to 15.1, 40 blocks (80 runs an arm), `B` against `N` and
against the copy in each block:

| Metric (p50, ms) | `B` | `N` | `N / B`, paired | ruler, paired | `N` over the ruler, block by block | blocks where `N` read slower than the ruler |
|---|---:|---:|---:|---:|---:|---:|
| `DirStore` append | 0.0364 | 0.0351 | 0.983 (0.883–1.153) | 0.950 (0.850–1.090) | 1.015 (0.844–1.228) | 21 of 40 |
| `DirStore` open | 12.69 | 12.68 | 0.999 (0.985–1.032) | 0.999 (0.961–1.009) | 1.000 (0.979–1.066) | 20 of 40 |
| `DirStore` list and first lines | 7.684 | 7.537 | 0.991 (0.676–1.189) | 0.978 (0.747–1.162) | 1.013 (0.743–1.451) | 21 of 40 |

Open is resolved and unchanged. Append and list read 1 % to 1.5 % over the ruler in the median, with `N` the slower of the
two in 21 of 40 blocks, a coin's count; in the first pass the same comparison read 0.972 and 1.026. A slowdown under about
3 % on those two rows is neither shown nor ruled out. What the code adds to a call is two small allocations and a type-id
comparison, against a call of 36 µs that crosses to the blocking pool and back. `tools/bench/ab.py`, which passed a flag tongs no longer has and is fixed on
this branch, `B` against `N`, 20 rounds, load average 53 to 56: the cpu's `alt / base` was 0.973 (`version`), 1.001
(`help`), 1.003 (`grep`), 0.985 (`read8`) and 0.969 (`edit8`), against copy-to-base ratios of 0.994 to 1.007; the wall's
was 0.932, 0.996, 1.015, 0.952 and 1.030, against 1.001, 0.972, 1.003, 0.975 and 1.039 (single wall times reached 5.1 s
for `grep` under that load); its `https`
scenario did not start on macOS (the platform verifier refused the certificate the script makes), so it was not timed.

## 2026-12-25 — The UI crate at `"s"`

The released 0.1.8 for x86_64 Linux was 9,866,344 bytes, 133,656 under the limit (R43), and 0.1.8 alone had added about
113 KB to that file. `tongs-tui` at `"s"` was the first lever this file named "if room is needed" (2026-12-13), and was
left out twice while there was room. It is taken now: the override `opt-level = 3` on `tongs-tui` is gone.

Conditions: tag `v0.1.8`, rustc 1.93.1, one build per row, the level given with `--config`. x86_64 was cross-built on
Debian 12 with its GCC (the base is 1,984 bytes under the released file, which is built on another system); aarch64
natively. "Sections" is the sum `size -A` prints.

| Build | x86_64 file | x86_64 sections | aarch64 file | aarch64 sections |
|---|---:|---:|---:|---:|
| `v0.1.8` | 9,864,360 | 9,858,652 | 8,393,744 | 8,388,440 |
| **`tongs-tui` `"s"` (taken)** | **9,454,760 (−409,600)** | 9,449,908 (−408,744) | 8,197,136 | 8,145,080 (−243,360) |
| `tongs-tui` `2` | not built | | 8,393,744 | 8,350,128 (−38,312) |
| six TLS crates (`rustls` and those around it) `"z"` | 9,856,168 (−8,192) | 9,849,532 (−9,120) | 8,393,744 | 8,348,872 (−39,568) |
| `tongs-tui` `"s"` and the TLS crates `"z"` | 9,446,568 (−417,792) | 9,441,368 (−417,284) | not built | |

The TLS row is not worth its line. The duplicate budget of aarch64 reads 593,064 bytes, 54,544 under its pin.

**What it costs.** The frame-time mode of the `demo` example on one Cortex-X925 core, 14 rounds of the two builds and a copy of the first, the
first seat changing every round; medians in µs. The copy read the same as its original in every row but one (12 and
12.5 for the session list).

| | `3` | `"s"` |
|---|---:|---:|
| 100,000 tokens: view / frame | 7 / 10 | 9 / 11 |
| 100,000 tokens: one event applied and drawn | 13.05 | 14.61 (+12 %) |
| 200-turn session at work: frame | 13 | 16 |
| `/model` menu, 12 engines: frame | 16 | 19 |
| tree of 200 nodes: frame | 51 | 58 (+14 %) |
| session list, 50 cards: view | 12 | 14 |

This is over the 3 % at which a cut has to be named. It is taken because the slowest row is 58 µs, and a screen that
draws 60 times a second has 16,700 µs for each frame. The speed was not measured on x86_64 here; the 2026-12-14 row `P2`
read 15 to 17 µs for the frame there.
