# Ideas not built yet

What tongs could do that other harnesses do not, in the order they would be built. None of this exists; the README
and `docs/features.md` say what does.

The two things only tongs has are the conversation as a tree and what it knows about the engine's memory. Each idea
below comes from one of them.

## 1. Files follow the branch

Today a branch switch moves the conversation and leaves the files where they are. Each node would keep a snapshot of
the work folder, and going to a node would restore it. "Try the fix three ways and keep one" then becomes a way to
work, with the price of every move on screen.

Open decision: snapshots through git (a shadow ref per node) or a store of tongs's own.

## 2. Learn a hosted API's cache rule

`tongs doctor --save` measures `live-append` and `whole` today from a short base request, its exact repeat, and one
extension, on a server that reports cached tokens. Hosted APIs report cached tokens too, but their rule is `granular`
(nothing below a minimum prefix, then fixed-size steps), and without it every verdict stays `no_floor`. `tongs-core`
now has `probe::probe_granular` to infer `granular:MIN:STEP` from calibrated exact-repeat pairs, leaving CLI wiring
and TTL measurement (waiting between repeats to learn how long a hosted cache stays warm) to build next. Then a local
server and a hosted API both get `met`/`missed` and a quoted price, and on a hosted API the price is money: what this
turn saved, and how long until the cache goes cold.

## 3. Racing branches

From one node, several branches run at once (other models, other instructions) and are shown side by side to pick
from. They share the prefix, so the extra cost starts where they part. Needs 1, so their files do not collide. Also
connects directly to the DuoDiscover (`arXiv:2610.17184`) bottom-up fleet track in `docs/roadmap.md`, where parallel
workers explore distinct optimization targets, hill-climb cheap fidelity-tested yardsticks, and combine confirmed gains.

## Later

- **Compaction that keeps the cache.** Compaction as a branch: the original stays, and the cost is quoted before it
  is paid.
- **Hysteresis observation masking before LLM compaction.** Research on long-horizon coding agents (*The Complexity
  Trap*, NeurIPS DL4C 2025 `[r: NeurIPS DL4C 2025]`) finds that replacing stale, bulky tool outputs (old `read`, `grep`,
  and `shell` bodies) with short locators (`[masked: read path — N lines, M bytes]`) matches LLM-based summarization
  on SWE-bench without extra model calls or semantic drift—especially valuable on local models that frequently turn
  summary requests into tool calls (`docs/roadmap.md`). Follow-up prefix-caching economics studies (*Context Has a
  Price*, Nov 2026 `[r: arXiv Nov 2026]`) warn that mutating the prefix every turn invalidates KV caches and can add
  more steps than it saves; `tongs-core::compaction::mask` therefore plans prefix-stable hysteresis batches (trigger
  at a high watermark, prune down to a low watermark once, then stay silent across the band). Wiring those batches
  into projection behind a wire-versioned break awaits multi-seed measurement `[u]`.
- **Serving-layer cache engineering (`drop` / `repos`) and fleet KV admission control.** Recent serving studies
  (*Cache Engineering for Agents*, Oct 2026 `[r: arXiv Oct 2026]`; *Bursts That Outlast Themselves*, Nov 2026
  `[r: arXiv Nov 2026]`) show two complementary frontiers for `tongs` paired with a local server like `bloomery`:
  (1) explicit server-side KV block `drop`/`repos` directives remove stale tool blocks from attention without breaking
  downstream KV reuse, and (2) concurrent agent fleets (`tools/bench/discover.py`) need KV-pool-aware concurrency
  caps so bursty multi-turn loops do not trigger metastable cache thrashing collapse `[u]`.
- **Two-phase structured final output (`--output-schema`) and progressive output offloading.** Harness studies
  (*Beyond the Model: Demystifying Harness Effects*, Sept 2026 `[r: arXiv Sept 2026]`) note that most large tool
  outputs are never referenced again, and that applying constrained JSON schemas during active tool-calling turns
  suppresses tool calls on many models. Spilling oversized command/test logs to a scratch file with a compact tail +
  pointer, and enforcing `--output-schema` only in a final synthesis turn after tools stop, avoid both traps `[u]`.
- **Constraint-preserving compaction against context rot.** Studies of multi-turn context rot (*Compact-Bench*, 2026
  `[r: Compact-Bench 2026]`) show that standard summaries retain file paths and snippets while silently dropping active
  negative/omission constraints and step order. Extending compaction summaries with an explicit *Active constraints &
  decisions* block alongside the existing `todo` block is a wire-versioned candidate once measured `[u]`.
- **Frozen verification tests (`ExecCritic` pattern).** When one agent trajectory writes both a patch and its own tests,
  errors mutually agree; freezing an independently written regression test before edits begin (*ExecCritic*,
  `[r: arXiv:2609.09133]`) prevents test tampering. In tongs this pairs naturally with `stop_checks` via an opt-in
  read-only glob guard (`protect_globs` or read-only test paths during repair runs) `[u]`.
- **Holding up with weak models (including content-hashed line anchors).** A layer that accepts and repairs the tool
  calls small local and free models get slightly wrong (an empty string for an argument left out, for one), plus an
  opt-in content-hashed line-anchor edit mode (`line:hash|` tags on `read` output targeted by `edit`, eliminating
  verbatim whitespace reproduction loops on 8B–35B local models `[r: hashline 2026]`) `[u]`.
- **Replay.** Run a journal again against another engine or model and show what changed; `tongs run` is half of it.
