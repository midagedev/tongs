# tongs — design

Status: a design before any code (2026-12-09), meant to be attacked: decisions **D1–D10** in §19, questions in §20.

**Marks.** [m: source] measured, with the file that records it; [d] derived here from marked inputs; [r: source]
reported where the run record is not public or was not re-read; [u] read in code or docs, never run. Thresholds chosen
here say "design value"; an engine's defaults, limits and codes are specifications, cited by path. **Sources.**
`bloomery:` is `github.com/midagedev/bloomery` at tag `v0.4.6` (a bare `docs/…` or `crates/…` path is bloomery's);
`desktop:` is the bloomery desktop app at `60f5f0f`. Prior art, read only: pi (`earendil-works/pi` @10724db), dsh
(`deepseek-ai/deepseek-harness` @da0d984), CodeWhale (`codewhale-hq/Codewhale` @fbfb047), mobius (`citizenhicks/mobius`
@2b73494), rig (`0xPlaygrounds/rig` @2476103), Codex (`openai/codex` @7c52ddd).

## 1. Goals and non-goals

1. **A library a desktop app links.** `tongs-core` holds the journal, the loop, the engine contract, the cache policy,
   the tools and the jobs; a Tauri 2 app links it and keeps its UI. `tongs-cli` (the `tongs` command) and the ACP agent
   sit on the same core.
2. **Any OpenAI-compatible chat endpoint works.** `POST /v1/chat/completions` with streaming, `tools` and `usage`;
   nothing more is required of a server.
3. **A server that offers more makes the same user-visible action cheaper.** The action stays; its path changes. A
   refused fast path falls back visibly, as a named event.

Not doing in v0 (a caller that asks gets a refusal by name):

- MCP, as client or server (an ACP client's `mcpServers` get a notice, no connection). An OS sandbox: v0 has an
  approval hook and a work-folder limit, and the sandbox is an interface (§7.4).
- Images and audio: bloomery refuses to save a state that holds an image (`docs/serving.md:991-992`, `:1014-1015`),
  and a resume needs the save. Parallel branches from one prefix: no reference row has a cheap path (§14, ask 7).
- The Responses and Anthropic Messages APIs; a TUI, sub-agents, plan mode, memory, skills, plugins, schedules;
  launching an engine (the host does that and hands tongs an endpoint); a text-protocol tool-call parser (Q3).

## 2. Vocabulary

- **Journal**: a session's append-only file of entries, the source of truth. **Entry**: one record (a message, a tool
  result, a marker) with an id and a parent id. **Tree**: the entries linked by parent. A **path** runs from the root to
  an entry; a **head** is a named pointer to an entry; a branch is a head.
- **Header**: what a template renders before the first message: the system text, the tool specs, the render settings
  (`chat_template_kwargs`, the thinking switch). **Series**: a run of requests in which each message list extends the
  one before (D2); the header is frozen within it. A **break** ends a series and is always a named entry.
- **Wire form**: the JSON a message is sent as, a pure and versioned function of an entry and the engine profile.
- **Engine**: one served model on one endpoint, keyed by (endpoint URL, model name as served, backend). Its **caps** are
  facts about that key.
- **State**: an engine-side copy of a path prefix (a slot's sequence, a prompt-cache entry, a named cache, a cache
  file); evictable, never the truth. **Pin**: a state kept under a name tongs gave. **Spill**: a pin written to a file;
  **restore** reads it back. **Job**: one prefix and many items, each item one request.
- **Re-read**: prompt tokens the engine computed again, `prompt_tokens − cached_tokens`, the cost this design lowers.
  **Floor**: the cached tokens tongs predicts at least. **Outcome**: the floor beside what the response reported.

## 3. Data model

### 3.1 Entries

One JSON object a line: `{"v": 1, "id": …, "parent": …, "at": …, "kind": …, …}`.

| kind | on the wire | holds |
|---|---|---|
| `header` | the header | system text, tool specs (bytes as sent), render settings, engine key, wire version, `why` the series began |
| `user` | user message | text parts; `origin`: typed, attachment, context note |
| `assistant` | assistant message | text, reasoning, tool calls with argument strings **as the server returned them**, finish reason, request fields, usage, outcome |
| `tool` | tool message | call id, output parts, or a named error, refusal or cancel |
| `compaction` | nothing (the next `header` series carries it) | summary, the entries it covers, where the kept tail starts |
| `refused`, `choice` | nothing, off-path | a turn the engine or tongs could not use, and why; a constrained step's action choice and scores (§9) |
| `partial` | nothing, off-path | a cancelled or cut answer |
| `fact` | nothing | one engine capability and its source |
| `cache` | nothing | a pin, unpin, eviction, spill, restore or refusal |
| `job`, `item` | nothing | a job's spec; one item's key, answer, scores, outcome |

A request sends the entries on the path after the last `header`, each through the wire function; marker kinds render
nothing. `refused`, `choice` and `partial` hang off the tree as siblings and are never on a sent path.

### 3.2 Identity

- `EntryId`: 128 bits, time-ordered and random (ULID-like). `PrefixDigest`: SHA-256 chained over wire forms,
  `d(header) = H(engine key ‖ wire version ‖ header bytes)` and `d(e) = H(d(parent) ‖ wire(e))` for an entry that
  renders, `d(parent)` for one that does not. Two paths with one digest send the same bytes. The digest names pinned
  states (§5.3) and drives the prefix test (§15.2).
- A tool call's arguments are kept as the server's string, never parsed and written again: a rewritten object can
  render to other tokens than the model wrote, which moves the prefix inside the last assistant turn.

### 3.3 On disk

A session is a directory under a root the host gives (the CLI uses the platform's data directory): `journal.jsonl`,
append-only, flushed and synced at each turn's end; `heads.json`, head names to ids, replaced by write-temp, sync,
rename. A torn last line is cut at load with a `journal_repaired` event that names the bytes dropped. A session holds no
engine bytes: spilled states live in the engine's folder and are named by `cache` entries. JSONL rather than SQLite:
one file a session, readable with `grep`, append-only by construction, no schema migration (D10, Q6). Guarantees:

1. Every tool call on a path has exactly one `tool` entry after it on that path, before the next `user` or `assistant`.
2. An entry never changes once written. A correction is a new entry; an edit is a branch.
3. Every request sent can be rebuilt from the journal: its header, its path and the request fields on the `assistant`
   entry it produced (dsh: "model-visible means logged", its `docs/architecture.md` L136).

## 4. The engine contract

### 4.1 The trait

```rust
pub trait Engine: Send + Sync {
    fn key(&self) -> &EngineKey;   // (endpoint, served model, backend): what every fact and state hangs on
    fn caps(&self) -> &Caps;       // facts about that key, each with its source
    /// Cancel safety: dropping the future closes the stream; the adapter journals nothing.
    fn complete<'a>(&'a self, req: &'a ChatRequest, sink: &'a mut dyn Sink)
        -> BoxFuture<'a, Result<Completion, EngineError>>;
    fn states(&self) -> Option<&dyn States> { None }   // named states, files, budget
}

pub trait States: Send + Sync {
    fn budget(&self) -> BoxFuture<'_, Result<Budget, EngineError>>;                                  // GET /cache
    fn pin<'a>(&'a self, p: &'a PinRequest) -> BoxFuture<'a, Result<StateInfo, EngineError>>;        // POST /cache/fork
    fn unpin<'a>(&'a self, n: &'a [StateName]) -> BoxFuture<'a, Result<(), EngineError>>;           // POST /cache/clear
    fn spill<'a>(&'a self, s: &'a SpillRequest) -> BoxFuture<'a, Result<FileInfo, EngineError>>;     // POST /cache/save
    fn restore<'a>(&'a self, f: &'a FileName) -> BoxFuture<'a, Result<Vec<StateInfo>, EngineError>>; // POST /cache/load
}
```

The traits return `BoxFuture` so a host can hold `dyn Engine` and switch models at run time. Three adapters ship:
`OpenAi` (the baseline, any server), `LlamaServer` (`cache_prompt`, `id_slot`, slot save and restore where configured),
`Bloomery` (the cache routes of `bloomery: docs/serving.md` §6). The adapter comes from configuration or from what the
server declares (`/props` `build_info`), never from a guess at the URL.

### 4.2 Capabilities are per engine key (D3)

`Caps` holds one `Fact<T> { value, source }` per capability; `source` is `Declared(route)`, `Probed(request)`,
`Configured` or `Default`; a session journals them as `fact` entries when it first uses an engine. The key holds the
backend because one model differs by backend: Inkling 2 Mini has every cache route on the Metal server and none on the
CUDA seat (`docs/support.md`, the cache table and notes 30, 32, 33).

| capability | values | declared by bloomery today? |
|---|---|---|
| `ctx` | tokens | yes: `/props` `n_ctx` |
| `slots` | count; K/V shared between slots; slots take turns | count yes (`total_slots`); sharing and turns no (`docs/support.md` notes 53, 64) |
| `tools` | native (parallel or not), none | yes: `chat_template_caps.supports_tools`, `supports_parallel_tool_calls` |
| `schema` | JSON-schema subset, none | no; every generative seat serves it (`docs/serving.md:1820-1821`) |
| `scores` | enum scores yes or no | no |
| `reuse` | none, implicit, live slot (checkpoint kind), host cache (restores whole or any prefix) | no |
| `named` | fork, from a parent, item form, whole form | no; a fork that answers 501 `cache_unsupported` tells |
| `files` | save and load; restored whole or by prefix | no; `prefix_reuse` appears only in a load's answer (`docs/serving.md:853-856`) |
| `budget` | limit, used and pinned bytes | yes: `GET /cache` `ram` |
| `render_probe` | `/apply-template` with `return_prompt_ids` | yes (`docs/serving.md:1605-1608`) |

What is not declared is configured per engine profile or probed once by `tongs probe` (§11.2), and recorded with its
source. The asks that would turn every "no" into "yes" are §14.

### 4.3 Outcome, the prefix rule and the floor (D2)

```rust
pub enum Reused { Reported { prompt: Tokens, cached: Tokens }, NotReported }
pub enum Verdict { AsPredicted, AboveFloor, UnpredictedMiss { floor: Tokens, cached: Tokens }, NoFloor, NotReported }
```

`cached` is read from `usage.prompt_tokens_details.cached_tokens` (bloomery writes it, `crates/serve/src/api.rs:6089`),
else from `timings.cache_n`, else it is `NotReported`. A missing field is not a miss. **The prefix rule and the floor
(D2):**

- Within a series, each request's list extends the previous request's list on the path plus its answer as the wire
  function writes it; an off-path answer (`choice`, `refused`) adds nothing. The prefix test checks this (§15.2).
- A break starts a new series: a `header` entry whose `why` names it: `compaction`, `tools`, `system`, `settings` (the
  thinking switch), `engine` (another key), `wire_version`. Nothing else may change a sent prefix.
- The floor of a request whose list extends request R is `prompt_tokens(R) − slack`. Not `prompt + completion`: the
  answer may render back to other tokens than the model wrote (a template that drops a past turn's reasoning,
  `desktop: docs/architecture.md:207-209` [u]), and the floor must hold anyway.
- `slack` is a fact: declared by the engine (none does today), configured, or probed by `tongs probe` (two requests, the
  second extending the first; the shortfall is recorded). With no slack fact the verdict is `NoFloor`: tongs predicts
  nothing it cannot back, and never raises `UnpredictedMiss` from a guess.
- After a branch switch, R is the deepest earlier request whose list is a prefix of the new one. Where an engine's
  states restore only whole (the Mac host cache, `docs/serving.md:457-458`; loaded files on V4.1, `:1011-1013`), the
  floor is 0 unless R's sequence is still the live slot's. `UnpredictedMiss` is an event the host shows with both
  numbers, a fact about the engine or the template; tongs does not retry it away.

### 4.4 One action, four paths

**plain**: a server with no prefix reuse. **slot**: llama-server's style (`cache_prompt`, slots, `--slot-save-path`)
[u: from its documentation, not re-read here]. **hosted**: a hosted API's automatic prefix cache, reported as
`cached_tokens`. **bloomery**: a row with named caches, prefix cut and cache files.

| user action | plain | slot | hosted | bloomery |
|---|---|---|---|---|
| next turn | re-read all | the slot keeps prompt and answer; re-read the new tail | prefix hit; re-read the tail | as slot; the host prompt cache also outlives another session taking the slot |
| branch at entry k, switch back | re-read all, each way | re-read from k where the slot can cut back to k, else all | prefix hit up to k | prompt cache restores at a checkpoint ≤ k (512 × 2^i, `docs/serving.md:379-382`); a pin at the branch point restores whole (`require: true`) |
| resume after a restart | re-read all | `/slots?action=restore` where configured | the provider's retention | `POST /cache/load` of the spilled head; on a whole-restore row the request starts with all of its ids |
| a failed tool call | append the error, no extra prefill | same | same | same; rewinding saves no prefill (§6.3) |
| N items over one prefix | N × (prefix + item) | prefix reused where the slot cuts back to its end | prefix hit | one fork, items name it (item form, `keep: false`), `scores` on enums (§10) |
| two questions over one document | two full reads | the second reuses where the slot cuts back | prefix hit | fork the document's node; questions restore it in turn; concurrent ones copy it per slot (§14) |
| compaction | the summary request and the new series both re-read | the summary request reuses the slot; the new series is re-read once | same | same; the new series root may be pinned (§5.3) |

## 5. Cache policy (D1, D4)

### 5.1 Where a turn's time goes, and the inputs

Per turn: the engine's prefill of the re-read tokens and its decode; tongs's render, digest and journal append (a few
KB hashed, one sync: micro- to milliseconds [d]); loopback HTTP. The wall is the engine's and tongs sits in its shadow,
so the one lever is re-read tokens, and the policy spends memory only where the engine would not avoid a re-read itself.

- **Budget** B: `GET /cache` `ram.limit_bytes`, `pinned_bytes`, `used_bytes`, read before each pin. CUDA seats default
  to the lesser of 8 GiB and half the host RAM the plan leaves (`docs/serving.md:375-376`); the Metal server to the
  least of 8 GiB, an eighth of the Mac's memory and half of what the load leaves (`:424-425`). A pin that does not fit
  is a 413 `cache_over_budget` and evicts no pinned state (`:723-725`).
- **State size** s(n): a fork answers its `tokens` and `bytes` (`:711-714`), so tongs fits s(n) = a + b·n per engine key
  from two forks and journals it as a fact.
- **Inkling 2 Mini, Metal.** s(n) = 171,442,276 + 32,768·n bytes from 1,023 positions on; s(8,192) = 439,877,732 and
  s(32,768) = 1,245,184,100 [d: `docs/serving.md:452-456`, derived from the layout, pinned by a unit test, not
  measured]. The owner measured 0.40–0.52 GB for named states of 7–11k tokens [r: the owner's review]; the formula gives
  0.401–0.532 GB [d], so they agree. A host-cache entry restores whole (`:457-458`).
- **DeepSeek V4.1 Flash, CUDA.** 173 MB for a named state of 50k tokens and a default budget of about 541 MB [r: the
  owner's review; neither is in the engine's docs]. No checkpoint grid, its own prefix rule (`docs/support.md` note 28);
  a loaded file is taken whole (`docs/serving.md:1011-1012`).

### 5.2 Arithmetic

- **"One branch, one named state" fails.** V4.1 at about 541 MB holds 3 states of 50k (519 MB) and nothing else [d]; a
  32 GiB Mac (B ≤ 4 GiB) holds 9 states of 8k (3.96 GB) or 3 of 32k (3.74 GB) [d]. A tree's branches are unbounded.
- **Pins must leave room for the live conversation's own state**, or its next state is not kept and the turn after it
  re-reads. Room = B − P_other − s(n_live) − margin (P_other: pinned bytes not tongs's; n_live: the longest live head).
  V4.1, n_live 50k: about 368 MB, two more states of 50k [d]. A 32 GiB Mac, n_live 32k: 4.29 − 1.25 = 3.05 GB, six
  states of 8k or two of 32k [d]. A 16 GiB Mac (B ≤ 2 GiB): about 0.90 GB, two states of 8k, none of 32k [d].
- **A pin's value is the re-read it avoids**, n ÷ r seconds a use. On an M5: cold prefill 17.8 s at 8k and 77.7 s at
  32k; restore 46–66 ms at 8k and 129–198 ms at 32k [r: `desktop: docs/architecture.md:255-260`, which cites a run
  record that is not public]. One use pays at either size [d].
- **Where the engine's own cache already holds the prefix, a pin buys a guarantee, not speed.** In bloomery's bulk
  reading an item took 32 ms when its slot held the cache's end, 83 ms after a 29 ms restore of a 305 MB state, and 66
  ms sent whole to a server whose prompt cache held the prefix ([m: `docs/serving.md:803-809`]; Qwen4-35B-A3B on one RTX
  5090, a side reading with no lease). The guarantee matters where the engine's own reuse does not reach: a prefix under
  4,096 tokens on the Qwen3.8 card (`:381-382`), a seat with no checkpoint grid, an eviction.

### 5.3 The policy

- **Tier 0, every engine, the default: pin nothing.** The series rule (§4.3) lets the engine's own reuse serve appends.
- **Pin, in this order, while it fits the room:** (1) a running job's base, for the job's life; (2) a branch point with
  two or more heads under it that the user switched between in the last 10 minutes [design value]; (3) a new series
  root after a compaction, in a session that stays open. Never a pin a turn or a pin a branch.
- **Evict** tongs's own pins (names start `tg-`), least recently used first, when a higher tier needs the room; a job's
  base only when the job ends; never another client's. **Refused** (413, 501 `cache_unsupported`, a 409): a `cache`
  entry and a `fast_path_refused` event, and the action runs on the plain path.
- **Spill** the head of a session once, when the session has been idle 60 s or closes [design values], if the engine
  has files and the head holds at least 2,048 tokens (below that a re-read costs under about 4.5 s at the M5's
  8,192 ÷ 17.8 ≈ 460 tokens/s [d]). One file per (session, engine key); a later spill replaces it. The desktop app's
  keeper writes the whole state at every idle save, 440 MB at 8k [d]; tongs writes only when the head moved, and asks
  for delta files (§14).
- **What a spill holds:** the slot's sequence, prompt and answer (`docs/serving.md:905-906`), when the head's last
  assistant turn renders back to the tokens the model wrote; otherwise a fork from the slot's prompt end
  (`from: {"slot": i}`, `:656-658`), so a resume re-reads only the last answer. Which slot served a request is known
  today only with one slot (§14, ask 4). **Names:** `tg-<session, 8 hex>-<prefix digest, 12 hex>`, inside bloomery's
  rule: 1–128 bytes, a plain file name, not spelled like an id such as `p3` (`docs/serving.md:573-587`).

## 6. The loop

### 6.1 States and cancellation

`Ready → Rendering → Waiting (first token) → Streaming → Deciding → {Planning → Approving → Running}* → Ready`, or
`Ended(stop)`, or `Failed(error)`. A run goes from one user input to its end. Its limits are the desktop app's
(`desktop: crates/bot/src/job.rs:43-73`): 24 model turns; 2 slips (turns in a row with no usable call where one was
due); after 2 identical results of one identical call in a row the call is not run again, the model is told once, and
the next identical call ends the run.

One `CancellationToken` a run. **Waiting, Streaming:** the stream is dropped; text received so far becomes a `partial`
entry off the path; the head does not move. **Approving:** the request is withdrawn and the call gets a `tool` entry
`cancelled` (§3.3, rule 1). **Running:** the tool gets the token; whatever it returns, the call gets its `tool` entry.
The run ends `Cancelled`, and the journal is consistent at every await point; a test drops the run at each state.

### 6.2 Errors and retries

| failure | what tongs does |
|---|---|
| connection refused, 5xx, 503 with `Retry-After`, before the first byte | up to 2 retries (1 s, 4 s, or `Retry-After` [design values]), each a `retry` event |
| the stream cut after its first byte | no retry; a `partial` entry; the run fails `StreamCut`; the host may send again (a prefix hit) |
| no first token in time | the limit is 30 s + the predicted re-read ÷ the slowest prefill rate recorded for the key [design values]; any fixed limit under 78 s fails a cold 32k prompt on an M5 (77.7 s [r]) |
| context full (400) | predicted before sending and compacted first; if the engine still refuses, one more compaction, then `ContextFull` |
| a named cache refused (404, 410, 503, 409) | `fast_path_refused`, then one resend on the plain path; bloomery itself never falls back silently when a request names a cache (`docs/serving.md:746-750`) |
| the engine cannot parse the model's call (a 500 naming the call, `:1723-1726`) | a `refused` entry, off-path; one retry with `tool_choice: "required"` where the engine constrains, else with one context note; a second failure ends the run `Unreadable` |

### 6.3 What a failed tool call does to the tree (D5)

- A call that ran and failed, was rejected at approval, or named a path outside the work folder: its `tool` entry
  carries the named error and stays on the path; the model reads it and the repeat rule counts it. A call tongs cannot
  run (an unknown tool, arguments that break the schema): its `tool` entry is `bad_arguments` with the parse error;
  a slip.
- tongs never rewinds a failed call on its own. Appending it costs no extra prefill: the call's tokens are already in
  the engine's state, and the tool message is new either way. Rewinding saves no prefill, only the pair's context
  tokens, and hides the failure from the model and from the repeat rule [d]. Rewinding is a user action: a branch from
  before the call.

## 7. Tools

### 7.1 The v0 set

Built in, all under the work-folder limit: `read` (a file or a range of its lines), `list`, `grep`, `write`, `edit` (an
exact replacement; 0 or 2+ matches is an error by name), `move` (the mover jobs use). The CLI registers `fetch` (one
HTTP GET, as text) as a host tool, which proves the host interface. Web, desktop and app tools stay in the app (§13).

### 7.2 The host-registered interface

Plan, then approve, then run: the desktop app's `ToolFamily` shape (`desktop: crates/bot/src/tool.rs:142`).

```rust
pub trait Tool: Send + Sync {
    fn spec(&self) -> &ToolSpec;   // name, description, JSON schema; bytes fixed within a session
    fn plan(&self, args: &str, cx: &ToolCx) -> Result<Plan, ToolError>;   // reads the server's string; no side effect
    /// Cancel safety: on cancel the tool stops at its next safe point and returns `ToolError::Cancelled`.
    fn run<'a>(&'a self, plan: Plan, cx: &'a ToolCx, cancel: CancellationToken)
        -> BoxFuture<'a, Result<ToolOutput, ToolError>>;
}
pub enum Effect { Read(WorkPath), Write(WorkPath), Move { from: WorkPath, to: WorkPath }, Network { host: String },
                  Host { class: String } }
```

A `Plan` lists its `Effect`s, which the approval hook and the work-folder limit read. A tool's schema is checked at
registration against what the engine serves: bloomery's structured-output subset refuses `oneOf`, `allOf`, `pattern`,
`minLength`, `minimum` and more (`docs/serving.md:1874-1882`), so such a tool is refused by name when it is registered,
not at its first call.

### 7.3 The approval hook

```rust
pub trait Approver: Send + Sync {
    /// Cancel safety: dropping withdraws the request; the call is answered `cancelled`.
    fn decide<'a>(&'a self, req: &'a ApprovalRequest) -> BoxFuture<'a, Decision>;
}
pub enum Decision { AllowOnce, AllowAlways, RejectOnce { why: String }, RejectAlways { why: String } }
```

The four answers are ACP's `PermissionOptionKind` (ACP schema `src/v1/client.rs` @13c0c31). By default `Read` inside
the work folder is allowed and `Write`, `Move`, `Network` and `Host` ask; an "always" is kept per session and tool and
journaled as a `fact`.

### 7.4 The work-folder limit and the sandbox interface

Every path in a plan is resolved, symlinks followed, and must lie under a root the host granted; one outside is
`outside_work_folder` before any approval is asked, and the run checks again. This is a limit, not a sandbox: a change
between the check and the use can slip through, and **it does not bind a process**: a command the `shell` tool starts
can read and write wherever the user can. v0 says so and relies on the approval hook (§7.6).

Where a command runs is a seat, `Executor::spawn(argv, cwd, env, limits) -> Result<Child, ExecError>`. v0 ships
`LocalExecutor` (a child process of the host). An ACP client's terminal, a VM guest, and Seatbelt or bubblewrap
wrappers (as in Codex, CodeWhale, mobius) are later executors behind the same seat; none changes the tool's schema,
so none moves the prefix.

### 7.6 The `shell` tool

One built-in tool, `shell { command, cwd?, timeout_s? }`, registered from M2. Its plan carries one
`Effect::Process { argv, cwd }`. The contract, each clause with a test:

- **Approval belongs to the host.** The default asks for every command and shows its exact text; `AllowAlways` is kept
  for the exact command string only, never a prefix or a pattern. A host may run with an allow-all approver (the CLI's
  `--allow-all`); the choice is journaled as a `fact` at session start, so a journal says under which policy it ran.
- **The command runs as `sh -c <command>`** (`cmd /C` on Windows) with `cwd` inside a granted root (default: the first
  root), stdin closed, and only the environment the host passed in the session's config: `tongs-core` reads no
  environment itself (R18), and the CLI passes its own.
- **A timeout always exists** (the host's default; the model may ask for less, never more). At the timeout, and on
  cancel, the whole process group is ended (a job object on Windows): terminate, then kill after a grace period. The
  result names which happened (`timed_out`, `cancelled`); neither is reported as an exit code.
- **The output enters the prefix, so it is bounded and deterministic.** stdout and stderr are captured in arrival
  order with a byte cap (the host's; a default pinned in code); past the cap the result keeps the head and the tail
  and names the bytes dropped. Invalid UTF-8 is replaced, and the result says so. The exit code is always in the result.
- **No model-chosen command runs on a developer's host in a test.** The default suite runs `shell` against fixed
  commands in a temporary directory; scripts where a model chooses the commands are `#[ignore]` and run in the VM
  lane (§15.5).

### 7.5 Tools and the prefix (D6)

The tool list is part of the header, so a change moves the prefix from the top. A session's tools are fixed when it
starts, and a grant (a folder, the desktop) adds no tool: a tool not yet granted is listed and refuses by name
(`not_granted`), and the grant reaches the model as a context note. Context notes are user messages: tongs never sends
a system message after the first. dsh's adapter turns a later system message into a user message for a model that does
not declare mid-conversation system messages, to keep the prefix (its `packages/llm/llm-pi-ai/README.md` L259, L267).
Nothing that varies (the date, a path, a grant) is in the system text.

## 8. Compaction

- **When:** the next request's predicted prompt passes 70 % of `ctx`; compaction aims at 50 % [design values, the
  desktop app's fold marks, `desktop: crates/bot/src/fold.rs:50-56`]. **How:** the summary request is the current
  path's list plus one trailing user instruction, a prefix hit on any engine that reuses (CodeWhale `docs/CACHE.md`
  L85).
- **Result:** a `compaction` entry (the summary, the range it covers, where the kept tail starts) and a `header` with
  `why: compaction`, whose series is the header, the summary as one user message, and the kept tail (the last whole
  turns, tool pairs unbroken). The originals stay in the journal. The cost is shown before it runs, as a `break` event:
  the new series is read once, whole.
- **Nothing else rewrites history.** A long tool output is bounded when the tool writes it, never cut later: cutting an
  old message moves the prefix.

## 9. Small models (local, 10–40B), first-class

- **Native calls** where `chat_template_caps.supports_tools` is true; tongs checks the arguments against the schema,
  and a bad call is a slip (§6.3). **Few tools, short descriptions, flat schemas** inside the engine's subset (§7.2).
- **Constrained steps** where the engine serves a JSON schema and native calls are unreliable for that model
  (configured per model): a step is two requests on the same message list, so the second is a prefix hit: (1) the
  action, an enum of tool names and `answer`, with `scores: true` where served; (2) its arguments, a call forced by
  `tool_choice` naming the tool. (1) is an off-path `choice` entry with its scores; (2) is the turn. Both are
  structured output on bloomery (`docs/serving.md:1820-1821`).
- **Enumerated answers** use single-token labels (letters, digits) that the client maps to names; `p` of an `X` option
  is the model's own abstain probability and `mass` its weight on the options (`docs/serving.md:1923-1926`).
- **A schema can cost accuracy.** On Inkling 2 Mini a schema answer with no thinking was 77.0 % right against 82.0 % for
  the free answer (200 documents, one RTX 5090 [m: `docs/serving.md:1855-1858`]). The protocol for a model is chosen by
  its measured agreement on T2, not by default.

## 10. Jobs (D7)

- **`JobSpec { base, items, schema, scores, concurrency }`**: one base, many items. **The base is built for the job,
  not borrowed from the chat.** When the model calls a job tool (sort, classify), the base is the job's own system text
  and one user message holding the task, the labels and "the items follow", written from the call's arguments; it ends
  on a user message, as bloomery's bulk recipe asks (`docs/serving.md:685-688`,
  `:790-792`). Neither the chat history nor the call turn is in it.
- **Why.** bloomery refuses a fork (409 `cache_prefix_unstable`) when the template writes its last turn differently
  once a message follows. The check, `stable_under_a_follower` (`crates/serve/src/fork.rs:590-631`), runs on every
  messages fork (`:530`) and appends a *user* message, so a call turn with reasoning, on a template that drops past
  reasoning, can fail it though the job's real follower is a tool message [u: depends on the template]. The desktop app
  forks up to the user's message and re-sends the call turn with every item (`desktop: crates/bot/src/sort.rs:514-522`,
  `:601-609`). A base built for the job has no such tail.
- **Paths.** With named states: one fork of the base, items in the item form (`cache: name`) with `keep: false`.
  Otherwise each item is base plus item, and the engine's own reuse is predicted (floor = base tokens − slack) and
  checked, so a seat that re-reads the base shows (`cache_n` 0 on 12 of 12 table rows on one seat in the desktop app's
  notes, `desktop: docs/bot.md:1178-1182` [r]).
- **Concurrency:** the lesser of the job's and the engine's slots; 1 where slots take turns (the Mac server,
  `docs/support.md` note 64); on V4.1 each slot restores its own copy of the base (note 53).
- **Resume and result:** each item's key (path, size and modification time for a file; a digest for text) and answer
  are `item` entries, and a second run skips the keys already answered (`desktop: crates/bot/src/sort.rs:1392`). The
  job's summary returns to the chat as the call's `tool` entry; the items stay under the `job` entry, off the path.

## 11. The three surfaces

### 11.1 The crate API (tongs-core)

```rust
impl Harness {
    pub fn new(cfg: HarnessConfig) -> Result<Self, ConfigError>;
    pub async fn new_session(&self, spec: SessionSpec) -> Result<Session, SessionError>; // cancel: nothing on disk
    pub async fn open_session(&self, id: &SessionId) -> Result<Session, SessionError>;  // cancel: reads only
}
impl Session {
    pub fn events(&self) -> EventStream; // bounded; a slow reader gets `Event::Lagged { dropped }`, the journal no gap
    /// Cancel safety: §6.1; the journal is consistent at every await.
    pub async fn prompt(&self, input: UserInput, cancel: CancellationToken) -> Result<RunEnd, RunError>;
    pub async fn branch(&self, at: EntryId, name: HeadName) -> Result<HeadId, SessionError>;
    pub async fn switch(&self, head: &HeadName) -> Result<(), SessionError>;
    pub async fn compact(&self) -> Result<CompactionReport, RunError>;
    pub async fn run_job(&self, job: JobSpec, cancel: CancellationToken) -> Result<JobReport, JobError>;
    pub fn tree(&self) -> TreeView;
    pub async fn cache_view(&self) -> Result<CacheView, EngineError>;
}
```

The host supplies the `Engine`s, `Tool`s, the `Approver`, the `Store` (journal storage; by default the directory of
§3.3) and a `Clock`. tongs-core has no global state and reads no environment variable.

### 11.2 The CLI (tongs-cli)

| command | does |
|---|---|
| `tongs probe --endpoint URL [--model M] [--slack]` | prints the engine key and each capability with its source; `--slack` runs the two-request probe (§4.3) |
| `tongs run --endpoint URL (--script FILE \| PROMPT)` | one session; one line a turn: `prompt cached reread floor verdict` |
| `tongs chat [--session ID]` | a line chat with `/branch`, `/switch`, `/tree`, `/compact` |
| `tongs sessions (list \| show ID \| tree ID)` | reads journals |
| `tongs job classify --labels A,B,X --items DIR` | a job (§10) |
| `tongs acp` | the ACP agent on stdio; every command's exit codes come from one enum, each named in `--help` |

### 11.3 ACP

tongs is an ACP agent through the `agent-client-protocol` crate (Apache-2.0). The method names below are read from
`agentclientprotocol/agent-client-protocol`, `agent-client-protocol-schema/src/v1/{agent,client}.rs` @13c0c31
(2026-12-08); M0 pins the crate and checks this table against it.

| ACP | tongs |
|---|---|
| `initialize` | agent capabilities: `loadSession`; prompts of text only in v0 |
| `session/new` (`cwd`, `mcpServers`) | `new_session`; `cwd` is the work folder's root; MCP servers get a notice, no connection |
| `session/load`, `session/resume` | `open_session`, with and without replaying the path as updates |
| `session/prompt` → stop reason | `prompt` → `end_turn`, `max_tokens`, `max_turn_requests` (the 24-turn limit), `refusal`, `cancelled` |
| `session/cancel`; `session/list`, `session/close`, `session/delete` | the run's cancel token; store operations |
| `session/fork` (behind the feature `unstable_session_fork`) | a new session whose journal starts at an entry of another; off until stable in the pinned crate |
| `session/update` | events (§12): message and thought chunks, `tool_call`, `tool_call_update`, `usage_update`, `compaction_update`, `notice` |
| `session/request_permission` | the `Approver` |
| `fs/read_text_file`, `fs/write_text_file` | when the client offers them, `read` and `write` go through it (its unsaved buffers) |
| `terminal/*` | not used in v0: `shell` runs through `LocalExecutor`; a client's terminal is a later executor (§7.4) |

Extension methods (names start with `_`, `src/v1/ext.rs:28`): `_tongs/tree`, `branch`, `switch`, `compact`,
`job/start`, `job/status`, `cache/view`, `cache/pin`, `cache/unpin`, `caps`, and the notification `_tongs/outcome`
(per request: floor, cached, verdict). A client that knows none of them still has a working agent.

## 12. Events the host renders

One enum, every variant named; the host decides what to show. **Run:** `run_started`, `text_delta`, `thought_delta`,
`turn_ended { usage, outcome }`, `run_ended { stop }`, `run_failed { error }`. **Tools:** `call_planned { plan }`,
`approval_needed`, `call_started`, `call_finished`, `slip`, `repeat_blocked`. **Cost:** `outcome { floor, cached,
verdict }`, `unpredicted_miss`, `break { why, reread_estimate }`, `fast_path_refused { action, code, fallback }`, `retry
{ why, attempt }`. **Cache:** `pinned`, `pin_refused`, `evicted`, `spilled`, `restored`, `budget`. **Jobs:**
`job_progress`, `item_done`. **Store:** `journal_repaired`, `lagged { dropped }`.

## 13. What moves out of the desktop app

| `desktop:` path | what it does | fate |
|---|---|---|
| `crates/bot/src/job.rs` | the job loop, limits, slips, repeats | moves: the loop (§6) |
| `crates/bot/src/model.rs`, `served.rs` | the model seam; the engine writer and reply reader | moves: `Engine` and the wire function |
| `crates/bot/src/tool.rs` | `ToolFamily` (plan, run), the registry | moves: `Tool` (§7.2), same shape |
| `crates/bot/src/jobs.rs` | a session's jobs, the `Journal` trait | moves: the journal (§3) |
| `crates/bot/src/fold.rs` | folding at 70 % of ctx | replaced: compaction (§8) |
| `crates/bot/src/sort.rs`, `crates/shell/src/backend/sort.rs` | the sort job: fork, items, reuse, mover | the job core moves (§10); the mover, undo and folder grant stay |
| `crates/shell/src/backend/sessions.rs`, `crates/store/src/db.rs:99` | the keeper: save, load, `prefix_key`, budget, sweep | moves: spill and restore (§5.3), keyed by (session, engine key) |
| `crates/engine/src/*`, `crates/contracts/src/cache.rs` | HTTP client, SSE, cache routes, `/props` | replaced by the adapters (§4.1); launching the engine stays |
| `crates/bot/src/surface.rs` | system text, tools by capability, follow-ups, resend on a cache refusal | splits: texts and tool specs stay; turn mechanics move |
| `crates/bot/src/prompt.rs` | job prompt texts and their layout | texts stay; the layout rules move (§7.5) |
| `crates/bot/src/policy.rs`, `pc/policy.rs`; `kit.rs` | per-site and per-step policy; the tool families of a build | stay: behind `Approver`; under §7.5 |
| `crates/bot/src/table.rs` | table rows | stays, as a job whose items are runs |
| `crates/bot/src/{web,browser,lookup,window,scroll,local}.rs`, `pc/`, `app/`, `key.rs`, `reason.rs` | web, desktop and app tools; the stop key; the step line | stay: host tools and UI |
| `crates/attach` | files into messages | stays; its text becomes `user` entries |

## 14. Asks of the engine

What tongs needs and bloomery v0.4.6 does not expose:

- **Ask 1. A `/props` `cache` object for the loaded model**: prompt cache on or off; budget; state size (fixed bytes,
  bytes a position); checkpoint kind (grid, message starts, own rule, none); restore form (whole, any prefix) for host
  entries and files; named states and files; slots, K/V sharing, turn-taking. Today the cache identity is "never in
  /props" (`crates/serve/src/engine.rs:1480-1484`), and `--support` prints every row without reading a model.
- **Ask 2. The fork probe with the real follower.** `stable_under_a_follower` appends a user message (`fork.rs:607`);
  let a fork name its follower's role (`tool`), so a call turn with reasoning can be forked where its items would match.
- **Ask 3. Reuse slack** per model (how far before a held sequence's end a request may diverge and still reuse it), or
  a `timings` field saying where reuse stopped and why. **Ask 4. The slot that served a chat request** (`id_slot` in
  the chat `timings`), so a spill saves the right slot when `--parallel` is above 1.
- **Ask 5. Delta files** (`docs/serving.md:1014`, "not done"): a spill of a grown head writes only its new rows.
  **Ask 6. Portable state bytes**: the header holds the model's first-shard path and the card's name (`:929-932`).
- **Ask 7. Parallel branches from one prefix.** V4.1's slots share no K/V (`docs/support.md` note 53) and the Mac's
  slots take turns (note 64); until a row shares a prefix between slots, two questions at once are two restores in turn.

## 15. Testing

### 15.1 The fake server (`tongs-fake`, for tests only)

An in-process OpenAI-compatible server with scripted replies (text, calls, cut streams, malformed calls, 5xx,
`Retry-After`, a slow first token) and a real prefix model, so the prefix test is not circular: it renders and tokenises
each request deterministically (one token per 4 bytes of a canonical render [design]), keeps per-slot sequences and a
byte-budgeted host cache, and reports `cached_tokens` as the longest common token prefix it holds. A render option drops
past reasoning the way some templates do, so the floor and slack logic meets a real shortfall. Profiles: `plain`,
`slot`, `hosted`, `bloomery` (fork, item and whole forms, save and load, the 413, 409, 404, 410 and 503 codes by
bloomery's names, whole or prefix restore, a fork probe that appends a user message). The whole suite runs on it: no
engine, no network.

### 15.2 The recorded prefix test (and two endpoints from day one)

rig's lesson (its `crates/rig-cassette/tests/cassette_cache_prefix.rs`). Every scenario test records its request bodies,
and one test asserts: (1) the header's bytes are equal through a series; (2) each request's messages extend the previous
request's messages plus its answer, or repeat them when that answer is off-path (`choice`, `refused`); (3) every
exception matches a `header` entry with its `why`, and every deliberate move is listed in `PREFIX_MOVES` with a reason.
A change to the wire function, the tool order, the history policy, compaction or context notes fails it unless it
updates both. Opt-in live tests (`--ignored` with `TONGS_ENDPOINT`) run the same scripts on bloomery and on llama.cpp's
`llama-server` from M0 on, and print the re-read table; CI runs the fake only.

### 15.3 Acceptance: fourteen tasks

Each task is a script and its check under `tests/tasks/`; `TONGS_ENDPOINT=URL cargo test -p tongs-cli --test tasks --
--ignored T4` runs one (the fake when `TONGS_ENDPOINT` is unset, where the task allows it).

| # | task | check | from |
|---|---|---|---|
| T1 | sort a folder into folders by kind | moves match the plan; the file lists differ by them; undo restores (sha256) | M3 |
| T2 | label 300 notes with the user's labels | answers inside the enum; agreement with a hand-labelled file | M3 |
| T3 | sort again after 10 new files | unchanged files skipped by key; only new ones asked | M3 |
| T4 | question a folder of notes | the files named are the files holding the keyword | M2 |
| T5 | a long document kept across days | the resume restores; `cached` covers the spilled tokens | M3 |
| T6 | a table from the web | cells against a known table | M4 |
| T7 | web research with sources | every cited URL was visited; the quoted words are on the page | M4 |
| T8 | a dead link | one failed step, then a source that answers 200 | M4 |
| T9 | a receipt photo to JSON | not v0 (images) | — |
| T10 | drive a desktop app | the file the app saved holds the sentence | M4 |
| T11 | app settings by words | the setting changed; the answer names the model | M4 |
| T12 | 100 turns, one planted fact | the fact survives compaction | M2 |
| T13 | two documents, two questions | each answer cites its document | M3 |
| T14 | switch the model and come back | one spill per (session, engine key); the return restores | M3 |

### 15.5 The VM lane

Model-chosen commands are verified in a disposable Linux guest, never on a developer's host. `tools/vm/` holds a
generic guest template and a runner: the guest mounts nothing from the host, holds no credential and no forwarded
agent, and after provisioning its outbound traffic is limited to the model endpoint. The runner copies the tree in,
builds there, runs the `#[ignore]` shell scripts and the tasks that need `shell` with the allow-all approver, copies
the journals out, and resets the guest. A red in the lane is a red; the lane is opt-in, like the live tests.

## 16. Milestones

| M | delivers | acceptance |
|---|---|---|
| M0 | the wire function, a linear journal, the `OpenAi` adapter, outcomes | `tongs run --endpoint <bloomery> --script tests/scripts/m0.txt`, and the same on `llama-server`, print one `prompt cached reread floor verdict` line a turn; `cargo test -p tongs-core --test m0` on the fake |
| M1 | tree, heads, branch and switch, resume, the prefix test, `tongs probe`, `tongs chat` | `cargo test --workspace` with the prefix test green; `tongs probe --slack` on both endpoints |
| M2 | tools with `shell`, the VM lane, approval, the work folder, errors and retries, compaction, `tongs acp` | `cargo test --workspace` (with `--test acp`: a client runs a prompt with a permission round); the tasks command with `T4 T12` on both endpoints |
| M3 | the `Bloomery` adapter (pins, budget, spill, restore), jobs with scores, the kill check | the tasks command with `T1 T2 T3 T5 T13 T14` on bloomery; `cargo test -p tongs-cli --test kill -- --ignored` (§17, pi in RPC mode on the same endpoint) |
| M4 | the desktop app links tongs-core; its web, desktop and app tools are host tools | in the app's repository, its tasks test with `T6 T7 T8 T10 T11` (the same scripts through its host tools) |

## 17. Kill condition

At M3, on one bloomery endpoint and model, tongs runs against pi in RPC mode (its OpenAI-completions provider, no
extension) on T1, T2, T4, T5 and T12. tongs stops, and the desktop app embeds pi as a sidecar with an extension for
bloomery's routes, if either holds: (1) tongs passes fewer of the five than pi; (2) tongs's summed re-read tokens on
T1, T2 and T5, the tasks where the cache path differs, exceed half of pi's. An append-only chat already gets the
engine's own reuse under pi, so it is not counted. On a plain `llama-server`, tongs's re-read on T4 and T12 above
1.1 × pi's is a defect to fix before M4 [thresholds: design values, Q4].

## 18. Claims checked

- **"One branch, one named state"**: false by §5.2. **A fork whose call turn carries reasoning gets a 409**: the probe
  runs on every messages fork (`crates/serve/src/fork.rs:530`, `:590-631`) and appends a user message; whether a given
  template writes the turn differently is not checked [u]. Jobs avoid the case (§10).
- **"79 % of a sort item's wall is the re-sent call turn, 0.6 s is left"**: derived from a 2.84 s item with a
  1,184-token tail on an unstated seat, an estimated 150-token item and the M5's cold rate [r, d]. Not a target.
- **Inkling 2 Mini's state size**: the engine labels it derived (`docs/serving.md:455`), the desktop app's docs
  measured (`desktop: docs/architecture.md:258-259`); the owner's 0.40–0.52 GB agrees with the formula. **173 MB for
  50k on V4.1, a budget of about 541 MB, "V4.1's fork rewinds the live slot"**: not in the engine's docs at v0.4.6;
  kept as the owner's readings.
- **pi folds later system messages into the first**: its documented default (`packages/coding-agent/docs/`
  `models-configuration.md` L136); that its prompt patches reach a local server as system messages is inferred, not run.
- **"Undo a failed tool call" as a cheaper path** (README, goal 3): it saves no prefill, only context tokens (§6.3, Q5).
  **`id_slot`**: a llama-server lever that bloomery refuses (`docs/serving.md:95-98`). **"The Mac checkpoints at each
  message start"**: true of the live session (`docs/mac.md:364-366`); a host-cache entry restores whole (`:457-458` of
  `docs/serving.md`).

## 19. Decisions most open to attack

**D1** The journal is the truth; engine states are evictable copies of path prefixes (§3, §5). **D2** The prefix rule
is at the message level, with a floor of `prompt_tokens(R) − slack` and none without a slack fact (§4.3). **D3**
Capabilities are per (endpoint, model, backend), each with its source (§4.2). **D4** Pin only job bases, hot branch
points and post-compaction roots, inside B − s(n_live) (§5.3). **D5** Failed calls stay on the path; rewinding is a
user action (§6.3). **D6** Tools are fixed per session; grants reach the model as user-role notes; no late system
message (§7.5). **D7** A job's base is built for the job, without the chat history (§10). **D8** tokio, `BoxFuture`
traits for `dyn` use, a cancel-safety statement on every public async function. **D9** ACP outside, tree, job and cache
actions as `_tongs/*` extension methods (§11.3). **D10** One JSONL journal per session (§3.3).

## 20. Open questions for the owner

- **Q1** A job base without the chat history (D7): acceptable, or must items see the conversation? **Q2** (closed) v0 has the `shell` tool under the approval hook; model-chosen commands are verified in the VM lane.
- **Q3** A text-protocol tool-call fallback for endpoints with neither native calls nor a schema: v0 or later? **Q4**
  The kill thresholds (at M3; half the re-read on T1, T2, T5; 1.1 × on a plain server): the right numbers? **Q5** README
  goal 3 names "undo a failed tool call" as a cheaper path; reword it to "branch back" and "resume"?
- **Q6** A JSONL journal per session rather than SQLite? **Q7** Public enums exhaustive until 1.0, so a new variant
  breaks callers on purpose? **Q8** tokio as the only runtime (Tauri 2 and the ACP crate both use it [u])?
