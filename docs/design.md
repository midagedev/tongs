# tongs — design

Status: the design the code was written from (2026-12-09, before any code, revised after its review). It is a design
and not a manual: `README.md` and the files of `docs/` say what the program does, and `docs/features.md` and `docs/ideas.md` say what is built
and what is planned. Where this file and the program differ, the program is right. A section about something that is
not built says so under its heading: §5 (the cache policy), §10 (jobs), §11.3 (ACP), the tasks of §15.3, the VM tests
of §15.4, §17 (the kill check), and the parts of §11.2 and §16 that name `tongs acp` and jobs, and the sweep of extensions of `tongs doctor` (§11.2). Decisions
**D1–D14** are in §19, the choices once left open in §20.

**Marks.** [m: source] measured, with the file that records it; [d] derived here from marked inputs; [r: source]
reported where the run record is not public or was not re-read; [u] read in code or docs, never run. Thresholds chosen
here say "design value"; an engine's defaults, limits and codes are specifications, cited by path. **Sources.**
`bloomery:` is `github.com/midagedev/bloomery` at tag `v0.4.6` (a bare `docs/…` or `crates/…` path is bloomery's). Other
harnesses' sources and documents were read as prior art; none is named or compared here. [r: the review] marks a line of the ACP
schema (@13c0c31) or of llama.cpp (master `a4e4ef8d00`) that the design review read and this revision did not.

## 1. Goals and non-goals

1. **A library a desktop app links.** `tongs-core` holds the journal, the loop, the engine contract, the tools and an
   MCP client (the cache policy and the jobs are designed, §5 and §10, and not built); a Tauri 2 app links it and keeps
   its UI. `tongs-tui` and `tongs-cli` (the `tongs` command) sit on the same core; the ACP agent (§11.3) is not built.
2. **Any OpenAI-compatible chat endpoint works.** `POST /v1/chat/completions` with streaming, `tools` and
   `stream_options.include_usage`; nothing more is required of a server.
3. **A server that offers more makes the same user-visible action cheaper.** The action stays; its path changes. A
   refused fast path falls back visibly, as a named event. Not built: no adapter uses a server's cache routes yet (§5,
   §14).

Not in v0 (a caller that asks gets a refusal by name): MCP as a server, and the MCP servers an ACP client hands over
(§11.3; the MCP client of the config file's servers is built, `docs/mcp.md`); a sandbox of the network, of reads and of
the MCP servers (a `shell` command's writes are confined by the OS, §7.4); audio, and images a person attaches or a screenshot tool
takes (the agent reads image files with `read`, §3.4 and §4.2; bloomery refuses to save a state that holds an image,
`docs/serving.md:991-992`, `:1014-1015`, and a resume needs the save); parallel branches from one prefix (§14, ask 7);
pins of branch points, a two-request constrained step per call, pin methods for clients and a text-protocol tool-call
parser (§20); the Responses and Messages APIs, sub-agents, memory, skills, plugins, schedules; launching an engine (the
host does that and hands tongs an endpoint).

## 2. Vocabulary

- **Journal**: a session's append-only file of entries, the one source of truth; entries form a **tree** by parent id.
  A **path** runs from the root to an entry through path entries (§3.1); a **head** names one; the **active head** is
  where the next turn appends. **Header**: what a template renders before the first message (system text, tool specs,
  `chat_template_kwargs`). **Projection**: the message list a path sends (§3.4). **Wire profile**: the wire version and
  reasoning rule that make a message's bytes (§3.4). **Series**: requests under one header whose lists extend one
  another (§4.3); a **break** ends one and is always a `header` entry naming its `why`.
- **Locator**: where a server is and the credential that reaches it. **EngineId**: what serves there (backend, served
  model, model fingerprint, §4.2). Facts, pins and spill files hang on the EngineId, never on the Locator: a desktop
  app that starts its engine on a new port each launch is the case.
- **State**: an engine-side copy of a path prefix (a slot's sequence, a prompt-cache entry, a named cache, a cache
  file), evictable, never the truth. **Pin**: a state under a name tongs gave; **spill**: a pin written to a file;
  **restore** reads it back. **Job**: one base and many items, each one request. **Re-read**: `prompt − cached` tokens,
  the cost this design lowers. **Floor**: the cached tokens a fact backs; **verdict**: the floor beside what the engine
  reported (§4.3).

## 3. Data model (journal format v1)

Format v1 grows by optional fields: a field a build knows reads as its default when the line has none (`tools`,
`settings` and the first header's `folder` are such fields), and a build reads a field it does not know as an error by
name (`unknown_field`), so a journal written with a later field asks for the newer tongs. A change that cannot be an
optional field moves `v`, which a build that does not read it refuses as `unknown_version`.

### 3.1 Entries

One JSON object a line: `{"v": 1, "id": …, "parent": …, "at": …, "kind": …, …}`; `at` is the clock seat's Unix
milliseconds. **Path** entries make paths and render; **off-path** entries hang off the last path entry of their
request; **side** entries hang off the active head's entry when written. Off-path and side entries never render and
are never on a path, so no branch reaches one.

| kind | class | holds |
|---|---|---|
| `header` | path | system text; tool specs and render settings as the bytes sent; the wire profile; `why`; for `why: compaction` the summary, `tail_start`, the instruction sent and that request's usage (§8); on the session's first header, the work `folder` it was started in |
| `user` | path | text parts; `origin`: typed, attachment, note; an attachment may hold one `image` (below) |
| `assistant` | path | text, reasoning, calls (id, name, argument string as received), finish reason as received; the request's fields, `digest` and `engine` (EngineId); usage; optional `speed` (the request's measured figures, §4.1 "Speed"); floor and verdict |
| `command` | path | a command a person ran themselves with `!` in the chat: the line, how it ended (`exited` with a code, `signaled`, `timed_out`, `cancelled`) and the output as the `shell` tool bounded it; the next request carries it as a user-side note before the prompt, the output enclosed between two lines the note owns (it is no call and no `tool` entry) |
| `note` | path | a context note tongs wrote, a user message the model reads: `note`, one of `place`, `memory`, `unattended`, `attended`, `limit`, `message`, `empty`, `length`, `deadline`, `check`, `todo_carried`, `todo_edited`, `todo_nudge` (a closed enum, §7.6; the last three are §7.11's), and `text`, the note exactly as stored and sent; a `message` note also holds `mail`, `{"from", "offset"}`: the sender and the position just past its line in the inbox file (§7.8); the next request carries it as a user-side message joined with the entries around it (§3.4), before the prompt of the run that needs it (the `limit` note, after the tool results of the last turn; a `message` note, at the turn boundary that read it; the `empty` note, after the answer that held nothing: it joins the user message before it, or is a user message of its own after a tool result) |
| `hook` | path | context, feedback, or stop return contributed by a lifecycle hook (`event`, `hook`, optional `origin`, optional `tool`, optional `stop_return`, bounded `text` marked as coming from a hook rather than the user); rendered as a user-side piece joined with adjacent user entries (§3.4) and replayed byte-for-byte on reopen without re-running hooks (`docs/hooks.md`) |
| `cut` | path | an answer the person stopped with `esc`, carried into their next message: the text and reasoning that arrived exactly as they arrived, no calls, `partial`, the entry of the `partial` it repeats, and `calls`, how many tool calls the stopped answer had begun. Written by the next `prompt`, before its `user` entry, only when the journal's last entry that is not a side entry is that `partial` (cancelled, with non-blank text, hanging off the path's tip); the next request carries it as an assistant message and a user-side note of the person's own (§3.4). It is a copy, so the `partial` stays where it was and `resume_run` still repeats the stopped request |
| `engine` | side | the engine the session runs on from here: its name in the config file (or `addressed` for a chat started with an address alone) and its `EngineId`; written by `/model NAME` and before the first request a chat sends in a session whose last entry says another engine; the last one in journal order is where the session was left, and the requests after it go to that engine (the header's wire profile is not changed) |
| `tool` | path | a call id and one of: output, exit status and the output's `images`; a named error; `rejected`; `cancelled`; `not_run`; `interrupted` (it started; its effect is unknown). Under a time limit the text of the last output, error or rejection of a turn ends with the line of the time left (§6.2): it is written here once, and every reader of the journal gets it as text |
| `partial` | off-path | a cancelled, cut, failed or stalled (silent past the idle limit, §6.3) answer: the request digest, what arrived, why it ended; the next `prompt` copies a cancelled one that has text into a `cut` entry (above) |
| `refused` | off-path | an answer tongs could not use (an unreadable call), with the engine's error as sent |
| `empty` | off-path | an answer the model ended with `stop` and no text and no call (§6.3), unless it is a long thought the run asks on from (§6.2; that one is an `assistant` entry): the answer as received (its reasoning included), the request's fields, `digest` and `engine`, usage, optional `speed`, floor and verdict, and `reask`: `asked` (the run asked once more), `twice` (this was a re-ask's answer, and the run ends) or `barred` (the run ends without asking: it was the retry of an unreadable call, the last turn, or no turn was left) |
| `job`, `item` | off-path | a job's spec and base digest; one item's key, text, answer, scores and outcome (M3; not built: a reserved kind no build writes) |
| `head` | side | `name`, `to`: sets that head and makes it active |
| `started` | side | `entry`, `call`: an effectful call is about to run (§6.2) |
| `fact` | side | a copy of an engine fact the session used, with its source (§4.2) |
| `inbox` | side | `event`: `{"attached": {"path", "offset"}}` when a run attaches an inbox file (the absolute path, and the position it reads from), or `{"refused": {"offset", "bytes", "cause"}}` for a line skipped by name; written only by a run given `--inbox`, so a session that never had one holds none (§7.8) |
| `todo` | side | a person's edit of the todo list (§7.11): `edit`, one of `{"add": "text"}`, `{"done": n}`, `{"drop": n}` or `"clear"`, and `items`, the whole list after it, each `{"text", "state"}`; written by `/todo` between runs and always synced; the chat refuses a change in a session that does not list the `todo` tool |
| `hook_effect` | side | `effect`: `{"tool_filtered": {"call", "hook", optional "origin", "original"}}` or `{"tool_rewritten": {"call", "hook", optional "origin", "original_arguments", "rewritten_arguments"}}` recorded beside the path so the journal keeps both original and transformed values without changing wire bytes on replay (`docs/hooks.md`) |
| `policy` | side | the approval policy at session start; a granted "always" and its key; the permission mode in force when it changed (§7.3); the names, never the values, of the variables `shell` gets (§7.5) |
| `cache` | side | a pin, unpin, eviction, spill, restore or refusal (M3; not built: a reserved kind no build writes) |

**The folder.** The first header (the root, `why: start`) records the work folder the session was started in, as
`"folder":"<absolute path>"` after `why`: the first root of the work folder the host granted, which is absolute with its
symlinks followed. A journal's first line therefore holds the absolute path; a journal attached to an issue carries the
absolute folder path of its first line to whoever reads it. The `~` that `tongs sessions` writes for the home folder is
display only, never read back and never written. It is written once, with the session; a reopen appends
and never rewrites it, and a later header carries none (a journal that holds one on a header with a parent does not
read: `malformed`). A session made with no
folder granted writes no key. A journal written before the field existed has no key, which reads as *unrecorded*
(`Folder::Unrecorded`): never an empty text and never a folder guessed from where the journal lies. The folder is not
part of any request, so no wire byte and no prefix digest moves. Format v1 stays v1: the field is optional on read,
as `tools` and `settings` are, and a build that predates it refuses a journal that holds it by name (`unknown_field` —
upgrade tongs), which is the rule the strict reader already has for any later field. Whether two folders are the same
is one function (`Folder::standing`) over the recorded text and the first root of the folder a host works in; it reads
no disk, so a folder that is gone is simply another one. `tongs chat -c` and the chat's own list offer only the
sessions of this folder, `tongs chat --session ID` asks for `--here` to open another's, and `tongs sessions` shows each
session's folder.

**Folders beside the work folder.** A work folder may hold more roots than the one a session starts in (`--add-dir PATH[:ro]`,
the config key `add_dirs`), each read-write or read-only (`Access`). A session that has any records them in an optional
field `"added":[{"path":"<path>","access":"read_write"|"read_only"}]` after `folder`, which stays the start's text, so a
journal with none is the line it always was and an older build refuses one with them as an `unknown_field` (the
optional-field rule above). `Folder::standing` compares the start alone. A reopened session is granted
the recorded folders again when the start gives none, the same ones when it gives the same, and a start that gives others
is refused by name (`session_other_folders`). One work folder decides what is writable (`WorkFolder::writable_roots`):
the file tools' write, edit and move refuse a read-only root (`read_only_folder`) at the plan and again where the file is
written, and the shell's sandbox is handed the writable roots and no others; a read-only root may not overlap another
root, so a path never has two accesses.

**Images.** A tool's output may carry images, and an attachment one. An entry records an image as a hash, never as
bytes: `{"label", "sha256", "media", "bytes", "width", "height"}` for a tool's (the `label` is the text the model reads
before the picture, stored as the tool wrote it and never made when a request is rendered), `sha256`, `media`, `bytes`,
`width`, `height` for a user entry's `image`. Both are top-level fields of their entries, so a build that predates them
refuses the line by name (`unknown_field`, upgrade tongs), and a line with none is written as before. The bytes are a
blob file of the session (§3.5). Only `png` and `jpeg` are sent, within 2048 px a side and 3 932 160 bytes (5 MiB of
base64, derived: a 4-character group holds three bytes), and only a whole file: a png must end with its `IEND` chunk
(nothing follows it, PNG 3rd edition §15.3.1) and a jpeg must have its `FF D9` end-of-image marker, so a screenshot half
written when the call read it is not sent (`image_not_whole`, which names which). A jpeg may have more bytes after its
marker (a multi-picture or motion-photo file; ITU T.81 asks only that the image end with the marker), and the bytes sent
are the file as it is, none cut, so the whole file counts against the size bound; the bounds are judged first, so a file
over them says `image_too_large` whatever its end. A format is named by its structure, not by two letters: `BM`,
`GIF89a` and `RIFF` alone do not make a bitmap, gif or webp (the evidence each needs is the table in `image/header.rs`),
so a text file that starts with them is read as text. Structure is evidence too, not proof (`GIF89a format, ...` is text
that passes the gif table): within the read limit a file whose head names a format tongs does not send goes to the text
path first, which reads it when it is text and names the format when it is not, and over the read limit the head names
the format only when the first 1 MiB is not text either (a text file over the limit is `file_too_large`, whatever it
starts with). The `read` tool refuses another format or a larger file by name (`unsupported_image_format`,
`image_too_large`), whatever the file's size: the size is taken from the file system first, and an image over the read
limit (8 MiB) is refused from its first 1 MiB (`HEAD_BYTES`: the start-of-image marker, fifteen segments of at most 65
537 bytes each and the 9 bytes of the frame header make 983 066 bytes, a sixteenth would not fit) and not read whole.
The refusal is the call's result. A host with no blob store gets the tool result `no_blob_store`, and the run goes on. A
request carries at most 20 images (`IMAGES_PER_REQUEST`, whatever else is configured, each time a file is read counting
once). When one more would take it over, the oldest are let go until at most ten are left (`IMAGES_KEPT` [d]), the new
ones among them: a note stands where each was, and says to read the file again if it is needed. An image the model has
not answered to yet is never let go, so a call whose images would make more than 20 of those is answered
`too_many_images`, none of them is kept, and the result says to read them in the next answer. Which images are let go is
computed from the path (`image/room.rs`: walked from its start, or from what the last compaction kept, answer by
answer), so it is no journal line, and a session read back sends the same bytes. It changes the request from the first
image let go on, which a server that caches prefixes reads again; that is why ten go at a time and not one a read, and
the first request without them is preceded by one `images_let_go { count, carried }` event. After a reopen only the
images carried are read, so an entry from before that point has no price (`image_unavailable`), and a session closed
between the break and its request has no floor for that request. The files stay with the session: a branch from before
that point shows them again, a compaction that keeps a turn reads the turn's images back before it asks for the summary
(one that cannot be had refuses the compaction there, by name), and the request that asks for a summary lets go of the
same ones as the request before it. A path that holds an image whose blob is missing, damaged, not loaded or over the
bound below is refused when a request for it is built (`image_unavailable`, naming the image and why: `missing` is a
blob the store looked for and did not find, `not_loaded` one this process has not read or has let go); the session stays
open and a branch from before the image sends. A path over the bound cannot be compacted either (a compaction renders
what it summarizes, and cannot render images that are not held), so for that case the advice is to branch from before
the entry or to start a new session. An engine that takes no images is not sent a path that holds one
(`images_need_sight`, §4.2): the refusal comes before anything is written or sent and names the entry at which the first
image joins, so a branch before it can go on.

### 3.2 Identity

- `EntryId`, `SessionId`: 128 bits, time-ordered and random, from the id seat (§4.1).
- `PrefixDigest`: SHA-256 chained over the bytes the request builder emits (§4.1): `d₀ = H("tongs-wire" ‖ version ‖
  header bytes)`, then `dᵢ = H(dᵢ₋₁ ‖ len(mᵢ) ‖ mᵢ)` over each message, system message first; a request's digest is its
  last. No URL, no EngineId and no per-request field (`model`, `max_tokens`, `tool_choice`) enters. One digest means
  one header and one message list, and "list A is a whole-message prefix of list B" is one comparison of B's chain at
  A's length with A's digest.
- Argument strings, finish reasons and error fields are kept as received and never written back from a parsed value: a
  rewritten object can render to other tokens than the model wrote (R24). Arguments that are no JSON object are the exception on
  the wire (§3.4).

### 3.3 Heads, writes and repair

- **Heads are entries** (D1, D10). Replaying the journal: a `head` entry sets its head and makes it active; a path entry
  whose parent is the active head's entry advances the active head to itself; nothing else moves a head. A session
  starts with `main` active at its first `header`. There is no separate heads file.
- **Writes.** An entry is one `append` of one line. Synced: every `started`, before its call runs; the `tool` entry of
  an effectful call; every `head`, `policy`, `command` and `engine`; a run's last entry, however the run ends. Other appends are written
  and become durable at the next sync, which also makes every line before it durable: an `assistant` entry is durable
  by the `started` of its first effectful call, so no effect happens before the journal durably says what was asked
  and that it began. One sync a text turn, two more for each effectful call [d: from this list; the counts are pinned
  by `tests/loop_overhead.rs`]. Until that `started`, a crash loses the assistant line as it loses a text answer's:
  nothing had happened.
- **Guarantees.** (1) Every call on a path has exactly one `tool` entry after it on that path, before the next `user` or
  `assistant`, at every sync point and after a repair. (2) An entry never changes once written; a correction is a new
  entry, an edit a branch. (3) Every request on a path can be rebuilt from the journal: its header, the projection and
  the fields on the entry it produced; a compaction request from its header's instruction; a job item from the job's
  base and the item's text.
- **Repair**, at `open_session` and at the next call of a session whose run future was dropped (§6.2): (1) a last line
  without its newline is cut, with a `journal_repaired { bytes }` event: the only write that is not an append, and
  idempotent; and a blob no line names is removed and counted (`blobs_removed`, §3.1, §3.5); (2) a call on the path with no `tool` entry gets one, synced: `interrupted` if a `started` entry names it,
  else `not_run`; (3) a path that ends in a `user` or `tool` entry stays so, for `resume_run` (§6.1).
- **Memory and shedding.** The journal file on disk is the full record; an open session's in-memory `Tree` keeps the
  entry bodies the active path's next request needs (from the last compaction's turn opening and kept `tail_start`
  onward, plus the header in force before that tail and any trailing cancelled `partial` hanging off the active tip) and
  sheds the bodies of earlier entries, other branches and old side/off-path entries after a compaction, a head move, an
  open or a settle. Every entry keeps a compact slot in the tree: its id, parent link, kind, timestamp, turn counter,
  waiting-call count, running tally, compaction-tail link, small flags, and its journal line location (1-based line
  number, byte offset, byte length and a 128-bit SHA-256 prefix hash of the raw line). Session-wide facts that outlive
  compaction (root folder, title, latest approval mode, `engine` entry, inbox ledger, last request fields, last verdict)
  stay on the tree, while active-path todo and stop-check states advance incrementally. When a caller needs shed bodies
  (`/tree`, `/inspect` replay on reopen, `branch`, `switch`, `price`, `prices`, `use_engine` policy reload), the store
  reads only the needed byte ranges (`Store::read_ranges`), verifies each line's hash, JSON and header metadata, and
  returns a named error (`JournalError::EntryUnavailable`, `entry_unavailable: …`) if a line is missing, truncated,
  changed, malformed or mismatched — never a silently empty body. Calling `TreeView::new` or `Tree::entries_all` on a
  shed tree without hydrating first fails with `TreeError::EntryShed`. The journal format and wire bytes do not change.

**What a crash can lose.** Every kind the journal writes, with the durability the code gives it. `Synced`: on the disk
when the append returns, and every earlier line with it. `Written`: handed to the operating system, on the disk at the
next sync. `floor` is what the journal gives the kind whatever the caller asks (`floor` in `journal.rs`); `run asks` is
what the run loop asks above the floor (`run/`); a kind whose floor is `Synced` has nothing to ask. A kind with no
sync of its own is made durable by the next one, so a crash loses a suffix of the journal: the lines after the last
sync, and at worst a torn last line, which repair cuts (`journal_repaired`). It never loses the record of an effect:
`started` is synced before its call runs, and so is the `tool` entry that follows an effect.

| kind | floor | run asks | durable when |
|---|---|---|---|
| `header` | Written | Synced, for a compaction's header; the session's first header is its creation: the file is written whole, synced and renamed into place, and the directory is synced | at once |
| `user` | Written | Written | the next sync |
| `assistant` | Written | Written | the `started` of its first effectful call, else the run's last sync |
| `tool` | Written | Synced after an effect, Written for a call with none (`read`, `list`, `grep`, a refusal) | at once after an effect, else the next sync |
| `command` | Synced | - | at once |
| `cut` | Written | Written | the next sync |
| `note` | Written | Written | the next sync |
| `hook` | Written | Written | the next sync |
| `partial` | Written | Synced | at once |
| `refused` | Written | Written | the next sync |
| `empty` | Written | Written | the next sync |
| `head` | Synced | - | at once |
| `started` | Synced | - | at once, before its call runs |
| `fact` | Written | Written (nothing appends one yet) | the next sync |
| `policy` | Synced | - | at once |
| `engine` | Synced | - | at once |
| `inbox` | Synced | - | at once |
| `todo` | Synced | - | at once |
| `hook_effect` | Written | Written | the next sync |

The run's last sync comes however the run ends, so a text turn is one sync: its `user` and `assistant` lines are
`Written` and a crash before the run's end loses both, and the session is as it was before the prompt. A session
opened again owes one sync, which its first run's end pays. The reserved kinds `job`, `item` and `cache` are written
by no build. `crates/tongs-core/tests/durability_table.rs` reads this table: its kinds are the journal's, each `floor`
cell is what the journal does when `Written` is asked, and `run asks` never claims less than the floor. The
`run asks` cells themselves are read from the call sites (`run/turn.rs`, `run/calls.rs`, `run/compact.rs`); the run test
`tests/run_api/tools.rs` holds the syncs of a turn with effectful calls, one append at a time.

### 3.4 The projection and the wire profile

A request for the active head sends the header fields and system text of the last `header` H on the path, then the
**projection**. Let C be the last `header` on the path with `why: compaction` (H itself or earlier). With C: C's summary
as a user message, the path entries from C's `tail_start` up to C, then every path entry after C; when `tail_start` is an
answer (a run compacted its own tool loop, §8), the entries that opened its turn go first, before the summary. Without C: every path
entry from the root. `header` entries add no message, so a break other than compaction (`tools`, `system`,
`settings`, `wire`) sends the whole history again under the new header; only compaction leaves history out, and the
journal keeps it.

- **Consecutive user-role renders merge** (D12): a summary and a kept tail's first user entry, a context note
  (the `note` entry, §3.1, §7.6), a hook's context or feedback (the `hook` entry, §3.1, `docs/hooks.md`), a command's note (the `command` entry of a line a person ran with `!`, §3.1), a prompt after a cut first turn become one
  user message whose `content` is their texts joined by a blank line, in path order, up to the next assistant or `tool`
  entry: several commands in a row and the prompt after them are one message. A context note, a hook entry, a command's note and a
  cut's note are one mechanism: each is rendered once, when its entry is taken into the projection, as a piece of the open
  user run (`Piece::Note` in `projection.rs`), so they join it the same way. A template that wants roles to alternate
  gets them (`bloomery: crates/serve/src/fork.rs:595-597`).
- **A stopped answer is carried** (the `cut` entry, §3.1). It projects as an assistant message with the text and the
  reasoning as they arrived (the reasoning under the same rule as a whole answer's), no `tool_calls`, and a user-side
  note that joins the next prompt like a command's note: "I stopped your last answer before you had finished it; it ends
  where I stopped it.", followed, when the stopped answer had begun a call, by "A tool call you had begun was cut off and
  did not run." Calls are not carried because the arguments of a call cut in the middle need not be JSON, and a call on
  the wire needs a `tool` result, which a call that never ran does not have; the note tells the model what it cannot
  see, so it does not take the missing call for a decision. An answer with no text (stopped while waiting, thinking or
  naming a call) is not carried; its `partial` stays off the path and the prompt merges with the stopped one as it did
  before. The request after a `cut` lists the stopped request's list, the stopped answer and the new user message, in that
  order, byte for byte the same on every request after it and in a reopened session. No wire byte a request wrote before
  changes (no `user`, `assistant` or `tool` entry projects differently), so the wire version stays 1; the `command` kind
  was added the same way (`390fa4e`), and so was the `note` kind (2026-12-12): a journal with no note
  projects the bytes it always did, and the system text and the notes are written by the host from a new session on, so
  no request of a session that exists changes. (AGENTS.md's rule, "never change what a request sends without a named
  break", is kept: a session's header is fixed for its life, and a reopened session sends the bytes it sent, but for the
  broken arguments below.) A build
  that predates the kind reads a journal that holds one as `unknown_kind: … upgrade tongs`, by name, which is the rule
  the strict reader already has (a test pins it); it never reads one as damaged.
- **Message bytes**: compact JSON, keys in this order: `role`; `content` (a string, `null` for an assistant turn of
  calls with no text); `reasoning_content` (when non-empty); `tool_calls` (when non-empty: `id`, `type`, `function`
  {`name`, `arguments`}); `tool_call_id`. `arguments` that are no JSON object (a call cut at the length limit, a model's slip) stay
  in the journal as they came and are sent closed where they were cut (`{"command":"cd /` as `{"command":"cd /"}`), or without what
  follows the last whole member, or as `{}`: a server that parses the arguments of past calls answers 400 to every later request of the session
  (bloomery ended 2 Terminal-Bench runs so on 2026-12-21; 2026-12-31). A message's bytes are made once, when the entry that closes it is written,
  and kept with the session; a user message that can still grow is made at send time. Once a path compacts, `Projection`
  trims its retained entry vector to the compaction's live window (the turn opening if any, `tail_start` onward, and the
  header in force before `tail_start`), so pre-compaction entry bodies are not pinned by the projection either.
- **Images ride in a user message, after the turn's tool messages** (the OpenAI wire has no image in a `tool` message, and
  bloomery refuses an image in any role but `user`): a tool entry's message is its text alone; the images of the calls of
  one turn follow the last of that turn's tool messages as one user message, each as its label (a `text` part) and then
  `{"type":"image_url","image_url":{"url":"data:<media>;base64,…"}}`, in the order of the calls; no `detail` is sent
  (vLLM ignores it). A user message with an image is a `content` array, and one with none stays a string, so a path with no
  image sends the bytes it always did. A closed message keeps the base64 of its images with the rest of its bytes (a path's
  images cost 7/3 of their file bytes in memory: the blob once, and its base64, 4/3 of it, once more, [d]: at the bound, 78 643 200 B
  of blobs and up to 104 857 600 B of base64 in the closed messages, 183 500 800 B together); only the trailing open
  run is made when a request is serialized. The SHA-256 in
  an entry is a file name: it is not in the prefix chain, which covers the bytes sent. A session read back from its files
  sends the same bytes and its recorded digests hold (`tests/images.rs`, `tests/vision.rs`).
- **An image is read from its blob when the path that holds it is projected**, with its hash checked against its name, once
  for a process, and only the images a request renders: those of the entries from the last compaction's kept tail onward
  (the ones before the cut stay in their files). The bytes held (`HELD_BYTES`, 78 643 200 B, derived: 20 images
  of the largest size) are the bound of one request's images, and come back to it when a line that adds an image or moves
  the head is appended or the journal settles, at which the images of other branches are let go, oldest first, and read
  again when asked for, and when a move of the head is refused (`Journal::release_refused_move`). Between those more is
  held [d]. A head move's load keeps the images of the path being moved to and of the active one, each at most the
  bound: 157 286 400 B (2 ×) until its line is appended; when the move is refused, the head not having moved and nothing
  written, what it read is let go at once, oldest first, down to the bound. The images a call returned are held
  from their blobs' writes until its line is appended: at most the bound less what the request carries (the room check
  counts the call's images together, before the first blob is written; the calls of one answer are answered one at a
  time, each call's line appended before the next call's images are judged, and a head does not move while a run is on,
  so every move has ended, made or refused, and left at most the bound held). So the most a session holds is 157 286 400 B,
  twice the bound: the move's reading, or the request's own images and the pending call's, which are at most the bound less
  what the request carries on top of at most the bound [d]. A move whose future is dropped between its reading and its
  line, by a host that goes on with the session, is the one case this does not cover (the chat drops one only at quit,
  where the process ends): what it read stays held until the next such line. A request whose images alone are over it is not
  read at all: its path is refused by name (`image_unavailable`, `over_bound`) and not held over the bound. The count bound
  above keeps a request made by this build under it, so that case is a session written under another bound.
- **Reasoning is sent back as received** (D11): `reasoning_content` carries what the server sent and the template
  decides what it renders (bloomery hands the field to the template, `crates/serve/src/api.rs:12312-12318` [u]; a
  template may drop past runs' reasoning, §4.3). The rule is part of the wire profile, frozen for a series: a server
  that refuses the field gets the configured profile `reasoning: drop`, and a change of rule is a `wire` break.
- The wire version starts at 1. A change to these bytes bumps it, adds a `PREFIX_MOVES` entry and re-records the golden
  bodies in the same change (§15.2); a session written under an older version continues under a `wire` break.

### 3.5 On disk

Beside the sessions the root holds `facts/` and `facts.lock`, the engines' measured facts and the lock their writes
take (§4.2); neither is a session, and a listing of sessions passes over both.

A session is a directory under a root the host gives (the CLI's is §11.2): `journal.jsonl` and `lock`, an advisory lock
held while the session is open, and `blobs/`, the images of the session (below). A process names itself once, at the top of its `main`, with a `Holder`: its pid and a
random 128-bit token from the operating system (R18: the host reads them and hands the `Holder` to every `DirStore`).
The lock file holds one line, `<pid> <token as 32 lowercase hex digits>` and a newline, the record of the holder that
took the lock last, and it stays after the lock is let go. The lock is let go by name when its handle drops (an explicit unlock, not the close of the file): a command another
thread is starting keeps a copy of every open descriptor, the lock's among them, from its `fork` to its `exec`, and an
`flock` is on the open file description that copy keeps open, so a lock left to the close could outlive its handle and
refuse a reopen made at once [m: 240 of 500 drop-and-reopen pairs refused on a loaded Linux machine with two threads
starting processes, 161 and 179 in two more runs; none with the unlock, `reopen::the_race…`]. A refused open reads the
lock file (at most 45 bytes) and says `held_here` only when the token is the asking store's own, which is this process's: the pid decides nothing, since two
containers over one state directory can both be process 1. Any other holder is `locked`, naming its pid. A file that is
not exactly a record (empty, a record cut before its newline, the pid-only line an earlier build wrote, other text, too
long, or unreadable) names nobody: the refusal is `locked` with no pid, never a guess. In the instant between another
holder's take and its write the file still names the one before, and so it does for as long as a build older than the
record (one that takes the lock and writes no line) holds it: over one state directory with mixed builds the refusal
names the holder before that build, which may be this very process (`held_here`) or one that has long let go. The pid in
`locked`'s "process N" is the number its holder saw in its own pid namespace: a person on the host, or in another
container, may find no such process there, or another one. A `MemStore` has one process's handles only, cannot
tell holders apart, and answers `locked` with no pid. A new session is written under a temporary name and renamed into
place. The folder check of `--session` reads the journal's first line alone, at most 16 MiB: a first line past it is
`first_line_too_long`, in every store (the format bounds no header; the bound is a design value, 16 MiB, the one the MCP
reader puts on a message). A session holds no engine bytes: spilled states live in the engine's folder, named by `cache`
entries. `blobs/<SHA-256 of the file, 64 lowercase hex digits>` holds an image's bytes, with no extension: the format is in
the entry. A blob is written under a temporary name, synced and renamed into place, before the line that names it (a line
that names a blob not written first is refused, `image_not_put`). A put returns only when the names it made are durable: the
blob folder is synced, and so is the session's folder, which holds the blob folder's own entry; an intact blob of that hash
is not written again, but both folders are synced then too, since the put that wrote it may not have got as far; a damaged
one is replaced; a blob is read back only if its bytes hash to its name. The folder is mode
0700 and a blob 0600 on Unix. A crash between the blob and the line leaves a blob no line names:
the next open or settle removes it and counts it in `journal_repaired`'s `blobs_removed` (a repair that removed only blobs
is not clean: the host is told). A reader that is not the session's (`tongs sessions`, the viewer) reads the lines and
never the blobs. JSONL rather than SQLite: one file a session, readable with `grep`, append-only by construction, no migration
(D10).

## 4. The engine contract (M0)

### 4.1 Types

```rust
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;  // ours: no `futures` dependency
pub struct Locator { pub base_url: BaseUrl, pub credential: Option<Secret> } // `Secret`: redacted, never written
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EngineId { pub backend: String, pub served_model: String, pub fingerprint: String }
pub struct WireHeader(Arc<[u8]>);   // `"tools":[…]`, then `,"chat_template_kwargs":{…}`, each only when set
pub struct WireMessage(Arc<[u8]>);  // one message (§3.4)
pub struct ChatRequest {
    pub header: WireHeader,
    pub messages: Vec<WireMessage>, // the system message, then the projection
    pub fields: RequestFields,      // `model`; `max_tokens`, `temperature`, `tool_choice`, `parallel_tool_calls`, `reasoning_effort`, `thinking` or `reasoning_budget` if set
    pub digest: PrefixDigest,       // §3.2, over `header` and `messages` exactly as `body` writes them
}
impl ChatRequest {
    /// `{"model":…,<fields>,"stream":true,"stream_options":{"include_usage":true},<header>,"messages":[m₀,m₁,…]}`
    pub fn body(&self) -> Vec<u8>;
}
pub enum Delta<'a> { Text(&'a str), Reasoning(&'a str), CallStart { index: u32, id: &'a str, name: &'a str },
                     CallArgs { index: u32, piece: &'a str } }
pub trait Sink { fn delta(&mut self, delta: Delta<'_>); }  // never blocks: the loop's sink feeds the event stream
pub struct Answer { pub text: String, pub reasoning: String, pub calls: Vec<Call>, pub finish: Option<String> }
pub struct Call { pub id: String, pub name: String, pub arguments: String }      // as received (R24)
pub struct Completion { pub answer: Answer, pub reused: Reused, pub completion: Option<Tokens>,
                        pub cache_refused: Option<String> }                      // bloomery's timings field, as sent
pub enum Reused { Reported { prompt: Tokens, cached: Tokens }, NotReported }
/// An engine's error object as sent: `type`, `code` (its JSON text; bloomery sends the status), `message`.
pub struct ServerError { pub kind: Option<String>, pub code: Option<String>, pub message: String }
pub enum EngineError {
    Connect { url: String, detail: String },                                // no response at all
    Http { status: u16, error: ServerError, retry_after: Option<RetryAfter> }, // refused before the stream
    StreamError { error: ServerError, partial: Answer }, // an `error` event after the stream began; no `[DONE]`
    StreamCut { partial: Answer },                       // the body ended with neither a finish nor `[DONE]`
    FirstTokenTimeout { waited: Millis },
    Cancelled { partial: Answer },                       // the token fired
    Malformed { what: String, partial: Answer },         // bytes that are not the protocol
}
pub trait Engine: Send + Sync {
    fn locator(&self) -> &Locator;
    fn id(&self) -> &EngineId;
    /// # Cancel safety
    /// On `cancel` it stops reading, closes the connection and returns `Cancelled` with what arrived. Dropped, the
    /// connection closes and nothing else happens: an adapter keeps no session state and journals nothing.
    fn complete<'a>(&'a self, req: &'a ChatRequest, sink: &'a mut (dyn Sink + Send),
                    cancel: &'a CancellationToken) -> BoxFuture<'a, Result<Completion, EngineError>>;
}
pub enum Durability { Written, Synced }
/// Each method, dropped, may have done its write whole, torn or not at all; §3.3's repair handles each.
pub trait Store: Send + Sync {
    /// Writes under a temporary name, syncs, renames into place.
    fn create<'a>(&'a self, id: &'a SessionId, lines: &'a [u8]) -> BoxFuture<'a, Result<(), StoreError>>;
    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>>;
    fn append<'a>(&'a self, id: &'a SessionId, lines: &'a [u8], durability: Durability)
        -> BoxFuture<'a, Result<(), StoreError>>;
    fn truncate<'a>(&'a self, id: &'a SessionId, len: Bytes) -> BoxFuture<'a, Result<(), StoreError>>;
    /// Held until the guard drops; another holder is `StoreError::Locked`.
    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>>;
    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>>;
}
pub trait Clock: Send + Sync { fn now(&self) -> UnixMillis; }
pub trait Ids: Send + Sync { fn entry(&self) -> EntryId; fn session(&self) -> SessionId; }
```

**The reasoning effort** is asked of a model in one of four ways, and which one a server takes is a fact the engine's entry
declares (`effort_field`), never a guess from its address: the request field `reasoning_effort` (`low`, `medium`, `high`,
`xhigh` or `max`, for the levels the entry's `effort_levels` lists), the request field `thinking` (`{"type":"disabled"}`
for `off`), the render settings `{"enable_thinking":false}` (`template_kwargs`, for `off`), or the request field
`reasoning_budget`, a count of tokens that caps the thinking (`-1` for no cap), one value for each level from a table the
entry may override (`effort_budgets`; the defaults are low 1024, medium 4096, high 16384, xhigh 32768, max -1), with `off` as the render settings and not a budget of 0,
which was never measured as off. The three request fields are
written after `parallel_tool_calls` when a session sets one and not at all otherwise, so a session that sets none sends the
bytes every earlier build sent, and no `PREFIX_MOVES` entry is needed (a field is in no digest). Each `assistant` entry
records the request's fields, so the journal says what each request asked for; a reopened session goes on with its last
request's when the engine is declared to take it, and `Session::set_reasoning` changes it for the next call (the change is
in the journal from the request that carries it). The render settings are the header's: they are in the first header and so
in the digest, only a session's start can ask for them, and a reopen or a `/model` move that would need them added says so by
name. The budget's field has a name the entry may give (`budget_field`); a name with dots is a path, written as one object
a dot (`reasoning.max_tokens` is `"reasoning":{"max_tokens":N}`). A host may also give a session fields of its own
(`SessionSpec::extra_fields`, `Session::set_extra_fields`; the engine key `extra_body` in `tongs`): any JSON under a name
the wire function does not write, written after the fields above and before `stream` in the order of the names, in no
digest, recorded in each entry's fields, and refused where a name is one tongs writes or the one the budget is written in.
A server may refuse a field or take and ignore it, which no wire says, so tongs sends only what the entry declares:
a value it does not declare is refused by name before the first request, and the file's top-level `effort` applies to an
engine that declares it and to no other. A `/model` move leaves the old engine's ask behind and asks the new engine's own
(its `effort`, else the file's). An engine's entry is the first declaration; where it declares no field (every start by
`--endpoint` alone), a fact may: a server whose `/props` declares `reasoning_budget` as `request` (the one word read; any
other is shown as written and read as not declared) says it at the connect, which a start reads itself, and `tongs doctor
--save` keeps the same declaration as the fact `budget`, source declared at `/props`, for a later start of a build that does
not say it. Either way an ask of an entry with no field then takes `reasoning_budget`, the entry's own field always winning, and
the start's default row says whose word it rests on. Where neither is there, a start of the chat or of `tongs run PROMPT`
asks the server once (`effort::learn`, `probe::ask_budget`): one streamed request of one answer token, `Say ok.`, no tools,
carrying `reasoning_budget` 4096, within 10 seconds, before the first turn and never journaled. The question is not whether
the server shortens its thinking, which no request shows (a field a server ignores costs nothing), but whether it refuses the
field, which would fail a start: 2xx is kept as `request` with source probed and one request, and a server that took the field
and ignored it is told so in the start's row; 400 and 422, the statuses that say the request itself is wrong, are kept as the
fact `refused` and send nothing; every other answer (a wrong key, a missing route, 408, 429, 5xx, a timeout, no connection, a
cut stream) settles nothing, keeps nothing, sends no budget and is asked again at the next start, and never fails a start
that asked for no effort. Such a start asks once and does not wait, as it can go without the default; `tongs doctor` and a
`/model` move ask once too. A start that was asked for an effort, by the flag or by its engine's entry, has no way on
without an answer (`Ask::ends_if_unsettled`): to go on would be to drop the effort, or to send a field nothing says the server takes, which may fail every request of the session. So there alone
(`probe::ask_budget_while_busy`) a passing refusal is asked again by the run's own rule (`run::retry::next`, §6.3), five
retries and one 30 s step for a 429, as long as the wait ends a second before 75 s (`EFFORT_ASK_LIMIT`) and before what is
left of a `--timeout`, which there counts the question (exit 81 where the server is silent to its end). An effort still not
settled by a cause that may pass is `effort_unsettled` with the exit of the cause (75 for a busy or silent server, 69 for
one that is gone or a spent quota), and not the `bad_value` (64), or `config_bad_value` (78) for
an entry's `effort`, that a 401, 403 or 404 ends with. It is
not asked where the entry names a field, for `--effort off`, by `tongs run -p`, `--script` or `tongs config`, or where
`TONGS_ASK_BUDGET` or the file's `ask_budget` says off; with it off, or with no answer, the start says so once
(`thinking_budget_unknown`) and an ask for an effort is refused naming why and the way out. `tongs doctor` makes the same
request by the same function and shows what it came to, and `--save` keeps it (and undoes a kept refusal). The one function
that decides what the facts mean is `effort::Learned::of`. A kept fact is read by the engine's id, which the connect makes
known, so an ask no entry field takes is refused after the connect and before the first turn.
One engine is asked for something unasked: a `reasoning_budget` engine with no effort set
anywhere is sent `medium`, as a state of its own that is not an asked effort, so a reopened session that carries a budget keeps
it and the line that says the default is derived from what the session sends.

A budget that cuts a thought is not sliced over filler calls (#37). A reply that ends in a tool call and whose thought
reached the budget minus a sixteenth leaves the run in `Thought::Cut` (`run/thought.rs`), and the next request is sent
with `reasoning_budget` -1 where the request carried a token budget; the one after it is `Thought::Capped` again. No
server tongs reads reports a thought's tokens, so they are taken as the reply's completion tokens in the share the
reasoning's bytes are of the reply's bytes (a design value, the sixteenth's `PIN` in `run/thought.rs` derives its error).
The event is `budget_lifted { turn, cap, thought }`.

M0 ships the `OpenAi` adapter (§4.2), `DirStore` (§3.5; the lock is `std::fs::File::try_lock` [u: stable since Rust
1.89]) and `MemStore`, `SystemClock` and `RandomIds`, and the test seats `FixedClock` and `SeqIds`. Timeouts run on
tokio's clock, which a test pauses. Counts are R7's newtypes (`Tokens`, `Bytes`, `Millis`, `UnixMillis`).
`CancellationToken` is tokio-util's (MIT). M3 adds `Engine::states() -> Option<&dyn States>`, defaulting to `None`
(§5.3).

**Reading the answer.** A status other than 200 is `Http`, with the body's `error` object (else `Malformed`) and
`Retry-After` as the server wrote it: `RetryAfter::Delay` for seconds, `RetryAfter::At` for an HTTP-date in the preferred form
(`Sun, 06 Nov 1994 08:49:37 GMT`; the two obsolete forms are no hint), so the adapter reads no clock. A 200 stream is read event by event: `choices[0].delta` pieces go to the sink as they arrive;
`finish_reason` is kept; `usage` gives `Reported` from `prompt_tokens` and `prompt_tokens_details.cached_tokens`
(bloomery `crates/serve/src/api.rs:6081-6092`); a `prompt_tokens` with no cached count is `PromptOnly`: the prompt's size, which the compaction line needs, and no claim
of reuse (2026-12-31; it was dropped before, so on such a server a run compacted only once the server refused a request as too
long); an older tongs reads a journal line that holds it as damaged (`malformed`), as it does a note kind it does not know; without `usage`, the last chunk's `timings` gives prompt =
`prompt_n + cache_n` and cached = `cache_n` (`crates/serve/src/genloop.rs:298-313`; llama-server the same [r: the
review, `tools/server/server-common.cpp:151-153`]); `timings.cache_refused` is kept; an event holding an `error` object
is `StreamError` (bloomery sends it in place of the rest, with no `[DONE]`: `crates/serve/src/api.rs:5916-5924`,
`:6371-6374`); `[DONE]` after a finish ends it; a body that ends without both is `StreamCut`. Every request sends
`stream_options.include_usage: true`: without it neither server puts `usage` in a stream (bloomery
`crates/serve/src/api.rs:2469-2473`, `:6409-6413`; llama-server [r: the review, `tools/server/server-task.cpp:494`]).

**Speed** (2026-12-12). A request's speed is three figures, each with the source named in its type
(`tongs_core::speed`): the decode rate (`Decode::Server` or `Decode::Clock`), the prompt processing rate
(`Prefill`, which only a server can say, so it has no clock form), and the wait for the first token (`first_token`,
always the clock's: from the request sent to the first text, reasoning or tool-call delta). The server's figures are the
last chunk's `timings`: for each phase its own `*_per_second` when it is a rate, else `*_n` over `*_ms`; a figure that
is zero or absent (a server that did no work writes zeros) is absent, never a rate. The prompt rate is over `prompt_n`,
the tokens the server computed, not the ones it reused. Where the server gave no decode rate, the clock's is the
completion tokens over the time from the first delta to the last, when that is at least 250 ms
(`speed::CLOCK_DECODE_MIN`, PIN 2026-12-12: under it the first piece's own latency is most of the span, and a rate from
it is not a measurement); `usage` must have given the count. The timing of a request is one value built as the stream
goes (`Timing`: sent, then first, then last) and consumed once when the engine call returns, so no flag holds its state.
A rate over fewer than `DECODE_FLOOR` (32) completion tokens or `PROMPT_FLOOR` (100) computed prompt tokens is a sample
(PIN 2026-12-12): the end-of-turn line leaves it out and `/stats` and `--json` keep the value and mark it, so a
short tool call does not print a rate that only says it was short; the floor is applied to the figure as shown, so a run's
total is judged on its sum. A run's figures are `Totals`: tokens over the sum of the time (never a mean of rates), the first request's wait, and the
sources add up to `Clock` if any part was. The numbers are the `assistant` entry's optional `speed` field; a line
without it reads as before and one with it is refused by an older build by name (`unknown_field`, the rule §3 gives
every added field: a picture's `image` was the first), so `/stats` after a reopen has them and no older reader reads
them wrong.

**HTTP and TLS** (R35): `reqwest` 0.13 with `rustls-no-provider`, given a `rustls::ClientConfig` built with `ring`'s
provider passed explicitly (no process-wide default: R18) and `rustls-platform-verifier`, through
`ClientBuilder::tls_backend_preconfigured` (`reqwest-0.13.5/src/async_impl/client.rs:2209` [u]). No `aws-lc-rs` (its
licence is [u]), no `webpki-roots` (CDLA-Permissive-2.0). `deny.toml`'s graph names the shipped targets, which leaves
out the wasm32-only `webpki-root-certs` under the platform verifier; the licence list stays as it is.

### 4.2 EngineId and facts (D3)

The `OpenAi` adapter is the baseline for any server: the served model is the configured name, else the one id `GET
/v1/models` lists (several, none configured: `ConfigError::ModelAmbiguous`); backend and fingerprint come from the
engine profile, else `unknown`. A server whose model list is missing or is not a list (a hosted API with no `/v1/models`)
is the same baseline engine for the model the person named: the name given, `unknown` where nothing is declared, and the
adapter says why the list is missing (`OpenAi::unlisted`) so a host can say what it could not learn; with no model named
it is refused (`http_404` or `not_openai`, with `--model NAME` as the step). A server that did not answer is refused
either way. A server profile reads more where the server declares it, never from the URL.
**bloomery**: served model `/props` `model_alias`; fingerprint the SHA-256 of `engine.model` (format, arch, quant,
bytes, files) and `chat_template` (`crates/serve/src/api.rs:2909-2932`, `:3037-3050`), never `engine.args` or
`engine.server_pid`, which change each launch (`:2993-3017`); backend from the profile, since CUDA and Metal answer one
`build_info` (`:2931`, ask 1). **llama-server**: served model and fingerprint from `/props` `model_path` and
`chat_template` [u]. A fact is `Fact<T> { value, source }`, `source` one of `Declared(route)`, `Probed { requests,
server_version }`, `Configured`, `Default`. The facts built are configured ones (`HarnessConfig::facts`, the CLI's
`--reuse` and `--exclusive`). The store can keep a fact file per EngineId, shared by every session, and a session reads
it; `tongs doctor --save` writes the reuse rule and the prompt rate it measured (source `Probed`) and, when `/props` declares
`reasoning_budget` as `request`, the thinking budget the engine takes (source `Declared("/props")`, a key `budget` of the file
that older files lack, as `prefill` was added), and no other command writes one. A session journals a
`fact` copy of each fact it uses, and a fact probed under another server version is to be probed again. The fact files
are `<root>/facts/<SHA-256 of the id>.json`, each written under a temporary name of its own (the writer's pid and token,
and a counter the file system settles with `create_new`, so two overlapping writes of one engine never share one),
synced and renamed over it. A write that fails removes its temporary file. One that dies leaves it, and the next write
that ends with none in flight deletes it: every write holds a shared lock on `<root>/facts.lock` for its temporary
file's life, and the sweep deletes only under the exclusive one, which the operating system takes back from a dead
process, so staleness needs no clock and no pid. Facts belong to an engine and not to a session, so a session's lock
decides nothing about them.

| capability | values | declared by bloomery today? |
|---|---|---|
| `ctx` | tokens | yes: `/props` `n_ctx` |
| `slots` | count; K/V shared between slots; slots take turns | count yes (`total_slots`); sharing and turns no (`docs/support.md` notes 53, 64) |
| `tools` | native (parallel or not), none | yes: `chat_template_caps.supports_tools`, `supports_parallel_tool_calls` |
| `schema` | the JSON-schema subset served, none | no; every generative seat serves it (`docs/serving.md:1820-1821`) |
| `scores` | enum scores yes or no | no |
| `reuse`, `echo` | a `ReuseModel`; how an answer sent back renders (§4.3) | no (ask 3) |
| `tenancy` | `Exclusive` (tongs is the only client) or `Shared`, the default | never: the host knows |
| `named`, `files` | fork (item and whole forms, from a parent); save and load, restored whole or by prefix | no; a 501 `cache_unsupported` tells; `prefix_reuse` is only in a load's answer (`docs/serving.md:853-856`) |
| `budget` | limit, used and pinned bytes | yes: `GET /cache` `ram` |
| `render_probe` | `/apply-template` with `return_prompt_ids` | yes (`docs/serving.md:1605-1608`) |

**Sight.** Whether an engine takes images is decided once, when a session starts or opens on it, from two inputs: the
`vision` key of the engine in the config file (optional) and what the server declares (`/props` `modalities.vision`, which
bloomery and llama-server serve). The truth table is one total match (`Sight::decide`): a configured `false` is blind;
a server that declares `false` is blind even when the file says `true` (the server knows); a declaration of `true`, or a
configured `true` when nothing is declared, sees; neither is *unknown*, which sends no image and says how to set the key.
`read` of an image file (`png`, `jpeg`) shows it to an engine that sees; to one that does not it answers `cannot_see`
with the file's name, format, size in pixels and bytes, and where the verdict came from. The list of tools and the
description of `read` do not change with the sight: they are part of the prefix. An engine believed to see that refuses a
request that carries images fails the run `image_refused`, with the server's message as it came, only when the server's
words say it takes no image input, on a 400 or a 500 (the phrases of the servers whose text was read, `engine/image_words.rs`,
each with its source and the status the server answers it with: bloomery 400, llama-server 500, measured on build 12774 on
2026-12-11); any other 400 keeps its own class and text, and one hint follows it on the same line, or on a line of its own
when the server's message has a newline (`if this engine takes no images, set vision = false`); a 500 of other words is the
engine's failure with no hint. In both the person sets `vision = false` and branches before the call that made the pictures. The context meter counts an image only as the engine
does: the status line says `+N images (counted by the engine)` until a reply reports a count, and the chat compacts on its
own at 20 images on the path (the bound Anthropic documents for a request; a design value, not measured here) by the same
policy that reads the prompt's share.

Whether a credential may use the cache routes is not a fact of the EngineId: bloomery asks for `admin` scope, or no key
and a loopback peer (`docs/serving.md:706`, `:957-962`). A 401 or 403 there stops the cache routes for that Locator.

### 4.3 The series rule, the floor and the verdict (D2)

```rust
pub enum ReuseModel {
    LiveAppend { slack: Tokens },           // the slot keeps its last sequence; `slack` (≥ 1) tokens re-read at least
    Checkpoints { grid: Grid },             // reuse stops at a checkpoint: `MessageStarts`, `Doubling { first }`
    Whole,                                  // all or nothing: only a request holding the whole held sequence reuses it
    Granular { min: Tokens, step: Tokens }, // a hosted cache: nothing under `min`, then whole steps
}
pub struct Echo { pub short_by: Tokens, pub past_reasoning: PastReasoning } // `PastReasoning::{Rendered, Dropped}`
pub enum Tenancy { Exclusive, Shared }
pub enum Verdict { Met { floor: Tokens, cached: Tokens }, Missed { floor: Tokens, cached: Tokens },
                   Displaced { floor: Tokens, cached: Tokens, why: String }, Unknown { floor: Tokens, cached: Tokens },
                   NoFloor, NotReported }
```

**The series rule.** Within a series each request's list extends the previous request's list plus its answer, the
answer as the server sent it (text, reasoning and every argument string byte-equal); after an off-path answer
(`partial`, `refused`) the next list repeats the previous one (`resume_run`) or extends it: after a stopped answer the
next `prompt` extends it with the text that arrived, as an assistant message, and the person's note (§3.4, the `cut`
entry); after any other off-path answer it extends it with the new user text alone. One named exception: where the previous list
ended in a user message and user content follows with no answer between, the merged last message extends the earlier
one (§3.4). A break starts a new series: a `header` whose `why` is `compaction`, `tools`, `system`, `settings` or
`wire`. Nothing else may change a sent prefix. Moving to another engine is not a break (the bytes stay); floors use
only requests the same EngineId answered.

**The floor** is computed when request N's counts arrive (P: its prompt tokens). A constant slack is not enough: one
seat reused 2,239 of a 2,242-token sequence when a request diverged 3 tokens before its end, and 0 when it diverged 36
to 1,428 tokens before [r: a run record that is not public]; a template that drops past runs' reasoning re-renders a
whole run [u].

1. **What the slot holds.** L is the last request this session sent to N's EngineId; the slot holds L's prompt and
   answer. A state only a host cache holds can be evicted, so it backs no floor; a cache that does better shows as
   `cached` above the floor.
2. **The shared estimate c.** Among L and the earlier requests to that EngineId, take those whose list is a
   whole-message prefix both of N's list and of L's list plus L's answer (a digest comparison each, §3.2). Under
   `PastReasoning::Dropped`, a request whose list holds an assistant message with reasoning after its last user message
   qualifies only if N adds no user message after that point. c is the largest qualifying `prompt − echo.short_by`; a
   qualifying request that reported no counts (a cancelled or cut one) counts as P when its digest equals N's.
3. **The model.** `LiveAppend { slack }`: min(c, P − slack); an exact repeat re-reads its last token on both servers
   (bloomery `common.min(req.len() - 1)`, `crates/serve/src/genloop.rs:1711`; llama-server `n_past--` [r: the review,
   `tools/server/server-context.cpp:4301-4302`]). `Checkpoints { MessageStarts }`: min(c, P − 1). `Checkpoints {
   Doubling { first } }`: the largest first·2ⁱ ≤ min(c, P − 1), else 0 (bloomery's host cache restores at 512 × 2ⁱ,
   `docs/serving.md:379-381`). `Whole`: c when the qualifying request is L, `short_by` is 0 and N's list holds L's
   answer, else 0. `Granular { min, step }`: 0 below `min`, else `min + step·⌊(min(c, P) − min) ÷ step⌋` (a hosted
   API documents 1,024 and 128 [u]).

**The verdict.** With no counts it is `NotReported`; with no `reuse` fact or no qualifying request (step 2),
`NoFloor`. Otherwise cached ≥ floor is `Met`. Below it: `Displaced` when the engine named a cause (`cache_refused`,
`crates/serve/src/genloop.rs:254-257`); else `Unknown` under `Tenancy::Shared`; else `Missed`, which the host shows
with both numbers and (designed, not built: it needs a probe that runs again by itself; `tongs doctor --save` measures on request) a `fact` entry marks suspect until the next probe;
tongs never retries it away. M0's live
runs have no `reuse` fact, so every line is `no_floor`: tongs predicts nothing it cannot back.

## 5. Cache policy (M3; D4)

Not built. `Engine::states()`, the pins and the `cache` entries below are the design: `crates/tongs-core/src/cache.rs`
is an empty module and no adapter calls a cache route.

### 5.1 Inputs and arithmetic

A turn's wall is the engine's prefill of the re-read tokens and its decode; tongs's own time sits in its shadow (§12),
so the one lever is re-read tokens, and the policy spends memory only where the engine would not avoid a re-read.

- **Budget** B: `GET /cache` `ram` (limit, pinned and used bytes), read before each pin; its defaults are
  `docs/serving.md:375-376` (CUDA) and `:424-425` (Metal). A pin that does not fit is a 413 `cache_over_budget` and
  evicts no pinned state (`:723-725`).
- **State size** s(n) = a + b·n, fitted per EngineId from two forks' `tokens` and `bytes` (`:711-714`). Inkling 2 Mini
  on Metal: 171,442,276 + 32,768·n bytes [d: `docs/serving.md:452-456`, from the layout, not measured], 0.401–0.532 GB
  at 7–11k tokens [d] against the owner's measured 0.40–0.52 GB [r: the owner's review]. V4.1 Flash on CUDA: 173 MB
  at 50k in a default budget of about 541 MB [r: the owner's review; not in the engine's docs].
- **So "one branch, one named state" fails** (V4.1 holds 3 states of 50k and nothing else [d]), and **pins leave room**
  for the live conversation's next state, or the turn after it re-reads: room = B − P_other − s(n_live) − margin; V4.1
  at n_live 50k has about 368 MB, two more states of 50k [d].
- **A pin's value is the re-read it avoids**: on an M5, cold prefill 17.8 s at 8k and 77.7 s at 32k, restore 46–66 ms
  and 129–198 ms [r: a run record that is not public]; one use pays [d].
- **Where the engine's own cache holds the prefix, a pin buys a guarantee, not speed**: in bloomery's bulk reading an
  item's engine time had a median of 32 ms with its slot holding the cache's end, 83 ms after a 29 ms restore of a 305
  MB state, 66 ms sent whole to a server whose prompt cache held the prefix (Qwen4-35B-A3B, one RTX 5090; "no lease, so
  a side reading and not a result" [m: `docs/serving.md:803-809`]). It matters where that reuse does not reach: a
  prefix under 4,096 tokens on the Qwen3.8 card (`:381-382`), a seat with no checkpoint grid, an eviction.

### 5.2 The policy

- **Tier 0, every engine, the default: pin nothing.** The series rule (§4.3) lets the engine's own reuse serve appends.
  **Pin**, in this order, while it fits the room: (1) a running job's base, for the job's life; (2) a new series root
  after a compaction, in a session that stays open. Never a pin a turn or a pin a branch. **Evict** tongs's own pins,
  least recently used first, when a higher tier needs the room; a job's base only when the job ends; never another's.
- **Refused**: 413, 501 `cache_unsupported`, 404, 409, 410; 401 and 403 (the credential's scope, §4.2); 503
  `cache_unavailable` keeps the cache and sends `Retry-After` (`docs/serving.md:748`, `:777`), which tongs waits once.
  Each refusal is a `cache` entry and a `fast_path_refused` event, and the action runs on the plain path.
- **Spill** the head of a session once, when it has been idle 60 s or closes [design values], if the engine has files
  and the head holds at least 2,048 tokens (a re-read below that costs under about 4.5 s at the M5's 8,192 ÷ 17.8 ≈ 460
  tokens/s [d]), and only when the head moved. One file per (session, EngineId): a later spill writes a new file and
  deletes the old once the new one is listed. It holds the slot's sequence (`docs/serving.md:905-906`) when the last
  answer renders back to the tokens the model wrote (`echo.short_by` 0), else a fork from the slot's prompt end
  (`from: {"slot": i}`, `:656-658`), so a resume re-reads only the last answer (one slot only today: ask 4).
- **Names**, inside bloomery's rule (1–128 bytes, a plain file name, not spelled like an id such as `p3`,
  `docs/serving.md:573-587`): a pin `tg-<session, 8 hex>-<prefix digest, 12 hex>`, a spill file
  `tg-<session, 8 hex>-<EngineId digest, 8 hex>-<n>`. **Sweep:** at `open_session` and at close, tongs unpins the
  `tg-<this session>-` names its journal does not hold and deletes such files; at `Harness::new`, those of sessions in
  its store whose lock is free. A name of a session not in its store is never touched.

### 5.3 The `States` seat

`Engine::states()` (M3, §4.1) returns it; each method is one route of `docs/serving.md` §6 and fails with §4.1's
`EngineError`: `budget` (`GET /cache`), `pin` (`POST /cache/fork`), `unpin` (`POST /cache/clear`), `spill`
(`POST /cache/save`), `restore` (`POST /cache/load`), `files` (`GET /cache/files`) and `delete_files`
(`POST /cache/files/delete`; the file routes at `:439-440`). **Cancel safety**, every method: dropped, the call may
still complete on the engine; tongs writes the `cache` entry only after the answer, so a state a dropped call made is
an orphan the next sweep removes, its name saying which session made it.

### 5.4 The cache key and the release

A server that declares `cache_release` at `/props` (`Declaration::releases_cache`, read at start, never probed) is told
which requests are one session's, and when the session is done with, so it can drop that session's states and slot
early. `CacheKey::of(session, root)` derives the key from the session's random ids (its id and its first entry's): it is
in no journal, so an older tongs reads the session, a reopen and every branch send the same key, and an old session has
one. The turn writes it only when `Engine::releases_cache()` holds for the engine of that request (a `/model` move to
another server drops it); like `extra_body` it is set only when needed and in no digest (§3.4), so no `PREFIX_MOVES`
entry. `Session::release_cache(within)` holds the session's door, so it is `Busy` during a turn and never cuts one; the
host calls it after the session has ended: `tongs run` always, `tongs chat` when the engine's entry says
`cache_release = "end"`. It waits within its bound and is not retried; the server's own rules are the fallback.

## 6. The loop

### 6.1 The run API (M0 unless marked)

```rust
impl Harness {
    pub fn new(cfg: HarnessConfig) -> Result<Self, ConfigError>;
    /// Cancel safety: dropped, nothing carries the session's name; a temporary directory is swept by the next `new`.
    pub async fn new_session(&self, spec: SessionSpec) -> Result<Session, SessionError>;
    /// Takes the lock (`SessionError::Locked { holder }` when another client has it, with its pid when the lock file
    /// names one, `SessionError::HeldHere` when this process does, §3.5), reads and repairs (§3.3). Cancel safety:
    /// the repair is idempotent.
    pub async fn open_session(&self, id: &SessionId) -> Result<Session, SessionError>;
    pub async fn view_session(&self, id: &SessionId) -> Result<TreeView, SessionError>;  // M1: no lock, no write
}
/// A cloneable handle (R9). Calls are serialised inside; a call while a run is on is `Busy`, never queued.
impl Session {
    pub fn events(&self) -> EventStream;  // bounded; a slow reader gets `Lagged { dropped }`, the journal no gap
    /// Appends `input` (merged into a user message at the path's end, §3.4) and runs. Cancel safety: §6.2.
    pub async fn prompt(&self, input: UserInput, cancel: CancellationToken) -> Result<RunEnd, RunError>;
    /// Runs on from a path that ends in a `user` or `tool` entry; any other end is `RunError::NothingToResume`.
    pub async fn resume_run(&self, cancel: CancellationToken) -> Result<RunEnd, RunError>;
    pub async fn branch(&self, at: EntryId, name: HeadName) -> Result<(), SessionError>;               // M1
    pub async fn switch(&self, head: &HeadName) -> Result<(), SessionError>;                           // M1
    pub async fn compact(&self, cancel: CancellationToken) -> Result<CompactionReport, RunError>;      // M2b
    pub async fn run_job(&self, job: JobSpec, cancel: CancellationToken) -> Result<JobReport, JobError>; // not built
    pub async fn tree(&self) -> Result<TreeView, SessionError>;                                        // M1 (hydrates shed entries on demand)
    pub async fn cache_view(&self) -> Result<CacheView, EngineError>;                                  // M3, not built
}
```

- `HarnessConfig`: the `Store`, `Clock` and `Ids` seats, the engines, configured facts, tenancy, limits, and (M2a) the
  tools and the `Approver`. `SessionSpec`: system text, render settings, tool names, the EngineId, the wire profile and
  (M2a) the granted roots. Neither reads the environment (R18).
- `RunEnd { stop }` with `Stop::{EndTurn, Length, TurnLimit, SlipLimit, RepeatLimit, Cancelled}`;
  `RunError::{Engine, Store, Busy, NothingToResume, ContextFull, ContextNotSent, Unreadable, ApprovalTransport}`;
  `SessionError::{Store, Locked, Busy, NotABranchPoint, UnknownHead}`.
- `branch(at)` takes a path entry where the conversation stands whole: a `header`, a `user`, an `assistant` without
  calls, or the `tool` entry answering its turn's last call; any other is `SessionError::NotABranchPoint { kind }`. A
  head has its name and no other id.

### 6.2 States, cancellation and drop

```
Ready → Rendering → Waiting → Streaming → Deciding ─→ Ready                                (an answer without calls)
                                              └→ (Planning → Approving → Running) a call → Rendering (the next turn)
```

A run goes from one input to `Ended(stop)` or `Failed(error)`. Its limits: 500 model turns (the
default of `Limits::turns`, a `PIN` of 2026-12-16; it was 100 before, and 24 before that. On the public Harness
Leaderboard's Terminal-Bench 2.1 rows for Qwen4-35B-A3B, 21 harnesses and 5,481 scored attempts, 221 attempts (4.0 %)
made more than 100 model calls and 127 of those passed; 11 (0.2 %) made more than 200 and 6 passed; 4 made more than
300 and 3 passed; 3 made more than 500; the most was 604 [r: Harness Leaderboard, harness-hub/traj-analyser,
2026-12-16: its `scored` view, column `n_calls`]. In a run of ours 2 of 66 trials stopped at the bound of 100 with 42 %
and 72 % of the task's time limit left [m: our run, 2026-12-16]. So 100 cut work that other harnesses finish, and 500
still stops a runaway loop while it cuts about 0.05 % of such attempts [d]); 2 slips (turns in a row with no usable call where one was due); after 2 identical results of one
identical call in a row the call is not run again, the model is told once, and the next identical call ends the run.
**The last turn.** When the turn at the limit still called tools, those calls run as they always did, then the loop
writes the `limit` note (§7.6) and makes one more request, of the same shape and with the same tool list. A call in that
answer gets the named refusal `turn_limit` and does not run; the run ends with the limit's own stop, and the answer's
text is the run's last message. The extra request counts as a turn (a run that reached the limit shows N + 1).
**The time limit** (2026-12-13). A run the host gave a time limit ([`Session::set_deadline`], which `tongs run PROMPT` calls
with `--timeout` or the file's `timeout`, counted from the clock seat; the run is stopped at a monotonic instant counted from the same start, which is the authority, so a laptop's sleep or a stepped clock changes what the notes say and how long a 429 is asked again past the 15th retry (§6.3), and never when the run is stopped) tells the model in two ways.
**The time left on tool results** (2026-12-17): the last tool result of each turn's calls ends with one more line,
`[tongs: {N minutes} left of this run's {M minutes}]`, with the spans the notes use (§7.6). The run adds it to the
result's text as it writes the result to the journal, from the clock seat's reading then: to an output, to a named
error (a refusal is read as a result is) or to a rejection's reason, after whatever the tool itself cut or marked, so
the tool's output cap never cuts it; one a turn, not one a call, and none in a turn without a call. It goes on the last
result of the turn that has text. That is the last call's, or a rejection before it: a call a person or a rule rejected
leaves the rest of its turn `not_run`, and the run goes on to a request that must read the time, so the rejection
carries the line (one state, `Stamp`, owed from the turn's first call and settled by the result that takes it).
`cancelled`, `not_run` and `interrupted` have no text and take none; a turn that ends on one of them without a
rejection ends the run (a cancel, the repeat limit, a failure). The line is part of the result's text from then
on: the journal holds it, an export and an ATIF trajectory show it, a reopened session sends it as it was written and
never computes it again, and nothing earlier changes, so the prefix holds. A reopened chat draws its rows from the
result with the line taken off (`run::without_time_left`, which knows the one form written here, as a last line), so
a row's reason and a filter's bytes are the live ones; a result that ended in a newline reads one byte shorter there,
since the line took the newline's place. The repeat guard and the hooks read the
result before the line is added, so two identical results stay identical, and a `call_finished` event's `bytes` and
preview are the tool's own. A result that shows an image has the line in its text, which is the tool message, and the
image follows in the user message after the turn's results as it did (§3.4). A result written after the limit's end says
`0 seconds left` (the host stops the run and the core cancels nothing, so there can be one). A request sent again after
a refusal is the same bytes, so its last line is the time before the waits; the next result has the time after them. A
run without a limit adds nothing. Why: a
model does not keep a clock from one reading. Told only a span, it made up the time used, too high, in 13 of 25 long
runs ("about 55 minutes have elapsed" at 815 s of 2,380 s; "I've used ~13 min" at 127 s of 880 s) [m: trial journals,
tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16]. Given the end as a clock time and the command that
reads the clock, more runs called `date` (2 of 75 → 35 of 74) and no fewer stated a time wrong by more than twice (4 of
75 → 8 of 74), now by reading the clock once and making up the time after ("Time: ~21:12. ~15 minutes left" at 20:37
with 51 minutes left); a note at half of the limit stopped 2 of the 9 long runs that got it, unsolved, right after it
[m: journals of 3 batch pairs, tongs fb595149 against ca39ef30, 2026-12-17]. So the time left is put where the model
reads next, and the half note is gone.
**The notes** are two and no more, `deadline` notes (§7.6): the limit and the UTC time of day it ends at as the run
writes its input, with the rule to go by the line on the results; and once, at a turn boundary before a fresh request
(never before the retry of an unreadable answer, the re-ask of an empty one or the last turn's request), when a quarter
or less of the time is left. One boundary writes one note at most. The first note is true for where the run stands when
it is written (a host may set the limit and prompt later): with a quarter or less left it states what is left and the
short note's rule in one note, and `Told` moves to `Short`, so the short note is not sent after it. The short note
states the time left and a rule for it and does not say to finish: its earlier words ("Finish with what works now")
stopped a run with 13 minutes left that had worked out itself that 8 would do [m: trial journals, tongs fb595149,
2026-12-16]. The notes are appended and no earlier message is edited, so the prefix holds. The
state is one enum owned by the session handle (`Timing`: no limit, or the `Deadline` and `Told` = `Nothing`, `Start`,
`Short`), moved only forward by one function from the state and the clock seat's reading, so a test on the fixed
clock moves it by pacing a step. It is not journaled: a session another process opens again has no limit until the host sets
one, and is told each limit it is given, because a limit is the run's own, counted from its own start, and the earlier
run's note on the path speaks of another clock; the limit is one clock for the handle, so a second run on the same handle under the same limit is not told the start
again, is told the short note when its time comes, once, and has the time left on its results as every run under the limit has. The host stops the run at the same `Deadline` (`tongs run` reads the time left from it each time it waits, on the
clock the harness runs on), so the notes, the line on the results and the stop come from one instant; the core cancels nothing. A run that starts with its time already short is told so in its
one first note, and no note after. A compaction can summarize the start's note away, and the short note
and the line on a result are written whole for that. Journal format v1 and the wire profile do not change: a build that predates the kind reads
the line as damaged (`malformed`: `NoteKind` is closed), as for `message` and `length`, and a session with no limit
writes none.

**An answer that held nothing** (finish `stop`, no text beyond blank space, no call: a model that reasoned and then ended
its turn) is written as an off-path `empty` entry, never on the path, so no later request carries it or its reasoning
(a long thought is the exception, below).
The run then asks once more in the same turn: it writes an `empty` note (§7.6), which joins the user message before it,
or is a user message of its own after a tool result, and sends the path as it was with that note after it; no
`tool_choice` is forced. The re-ask is a request of the run and counts as a turn toward the limit, so a run with no turn
left writes no note and ends. A second empty answer in the turn, the answer to the re-ask, ends the run (`tongs run`
exits 79 and says it was asked again); a readable answer to the re-ask clears it, so a later empty answer of the run is
asked again once too. The retry of an unreadable call (§6.3) and the last turn are never asked again.
**A long thought that ended with nothing** (2026-12-17) is work, so it is kept. When the empty answer holds 16 KiB of
reasoning or more (`LONG_THOUGHT`) and the run may ask again, it is written as an `assistant` entry, as an answer cut by
`length` is (§6.3): the next request is the path as it was, the thought as an assistant message (`content` empty, the
whole of it in `reasoning_content`), then the same `empty` note. It stays on the path, so every later request and a
resumed session have it, and the cache prefix only grows. Why: a hosted endpoint ends some thoughts in mid-sentence
with `stop` (nothing in the answer tells such an end from the model's own), and a model asked again without its thought
began it anew and was cut again. Replayed, the re-ask was readable 7 of 16 times without the thought (median 28,491
tokens, 190 s) and 18 of 19 with it (168 tokens, 3 s; one of the 19 sent it under the key `reasoning`). With the whole
thought inside the note it was 12 of 15, and with only the thought's end there 2 of 9 `[m: 77 replayed requests from 8
cut turns of 4 tasks, hosted Qwen4-35B-A3B, one provider, effort high, 2026-12-17]`. The rounds were not equal: the
first tried every way on two of the turns, and the way that won it was run more in the second. So nothing is cut from
the thought: it is sent whole, or not at all. It is not kept, and the empty answer is treated as any other, when the
session's wire profile sends no reasoning back (`reasoning: drop`), or when the window is known and the request, the
thought and `COUNT_MARGIN` do not fit in it. The host says the window (`Session::set_window`), apart from whether a run
may compact, so it bounds the thought with `compact_at: off` and after a compaction that failed; a count the server does
not report is taken from the bytes, at 2 bytes a token. With no window known the thought is kept. While each answer is
such a thought the run asks again up to 2 times in a row (`THOUGHT_REASKS`), each a turn toward the limit and each with
the thoughts before it; a readable answer sets the count back, and an empty answer with no long thought after a re-ask
ends the run. The answer that ends the run is an `empty` entry.
**A cut thought the window has no room for** (2026-12-27) is the same case with finish `length`: no text, no call, a
known window, and the request, the thought and `COUNT_MARGIN` over it. Sent back, it is refused as too long, and nothing
can be compacted, since the path ends on an answer with no call. So it is an `empty` entry off the path, the note is a
`length` note that asks for a brief thought (§7.6), and the run asks once more; a second in a row ends it as
`Stop::Length`. With no window known, `reasoning: drop` or `Limits::cuts` 0 the answer is any other cut one (§6.3).
Seen in 2 of 87 runs, thoughts of 97,203 and 192,862 tokens in a window of 262,144 `[m: journals, local Qwen4-35B-A3B,
effort high, 2026-12-27]`; whether the model then answers is not measured `[u]`.
`turn_ended` says `empty:asked` for a kept thought too.
The entry kinds and the wire function do not change, and an older build reads such a journal. A server whose chat
template leaves out the reasoning of an earlier assistant message reads the re-ask as one without the thought, so it
gains nothing and may spend one request more than before `[u]`. A process that dies between the thought and its note
leaves the thought last on the path: there is nothing to resume, and the next prompt goes on after it.
In M0 no tool is registered: a call gets a `tool` entry with the named error
`unknown_tool`, a slip.
**The re-ask and the inbox** (§7.8). The re-ask is a request of the turn, not a turn boundary, so it reads no inbox: what
arrives while the empty answer is given is not in it, and is not lost, since the position is the journal's. It is
delivered at the next boundary (after the results of the calls the re-ask's answer made), or at the look an answer that
made no call gets before the run ends; the request that carries it is a fresh one, so its own empty answer is asked
again once too. A message already written when the answer comes back empty is before the `empty` note, in the order
the notes were written, in the one user message the re-ask sends. A run that ends on a second empty answer, or on one it
may not ask again, takes no look at the inbox: the message stays in the file past the journal's position and the next
run's first boundary delivers it.

**Calls with an effect are written ahead** (D13): the `assistant` entry is synced, then for each effectful call a
`started` entry (synced), the run, its `tool` entry (synced). A call whose plan has only `Read` effects runs without
`started`; a repair calls it `not_run` whatever it did, which changes nothing outside the journal. A turn's calls run
one at a time, in order. **Cancellation is by token**; a dropped future is the other, stated case. A test drives each
row both ways and reads what the next open sees (R17).

| state | the token fires | the future is dropped | the next open or call adds |
|---|---|---|---|
| Rendering | the run ends `Cancelled`; nothing was sent | nothing written | nothing |
| Waiting, Streaming | `Cancelled { partial }`: a `partial` entry, synced; the head stays | the connection closes; nothing written | nothing; `resume_run` sends the list again (an exact repeat, §4.3); the next `prompt` first writes a `cut` entry that carries the text that arrived (§3.1) |
| Deciding | the answer's entry is written; its calls get `tool: cancelled`; synced | the answer's line may be whole, torn or absent | a torn line is cut; its calls get `not_run` |
| Approving | the call and every later one of its turn get `tool: cancelled` | the approval is withdrawn; a late answer is ignored | `not_run` for each unanswered call |
| Running | the tool gets the token; its result or `cancelled` is its `tool` entry; later calls `cancelled` | the tool's future is dropped; a child process group dies with its guard's `Drop` | `interrupted` for the started call; `not_run` for later ones |
| Summarizing (a run's own compaction, §8) | the run ends `Cancelled`; nothing is written, the path ends in the open round's results | the connection closes; nothing written | nothing; `resume_run` sends the next request of the loop |

### 6.3 Errors and retries

In M0 every failure ends the run with its named error; retries come in M2a. A server profile's error classifier reads
each row from the fields named; the baseline classifier knows every row but the last.

| failure | read from | what tongs does | from |
|---|---|---|---|
| `Http` 429, 502, 503, 504, 520 to 524, 529 or 530 before any stream; `Connect` after an earlier request of the run was answered | status, `Retry-After` | a request-rate 429 is retried up to 15 times: after 1, 2, 4, 8 and 16 s, then a fixed 30 s step for 10 more (331 s in all, spread ±20 % each; past the fifth retry a `Retry-After` under 30 s waits the 30 s, so the ten always cover 300 s, and the compaction summary request keeps the five); under a time limit (§6.2) the 30 s step goes on past the 15th while the wait and one step more fit in the time left, and the event's `of` is then the retries made and the steps that still fit (one request met 16 refusals over 324 s and its unattended run ended with 697 s of its limit left and nothing delivered [m: run events of one attempt, tongs 4174c548, hosted Qwen4-35B-A3B, Terminal-Bench, 2026-12-17]; the step kept back is for the answer: from the request to its first tool call or the next request took 30 s or less in 96.5 % of 6,738 [m: run events of that batch, 87 tasks x 3]); the fit is judged by the wall clock, so a laptop's sleep can end these retries early; a 429 that names a spent quota in words tongs does not know counts as a request-rate one, so under a limit it costs one request every 30 s until the limit is near; a spent quota or balance (code `1309`, `1113`, `1314` or `insufficient_quota`) is not retried and ends `quota_spent` at once (exit 69), saying to renew or top up; a z.ai usage limit that resets at a time its message names (`1308`, `1310`, `1316` to `1321`) ends the same way, saying to run again after the time the server names, also under a time limit longer than the reset, where the 30 s step used to go on: the documented windows are 5 hours to a month, the window of `1308` is a placeholder [u], and the reset time has no documented format, so it is not read (https://docs.z.ai/api-reference/api-code, read 2026-12-19); the rest are retried up to 5 times after 1, 2, 4, 8 and 16 s (each moved up to ±20 % by the run's jitter seat), or after `Retry-After` (seconds or a date; waited as written, not spread) when it is at most 60 s; one over 60 s is not waited and the run ends naming how long the server asked [design values, 2026-12-12]; each wait a `retry` event; the retried request is byte for byte the first and no attempt is journaled; retries exhausted: `rate_limited` (429 request-rate, 529) or `engine_unavailable` (the rest), exit 75, the server's message quoted; 520 to 524 and 530 are what a Cloudflare proxy in front of a service answers when the service behind it failed, and 520 ended 3 of 59 unattended runs at one refusal each before they were on the list [m: run events, tongs 0.1.9, DeepSeek-V4.1-Flash on OpenRouter, DeepSWE tasks, 2026-12-26]; the `--timeout` counts the waits and a signal or `esc` ends one at once | M2a |
| `Connect` with no earlier request of the run answered | — | the run fails at once (`connect`, exit 69): a server that was never there is not waited for | M2a |
| `StreamError` that names a load the server is under: `code` 429, 502, 503, 504, 520 to 524, 529, 530 or 1305, or `type` `rate_limit_error` or `overloaded_error`; a stream that said nothing for the idle limit after its first delta (`StreamStalled`); a body that ended before a finish (`StreamCut`, since 2026-12-31: a cut ended the run before, though a silent stream was asked again; a finish with no `[DONE]` after it still ends the run, and so does any cut in `--script` and `-p`, which measure the server: `Retries::cut_streams`) | `error.type`, `code`; the gap between deltas | the same five retries and waits (1, 2, 4, 8 and 16 s) as the first row's first five: the request is sent again as it was and the attempt that failed leaves no entry; the text it streamed is dropped from the result and the retry event says so (a consumer clears what it showed; the chat cannot take back rows it has written, so it writes `the answer broke off here and starts again` under them); a call runs only from a journaled answer (§6.2), so a request sent again never runs a call again: the boundary is the request, and a stream that failed has no call in flight to repeat; retries exhausted: `engine_unavailable` (exit 75), the last attempt's `partial` entry journaled (`ended`: the error, `stalled` or `cut`); the codes are an allow-list [u]: an error that names neither ends the run as the `StreamError` row below says | M2a |
| the idle limit | the clock between reads of the stream's body, from the first delta of an attempt on | `idle_timeout` (default 300 s, `--idle-timeout SECONDS` for `tongs run PROMPT`; named default in `STREAM_IDLE` [u]) bounds how long a stream that began may say nothing: any bytes the transport reads after the first delta (a comment, a keep-alive line, an empty delta, a usage chunk) are the connection speaking and count the limit again, so a server that keeps a long call alive is not cut, and the limit means "the connection said nothing", not "no visible text"; the attempt is then stopped, its partial kept, and the request retried as the row above; the wait before the first delta is not under it (the first-token row below and the transport's own limits); a server that sends its response head or a role chunk and then nothing stays unbounded here until `--timeout` or a signal, open in this release because with no delta yet it cannot be told from a cold prompt still being read (the first-token limit exists only for an engine whose prompt rate is recorded) | M2a |
| `StreamError` that names nothing above | `error.type`, `code`, `message` as sent | a `partial` entry; the run fails naming them; the host may `resume_run` (an exact repeat, a prefix hit), and at the command line the line says to go on with `tongs run -c PROMPT` or `tongs chat -c`, or `--session ID` for another session | M0 |
| `FirstTokenTimeout` | — | the limit is 30 s + the predicted re-read ÷ the slowest prefill rate recorded for the EngineId [design values], the re-read times 4 for a rate that `tongs doctor --save` measured on one short prompt [u]; any fixed limit under 78 s fails a cold 32k prompt on an M5 (77.7 s [r]); with no rate recorded the run sets no limit and the transport's ceiling (600 s to the first body byte [design value]) stands, the wait shown and cancellable | M2a |
| context full: `Http` 400, `type` `exceed_context_size_error` (`docs/serving.md:1507`) | `type` | predicted and compacted first; refused anyway, one more compaction, then `ContextFull` | M2b (M0: `ContextFull`) |
| a named cache refused | `type` | §5.2 | M3 |
| the model's call cannot be parsed: a 500 or an in-stream error, `type` `server_error`, message starting `tool-call markup:` (`crates/serve/src/api.rs:6049-6056`, streamed `:6371-6374`) | `type` and the message's first words: bloomery gives it no code of its own (ask 8) | a `refused` entry; one retry with `tool_choice: "required"` when every tool is constrainable (§7.2), else with one context note; a second failure ends the run `Unreadable` | M2a |
| the model ends its turn with `stop`, no text and no call (`Answer::held_nothing`: reasoning does not count; an answer cut by `length`, or one with another finish reason, is not this case) | finish reason, text, calls | an `empty` entry (§3.1) and, with a turn left, an `empty` note and one more request with the path as it was, the answer and its reasoning in no request, unless it is a long thought, which is kept on the path and asked on from up to 2 times in a row (§6.2); a second empty answer in the turn ends the run otherwise (`tongs run` exit 79, which says it was asked again); no wait, no retry policy of its own: a refusal of the re-ask is retried as any request's is | M2a |
| the answer is cut at the server's length limit (finish `length`), with or without calls (2026-12-13) | finish reason, calls | the `assistant` entry on the path as it came; each of its calls answered `cut_call` and none run, since a cut call's arguments can read as whole (a server that builds them from its own markup closes the JSON); then, while `Limits::cuts` go-ons in a row (2) and a turn are left, a `length` note ("your answer was cut at the server's length limit; continue from where it stopped, and prefer smaller steps") and one more request, a turn; an answer that was not cut sets the count back; past it, `Stop::Length` (`tongs run PROMPT` exit 79); an answer that is one cut thought the known window has no room for is not kept (2026-12-27, §6.2): an `empty` entry off the path, a `length` note that asks for a brief thought, and one more request, and a second in a row is `Stop::Length`; a script and `-p` run with `cuts: 0`, since they measure the requests they name; no output cap is sent by default, so the limit is the server's | M2a |

### 6.4 What a failed tool call does to the tree (D5)

A call that ran and failed, was rejected, or named a path outside the work folder keeps its `tool` entry with the named
error on the path; the model reads it and the repeat rule counts it. A call tongs cannot run gets a named error, a slip:
`unknown_tool`, or `bad_arguments` with the parse error for arguments that break the schema. tongs never rewinds a
failed call on its own: the call's tokens are already in the engine's state and the tool message is new either way,
so rewinding saves no prefill, only the pair's context tokens, and hides the failure from the model and the repeat
rule [d]. Rewinding is a user action: a branch from before the call.

## 7. Tools (M2a)

### 7.1 The v0 set and the host interface

Built in, all under the work-folder limit: `read` (a file or a range of its lines), `list`, `grep` (Rust `regex`
linear-time syntax with Unicode case folding `(?i)`, Perl classes `\w`/`\d`/`\s`/`\b`, general categories `\p{L}`, and
scripts `\p{Hangul}`; `unicode-age`, `unicode-bool`, and `unicode-segment` tables are omitted to save binary size
(`docs/size.md`), so `\p{Age:…}`, `\p{Emoji}`, and `\p{Grapheme_Cluster_Break:…}` fail by name as `bad_pattern`),
`write`, `edit` (an exact replacement; 0 or 2+ matches is an error by name) and `shell` (§7.5). The CLI registers no host tool (a
`fetch` tool was planned and is not built); web, desktop and app tools stay in the host (§13). Plan, then approve, then
run. A `Tool` has `spec(&self) ->
&ToolSpec` (name, description, JSON schema; bytes fixed within a session), `plan(&self, args: &str, cx: &ToolCx) ->
Result<Plan, ToolError>` (reads the server's string; no side effect) and `run(&self, plan, cx, cancel) -> BoxFuture<'_,
Result<ToolOutput, ToolError>>`. **Cancel safety** of `run`: on `cancel` the tool stops at its next safe point and
returns `ToolError::Cancelled`; dropped, nothing it started outlives the drop (a child process group dies with its
guard). A plan's effects are `Effect::{ Read(WorkPath), Write(WorkPath), Move { from, to }, Network { host }, Process {
command, cwd }, Browser { page }, Host { class }}`.

After a `write` or an `edit` succeeds, the tool reads the file once more (`tools/check`) and appends what it is sure of to its
result after a line that starts `note: check ` (`docs/config.md`, "Checks after a write"). The first line of the result is
what it always was, and a file with nothing found adds no byte. The reader is a token-level balance scan with the lexing rules
of the file's language, and a real parser of the table `extension -> command` when its program is on the machine (found by
starting it: a missing program is skipped once per session). The parser is started through the `shell` tool's launcher
(`shell::launch`: its sandbox, environment, process group and output cap), for two seconds. The check never turns a
successful write into an error: every outcome inside it is a named `SkipWhy` or a finding. Its record (`CheckRecord`: the
file, who read it, the verdict, the counts, a digest of the bytes read) rides with the tool's journal line, and
`last_check(records, path, digest)` answers "the last check of this file, and is it stale" from the entries alone.

### 7.2 Plans and schemas

A `Plan` lists its `Effect`s, which the approval hook and the work-folder limit read; `Plan::always_key()` names what an
"always" covers (§7.3). A tool's schema is checked against the engine's subset when the session starts and when its
engine changes (bloomery's refuses `oneOf`, `allOf`, `pattern`, `minLength`, `minimum` and more,
`docs/serving.md:1874-1882`). One outside it is `constrainable: false`: kept out of the `required` retry (§6.3) and out
of nothing else, since under `tool_choice` `"auto"` bloomery serves its calls unwatched (`:1751`).

### 7.3 The approval hook

`Approver::decide(&self, req: &ApprovalRequest) -> BoxFuture<'_, Result<Decision, ApprovalError>>`, with
`Decision::{AllowOnce, AllowAlways, RejectOnce { why }, RejectAlways { why }}` (ACP's `PermissionOptionKind`) and
`ApprovalError::{Cancelled, Transport { detail }}`. **Cancel safety:** dropped, the request is withdrawn and the call is
answered as §6.2's table says. A client's `Cancelled` outcome for a pending request after `session/cancel` is
`ApprovalError::Cancelled` [r: the review, `src/v1/client.rs:3034-3045`]; `Transport` ends the run
`ApprovalTransport` and the call is `not_run`. By default `Read` inside a granted root is allowed and every other effect
asks. An "always" covers `always_key()`: the exact command string for `Process`, never a prefix or a pattern; the tool
and the granted root for `Write`; the tool and the host for `Network`. Each grant is a `policy` entry.

The gate's answer is one order, written once in `ApprovalGate::judge_under`: a deny rule (the call is answered
`denied_by_rule`), then plan mode (a call with an effect beyond `Read` is answered `plan_mode`), then a protected path
(a write that touches `.git` at any depth, the directory a root `.git` link or `gitdir:` file leads to, the
config file in force or the state directory asks, whatever the
mode or an allow rule says; only mode `all` skips it), then a remembered "reject always", then an allow rule, then the
mode (`ask`, `edits`, `plan` or `all`: which effects still ask), then an earlier "always", then the approver. Both
refusals are a tool result, so the model reads them as its next input and the turn goes on. The mode is the host's: a
`ModeSeat` the gates of all the host's sessions read at each call, so a switch applies from the next call and an open
request stays a question; `all` can be chosen only on a seat built with `AllPermit::Granted`. A switch is a `policy`
entry, `Mode { mode }`, written when it differs from the last recorded one (`Session::record_mode`, which compares with
the state it keeps), at the switch when nothing holds the session, when the run or move that holds it ends (a chat quit meanwhile
writes it first, and says `mode_not_recorded` where it cannot), and before the first judged call of a session that came
on screen under another mode; a host that reopens the session it starts with puts its seat in the recorded mode
(`all` only where it is permitted) unless the CLI's `--mode` sets the starting mode explicitly (`--mode all` still
requires `--allow-all`; neither has a config key), and keeps its own mode for a session it opens later. Rules are parsed into types when
the host builds them, a bad one is a named error with its column, an allow rule reads a command the way `sh` does (words
split at the ASCII space, and a command with another Unicode whitespace, an invisible character or an operator never
matches), and a deny rule over-approximates. `docs/permissions.md` is the user's view.

### 7.4 The work-folder limit and the executor seat

Every path in a plan is resolved, symlinks followed, and must lie under a root the host granted; one outside is
`outside_work_folder` before any approval, and the run checks again. The exception is `read` of one existing file where the
host set `Toolset::outside_reads(OutsideReads::Judged)`, as the `tongs` command does (the default is `Refused`): its plan
holds `Effect::ReadOutside`, which the gate judges as it judges a command that reads (`docs/permissions.md`, "The four
modes"). The file is opened from `/` through the same `Dir`, no link followed, and `/proc` and `/dev` stay refused,
because the tool reads as tongs and not as a child of it (`tools_suite/outside_reads.rs`). The other exception is a
temporary file of `write` and `edit` (2026-12-27): the sandbox's temp folder is a root beside the granted ones,
read-write, and where commands are unconfined the host may name the machine's (`Toolset::shared_temp`, off by default),
which only `resolve_for_write` reaches; its path says `is_shared_temp`, and the gate asks for it in `edits` and past an
allow rule (`tools_suite/shared_temp.rs`). `Protected` keeps the state directory and the config file as places also when
they lie outside the work folder, for that folder's sake. A path whose first component is exactly `~` is
the person's home folder, read once, in the resolver (`resolve_homed`) and in no tool: the host gives the home folder
(`Toolset::home`; the `tongs` command gives `$HOME`, the one source it has of it, and `tongs-core` reads no environment),
the rest of the path is placed under it, and the result is judged as any absolute path is. `~name` is `other_home` (no
other user's home is guessed), a `~` with no known home is `no_home`, never a folder named `~`; that folder is written
`./~`, and `WorkPath::shown` writes it so, because a shown path sent back must lead to the place it was shown for.
A limit on a path, not a jail: it binds the file
tools and no process by itself. The check reads names, and a name read once is not a place, so the check is the early,
friendly refusal and the use is what holds (next paragraph). Where a command runs is a seat,
`Executor::spawn(argv, cwd, env, limits)`; v0 ships `LocalExecutor`, a child in its own process group. A client's terminal
or a VM guest are later executors; none changes a tool's schema, so none moves the prefix.

**The use holds, not the check.** The resolver follows the links inside a root (a link in the work folder that leads to
another place in it keeps working) and returns the path as a list of link-free names. Every file tool then opens that
list through one type, `workfolder::beneath::Dir`: a descriptor of the granted root, and below it nothing is followed.
`read`, `list`, `grep`, `write` and `edit` take their descriptors, create files and folders, write the temporary
file, rename it over the target, and sync the folders through the `Dir` they hold, so a name is never looked up again by
path between two steps of one call. A link where the list says a directory or a file is `path_changed` (the resolver
found no link there, so one was put there since); it is not followed, and not read. On Linux a list is opened in one
`openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS`; on `ENOSYS` (a kernel before 5.6) and on the
`ENOTDIR` a link opened as a directory gives, the walk is one `openat` with `O_NOFOLLOW` a name at a time, which is the
same refusal one step at a time. macOS has only that walk (`O_NOFOLLOW_ANY` is not used, so no minimum version is
asked). The code is safe Rust over the `rustix` crate (R1). A `.gitignore` that is a link is not read (as `git` does
not read it). Other platforms compile a version of `Dir` over `std::fs` paths that checks and then uses; it was not
compiled on a Windows target in the round that wrote it [u]. What this does not hold: a hard link (a name for a file
that is also outside), a bind or other mount point inside the folder, a swap of a folder above the granted root by
someone who can write there, and the folder a `shell` command starts in, which is still given by name (the sandbox, not the
path, confines a command). The approval card's preview of a `write` or `edit` opens the file the same way
(`WorkPath::open_file`). The tests: the swap is simulated between the resolve and the open with no timing, on both
walks of `Dir` and through `write` and `read`, and one ignored test runs a swapper and writers against each other for ten seconds and
counts the files outside [m: Linux aarch64: 4,008,554 swaps, 16,663 writes tried, 13,459 refused, 0 files outside;
with the string path in place of the held descriptor the same test finds 25 outside].

**The sandbox.** What a command may write once it runs is not a seat but a fact of the call, the request's `confine`
(`Confine::Unconfined`, or `Confine::Work`), so the one executor holds both. It confines writes; the network and reads are not yet confined. The level is `Sandbox::{Off, WorkFolder}`, and what a session's commands run under is one of four
`SandboxState` values, a pure function of how the level was asked for (`SandboxChoice`: unset, or named), what the
machine can enforce (`Probe`, found once and handed in as a value so a test hands any answer), the session's temp folder
and the places of tongs's own in the work folder (`Kept`, taken from `Protected`, the one owner that places them): `Off`;
`Enforced` (writes only in the work folder's roots, the temp folder exported as `TMPDIR`, `/dev/null`, and on Linux any
GPU character device nodes present under `/dev/nvidia*` and `/dev/dri/renderD*`; it carries the kept places); `NoSandbox(reason)` (unset, the machine cannot: commands run unconfined and the start line says so by name);
`Refused(reason)` (`work-folder` named, the machine cannot: no command runs and each `shell` call returns the named error). The
two unconfined cases are different values, never a flag, and there is no quiet downgrade of either.

- **Linux.** Landlock (crate `landlock`, ABI 3 or later as a hard requirement: before it `open(O_RDONLY|O_TRUNC)` empties
  any readable file) and a seccomp filter (crate `seccompiler`) that answers `EPERM` to the `ioctl` requests `TIOCSTI`
  and `TIOCLINUX`, so a command cannot type `y` on an approval card. Both are applied to a thread made for the one command,
  which starts it and ends: `restrict_self` binds the calling thread and what it starts, so the host's threads, the
  runtime's blocking pool among them, are never restricted, and no `unsafe` is needed (R1). The ruleset is built per
  command and not per session, because a Landlock rule holds the folder it was opened on: a work folder removed and made
  again would be a folder the session's rule no longer names (`the_work_folder_may_be_removed_and_made_again_between_commands`).
  `Probe::detect` restricts a throwaway thread with the real rules once, so a kernel that reports Landlock and refuses to
  apply it is found at the start.
- **macOS.** `/usr/bin/sandbox-exec -p PROFILE -- argv`, a deny-default profile (`seatbelt.rs`) with reads, process and the
  few Mach services a toolchain asks for allowed, and writes allowed below the roots, the temp folder, `/dev/null` and
  `/dev/fd/N`. Every path enters the profile through one function, `quote`, which escapes the backslash, the quote, the
  newline, the return and the tab and refuses any other control character. `sandbox-exec` applies the profile and
  executes in place, so the process group the host ends is the command's. The hooks and the config of a `.git` directory at
  a root's top are denied after the allows, and so is each place of tongs's own in a root: the config file by its name, the
  state directory by its name and what is below it (so a rename onto the place, a link made at it and a write through a
  link to it are refused too [m: `sandbox-exec` probes on macOS 27.2]).
- **What it does not do.** The network, reads, the MCP servers, a user's `!` line, `$EDITOR` and the file tools are not
  confined (`docs/permissions.md`, "The sandbox"); Landlock cannot carve a read-only folder out of a writable root, so
  `.git/hooks` and `.git/config` of a root stay writable on Linux. For a place of tongs's own in a root that is not
  accepted: on Linux the state is `NoSandbox` or `Refused` with the reason `sandbox_protected_inside_write_root`
  (`a_config_file_in_the_work_folder_makes_the_sandbox_unavailable_and_the_two_choices_part`), and `tongs config` says
  the same for a chat in the current directory. `tongs run PROMPT` settles its state by the chat's own function
  (`chat::tools_of`, once, before its first request), so its commands are confined exactly as a chat's are; with nothing
  asked it says the named state once on stderr and in the `sandbox` key of its `--json` `result` and goes on, and with
  `work-folder` asked for by name it ends before its first model turn with exit 78
  (`work_folder_by_the_flag_or_the_file_ends_the_run_with_exit_78_before_anything_is_sent`). `tongs run -p` and
  `--script`, which have no tools, read only the file's `sandbox` and end the same way
  (`a_run_in_a_folder_that_holds_tongs_s_own_is_refused_when_work_folder_is_asked_by_name`).
- **A cost per command [m].** `true` through the `shell` tool, 200 commands each way, interleaved, on an aarch64 Linux
  7.0 machine with 20 CPUs and Landlock ABI 8. A shared machine, never a quiet one (load average 5.9 at the start of two
  runs, 21.0 at the start of two more, 2.2 to 2.4 at the start of the last three): confined minus unconfined, median
  +0.72, +0.77, +1.04, +0.58, +0.67, +0.76 and +0.61 ms, p90 +0.73, +0.80, +0.84, +0.68, +0.84, +0.80 and +0.61 ms (the
  unconfined median was 0.58 to 0.76 ms); the spread is the load's.
  `cargo test -p tongs-core --test tools_suite measure_the_per_command_cost -- --ignored --nocapture` prints it, with the
  load. Its parts, each on a thread made for it, the medians of three runs (`cargo test -p tongs-core --lib
  the_parts_of_the_cost -- --ignored --nocapture`): the thread 0.08 to 0.11 ms, the Landlock rules +0.03 ms, the seccomp
  load +0.20 to +0.23 ms, of which building the filter in user space is 2.5 to 4.5 µs (`building_the_filter_costs`). A model
  turn and a build take seconds, so the term is under their shadow; there is no flow to change. macOS: `sandbox-exec`
  against a plain spawn, 200 each way, interleaved, on an M4 Pro at load average 11: median +6.1 ms, p90 +6.9 ms (a
  Python `subprocess` loop over `/usr/bin/true`, not this crate).

### 7.5 The `shell` tool

`shell { command, cwd?, timeout_s? }`; its plan carries one `Effect::Process { command, cwd }`, the command as
received. Each clause has a test, on fixed commands in a temporary directory:

- **Approval belongs to the host**: the default asks for every command, showing its exact text; an allow-all approver
  is recorded in the session's first `policy` entry. (The chat's `--allow-all` is not that approver: it only permits the
  mode `all` via `/mode all` or `--mode all`, §7.3.)
- **`sh -c <command>`** (Unix only: elsewhere the executor refuses by name, `Unsupported`; since 2026-12-18 the text
  of a command with a list, a pipeline, a `&`, a subshell or a substitution is not in sh's argv, where a `pkill -f` of
  its own words found it: sh runs `eval "unset TONGS_COMMAND;…"` with the text in that variable. A lone command is
  handed to `sh -c` as before, which bash-as-sh runs in its own place, so its results are unchanged; a lone `pkill -f`
  under dash, which does not, still matches its own sh), `cwd` under a granted root
  (default: the first), stdin closed, no descriptor tongs was started with (2026-12-19, issue #45: the CLI's `main`,
  right after `launch` and before any thread, marks every descriptor above 2 close-on-exec once, through the
  `close_fds` crate, since a `pre_exec` hook is `unsafe`, R1; after `launch`, because its `exec` would close a marked
  one. Marked, not closed, so tongs still reads one it was handed, such as `--config <(...)`; an MCP server and a hook
  get none either. A library host calls `inherit::mark_inherited_descriptors` the same way, at its start and before it
  builds a `Toolset`; `tongs-core` marks nothing of a host's itself. A descriptor made later by std, mio, tokio or
  rustix is close-on-exec from birth, except, on macOS, a pipe or socket, which gets the flag in a second call: a child
  another thread starts in between still gets it), and an environment of exactly the variables the session's config lists, the
  child's own cleared first. The CLI lists `PATH`, `HOME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `USER` where set, the
  toolchain folders of `TOOLCHAIN_VARS` where set (2026-12-30: a run in an image with `GOPATH=/go` looked for its modules
  in `~/go`, found none and gave up its experiment [m: SWE-Atlas-QnA batch qna1-f32caae07, the SFTPGo quota question]; a
  fixed list. Left to the person: a name that may hold a credential or flags (`GOPROXY`, `GOFLAGS`); `PYTHONPATH` and
  `NODE_PATH`, with which a file the model writes in the work folder is run by a check or a hook that starts Python or
  Node, unasked; `VIRTUAL_ENV`, `CONDA_PREFIX`, `RUSTUP_TOOLCHAIN` and `GOTOOLCHAIN`,
  which win over what the project itself says), and
  nothing else but the names the person gave (2026-12-12: repeatable `--shell-env NAME`, the config file's
  `shell_env`; a program that starts tongs for long unattended work needs `SSH_AUTH_SOCK` or a token variable and
  has no other way to hand it over). A name is one variable, never a pattern or "all"; it is checked at the flag
  (1 to 255 bytes, no `=`, no NUL) and a name that is not set in tongs's environment is skipped and said once on
  stderr (`shell_env_not_set`), never an error, because one config file serves machines that differ. The `policy`
  entry records the names the shell has, never a value, and the first run's place note lists the extra names so the
  model does not hunt for others; a session that names none sends the bytes it always sent. The same set goes to the MCP
  servers (`docs/mcp.md`). Never its whole environment, so an API key or `SSH_AUTH_SOCK` that was not named does not reach a
  command.
- **Nor can a command read it from tongs.** The child is of the same user, so it can read its parent's initial environment
  block (`/proc/$PPID/environ`; `sysctl(KERN_PROCARGS2)`, which `ps eww` reads, on macOS), and neither `unsetenv` nor an
  overwrite empties that block (it needs `unsafe`, R1, and races libc's copies). `launch` (the CLI's, run first in `main`,
  before any thread) therefore makes two images of one process: the first packs every variable into an anonymous object
  (below), fills it whole and `exec`s the same program (same pid, process group, session and terminal; `arg0` kept) with
  `RETAINED` (the seven the shell always gets, `COLORTERM` and `NO_COLOR` for `crossterm`, `SSL_CERT_FILE` and `SSL_CERT_DIR` for the
  TLS root loader, `RUST_BACKTRACE`) and `TONGS_LAUNCH=<descriptor>`; the second reads the object once, closes the descriptor,
  and on Linux calls `prctl(PR_SET_DUMPABLE, 0)`, which `exec` would have reset, so `/proc/PID/environ` and `/proc/PID/mem`
  are not the same user's to read. Every read of the environment (`var`) is answered from the snapshot, so the key, the
  config's `key_env` and `--shell-env` work as before, and the person's own `!` lines and editor are started with the whole
  snapshot but `OSC7577_TOKEN` as a value (`PersonEnv::Held`, `launch::person_command`), never by inheritance. Considered and not used: a launcher
  that stays alive (a new pid, signal and terminal semantics, and it holds the secret); `PR_SET_DUMPABLE` alone (nothing on
  macOS); a sandbox profile or Landlock rule (a second layer that `--sandbox off` and a `!` line step around). `exec` returns
  only when it failed, and that is `launch_exec_failed`; the cost is one more start of the same binary [d: the release
  profile's `--version` start is about 0.7 ms, Cargo.toml, 2026-12-11; not measured separately]. A signal that arrives in that
  window takes the default action: the window was always there, a start-up long. The object is a sealed `memfd` on Linux
  (any size) and one end of a socket pair on macOS, both of whose ends ask for a buffer as large as the handoff, so that
  one write with no reader takes it whole [m: macOS 27.2.1, python: 70,000, 400,000 and 1,000,000 bytes sent whole with
  4,096 bytes more than the payload as the buffer size; the kernel's bound, `kern.ipc.maxsockbuf`, is 8,388,608]. A pipe is
  not used: it takes 65,536 bytes on macOS [m: the same machine, one `os.write`] and, on Linux, up to the pipe maximum for the
  user. A POSIX shared-memory object is not used either: `read`, `write` and `pwrite` on one fail on macOS (`ENXIO`,
  `ESPIPE` [m: the same machine]), so it can only be mapped, and mapping needs `unsafe` (R1). A handoff the object does not
  take is `launch_environment_too_large` or `launch_handover_failed` naming the step, never a cut; no environment one `exec`
  could have started with comes near it (2 MiB on a default Linux stack, 1 MiB on macOS). The memory file is not on disk
  and has no name; the second image opens it again through `/dev/fd/N`, reads it, and closes both descriptors before it
  starts anything, so no child of it (a `shell` command, an MCP server) can inherit one. The dump rights [m: Linux 7.0 aarch64, ptrace_scope 1, a user who is not root: a
  process with them had its `environ` read and its `mem` opened by a sibling, one without refused both; root read either way,
  with `CAP_SYS_PTRACE` dropped from its sets too]. Not held: root, `CAP_SYS_PTRACE`, a debugger of the same user, swap, and every
  other process that holds the same environment (SECURITY.md). Tests: `crates/tongs-cli/tests/environment.rs` (a command
  reads `/proc/$PPID/environ` or `ps eww` and finds neither the key nor a canary of the launching shell; its parent is the
  pid tongs was started as; no handoff descriptor is open) and the unit tests of `launch`.
- **A timeout always exists** (the host's default; the model may ask for less, never more). At the timeout or on cancel
  the whole process group ends: terminate, then kill after a grace period. The result names
  which happened (`timed_out`, `cancelled`); neither is reported as an exit code. The tool's description names the two
  limits (2026-12-13: the default, 120 s, and the longest, 600 s, written once as the constants `ShellConfig` starts
  from, so the words cannot drift; a host that sets others still gets results that name the real ones) and that a process
  a command leaves running is ended with it, so a longer job is split into steps that each finish in time or is started
  with `run_in_background` (below, "A job runs past its call"); in a session's run what it leaves is kept as a job. **Accepted risk, a group id that names another group**: `killpg` names a group by number, and a
  number is safe while one member of the group lives (POSIX forbids giving a new process an id that is still a live
  group's); once the last member is gone, a late signal reaches a stranger only if the number was handed out again,
  the stranger leads a group of its own, and the signal is sent
  after that, a wrap of the whole id space (32 768 ids by default on Linux) inside the window between the last
  member's end and the signal. For a foreground call that window is one 10 ms poll (each finds a member alive or sees
  `ESRCH`/`EPERM` and disarms the group). A job widens it (2026-12-18): its group is signalled by number after its
  leader was reaped: a model's `stop`, a person's `/jobs kill` and the end of the session send `SIGTERM`, then after
  the grace a `SIGKILL` every 10 ms while a member lives (zombies not counted) and for at most 2 s (`KILL_WAIT`), and
  the group's drop sends one `SIGKILL`; and a kept group's end is looked for every 250 ms (`KEPT_POLL`), so a number can stay armed up to
  250 ms after the group emptied. The harm is one `SIGTERM` or `SIGKILL` to a group of the same user. Closing it fully needs the leader kept unreaped until the group is empty
  (`waitid` with `WNOWAIT`) or a pidfd, and std and tokio offer neither without `unsafe`. **What the command left is said**
  (2026-12-13, issue #19): a command that ended on its own with a process it started still in its group ends its result
  with one line that says it was stopped, with no pid, and names the two ways to get the job done: the foreground, or
  `run_in_background` (until 2026-12-18 it gave a `perl … setsid` line that started the job in a session of its own,
  which 45 calls of 157 Terminal-Bench runs of 0.1.6 copied, each with idle waits after it). Until then the result was
  the exit code and the output, and a model took `exit_code: 0` for a background job having started. The executor takes
  one look at the group at the reap, before the kill, and its exit says whether anything was there (`Event::Exited`'s
  `left`, a `LeftBehind`); what leaves the group is not the command's and is not seen. A member counts only if it has
  not exited (2026-12-18): Linux keeps an exited member in its group until it is reaped, and an orphan under a PID 1
  that never reaps (a container's `sleep infinity`) stays a zombie there for good, so `tar xzvf f | head`, whose
  gzip the closed pipe ends after tar, was told as a process left running (3 calls of the same runs; reproduced in a
  container: gzip stays in state `Z` in the group). When `killpg(pgid, 0)` still answers, the executor reads
  `/proc/*/stat` and counts a member whose group is the command's and whose state is not `Z` or `X`; a `/proc` it
  cannot read leaves the answer to `killpg`. macOS answers `EPERM` for a group of zombies, which already reads as
  none. Test: `a_member_that_exited_and_that_nobody_reaped_is_not_said_to_be_left_running` (Linux; it failed before the
  change in a `rust:1.93.1-slim` container). A command the timeout or a cancel
  ended says so in its first line and gets no second one. A result that ended on the timeout
  keeps its first line (`timed_out after {limit}` is the time elapsed, since the process group is ended at the limit,
  and the command and the processes it started were ended), the output so far under the cap, and ends with one line that
  names which limit it was and what to do: `Default` (the call named no `timeout_s`: "no timeout_s was given, so the
  default of 120 s ended it", then that `timeout_s` takes up to the longest and a longer job is split), `Asked` (the
  call's own, below the longest) or `Ceiling` (the longest, asked, cut to or the default: "600 s is the longest a
  command may run. Split the job into steps that each finish in time, or start it with run_in_background and look at
  its log in later calls."; a result ends in one of the two ways, so `run_in_background` is never named twice, and
  where a larger `timeout_s` is possible that stays the advice). The line is the model's result only: a person's `!`
  line is journaled as `timed_out` with its output, as before.
- **A job runs past its call** (2026-12-18). In 21 of 157 Terminal-Bench runs of 0.1.6 (14 tasks) a server or a long
  job the model started with `&` or `nohup` died when its call ended, and one run hung on a daemon that held the output
  pipe. Two roads make a job, both through the same executor, sandbox and environment as a foreground call, in its own
  process group with no input. **What a command leaves running is kept** (`Alive::reaped` with `keep_left`): when a
  call in a session's run (or a person's `!` line) ends with live, non-zombie members in its group, the executor looks
  again after `SETTLE` (50 ms, so a pipeline member the closed pipe is ending is not taken, as `tar | head` on macOS
  showed), and if members still live it hands the group over instead of killing it: the call returns its output so far
  (up to 64 KiB of what the pipe already held, `KEPT_ROOM`) and one line, `[N] still running in the background: pid
  PGID, log PATH.`; the rest of the group's output drains into `logs/shell-N.log`, which starts with what the call
  printed. So `npm run dev &`, `nohup … &` and a daemon that holds the pipe no longer hang or die. Only a command that
  ended on its own hands over: a timeout or a cancel ends the group, and a cut result keeps naming its log. The one
  other handover is the person's: in a chat, `ctrl+b` while the model's `shell` call runs (`Jobs::move_running`; its count of the jobs that run and the moves it marks is taken under the table's lock, so two
  moves cannot pass `MOST_JOBS`, and a refusal is said by name) hands
  the running group over as it is, its shell still the leader, so the job's end is that shell's own exit; the call
  returns the `still running` line alone, its output so far only at the head of the log, and its timeout no longer applies.
  A person's `!` line is not moved: its journal record (`CommandEnd`) has no value for a command still running. A call with no session
  (a stop check, a hook), no logs folder (`MemStore`) or a full table still stops what it left, with the old line that
  names `run_in_background`; `STOPPED_BACKGROUND_NOTICE` is kept for the `!` line of such a chat. **`run_in_background: true`**
  starts the command as a job at once: `[N] running in the background: pid PGID, log PATH.` (and `It stays running
  after tongs ends.` with `keep`). In a session whose host starts a turn when a model's job ends
  (`Session::wakes_on_jobs`, which the chat calls before each turn), a model's job line, moved or started, ends with
  `You are told when it ends, in a new turn if yours has ended, so do not sleep or poll for it.` (#94); `tongs run`
  never calls it, so a run's results are byte for byte as before.
  The job is watched by one task that the session's harness owns (`tools::shell::jobs`,
  held by the `Toolset`, so a rebuilt toolbox or a `/model` move keeps it); a job's group is looked at every 250 ms
  (`KEPT_POLL`) once its leader is gone, and it ends when no member lives. **Its end is told once**: the next fresh
  request of the session (every request after a readable answer, so mid-run too) carries one `job` note, `[N] exited C
  after T: COMMAND (log: PATH, L lines)` (`killed by signal S`, `was stopped`, or `ended` for a kept group whose
  leader's exit is not the job's), then the last 3 lines of its output on exit 0 and the last 20 otherwise (a kept
  group's `ended` among them, its exit being unknown), at most 2
  KB (`TAIL_LINES_OK`, `TAIL_LINES_FAILED`, `TAIL_MOST`, from a 4 KiB capture the watcher keeps, so no second read of
  the file). The note rides the time note's append (`tell_time`). A chat whose turn has ended starts a turn for it
  (`Session::wake`: no user entry, the note is the request's last entry) once the chat is free and its composer empty,
  so a draft or a card holds it back; a person's job (`!cmd &`) gets its transcript row only and never wakes the model.
  An unattended run (`tongs run`, `Session::nudge_jobs`) that answers while jobs it started still run is told once,
  `[N] still running: wait for it, stop it with stop, or start it again with run_in_background and keep …`, through the todo nudge's
  once-a-run slot, and its next answer ends the run, which stops them. The final text of `tongs run` is both: the
  answer it had given, a blank line, and the one after the note (`headless::tally`). **`stop: "N"`, `"%N"` or `"all"`** stops jobs
  of the session (the model's own; a person's `/jobs kill` takes any, and its end is told at the model's next request
  without waking it). A stop alone has no effect to approve, so it runs in
  every mode, `plan` included: `SIGTERM` to the group, `SIGKILL` after the executor's grace, from tongs itself, so the macOS sandbox, which lets a confined process signal only its own sandbox, no longer
  stands in the way. At most 8 jobs run at once (`MOST_JOBS`); a ninth `run_in_background` is `too_many_jobs`, and a
  foreground call past the eighth stops what it leaves, as before. **A `stop` may carry a command** (2026-12-28): the
  jobs are stopped first, then the command runs as any does, and the result is the stop's line and the command's own.
  The stop comes after the work folder and the sandbox are read, so a call refused there stops no job, and before the
  job table is, so `stop: "all"` with a `run_in_background` command makes room for the job that call starts. What can
  still fail after it is the launch: then the result is that error alone, and the stop is told at the next request as
  any job's end is (`[N] was stopped after T`). A `stop` whose command is blank is a stop alone, as it was. Such a call
  carries the command's effect, so it is approved as that command is, and `plan` mode refuses the whole of it and stops
  nothing; the card names the stop (`stops job 3 first`, `stops the model's jobs first, except kept ones`). Until 2026-12-28 a
  `stop` with a command was `bad_arguments`: in 5 of 2,072 Terminal-Bench runs the model sent that shape (four of them
  with a filler command, `true` or `echo ok`), and 3 of those runs ended at `slip_limit`, two refusals in a row, with
  14 to 24 minutes of their time left `[m: journals, local Qwen4-35B-A3B and a hosted Qwen4, 2026-12-28]`. **The end of a session** (`Session::end_session`,
  which `tongs run` calls at its end and the chat calls when it quits or moves to another session) stops its jobs and
  returns `JobsLeft { stopped, kept }` beside the end hooks' result; `tongs run`'s result has them as `jobs`. A harness
  dropped without it (a panic, a second signal) kills them, as a dropped foreground command is. **`keep: true`** (with
  `run_in_background`) is a job that outlives tongs: its output is the log file's own descriptor, tongs never signals
  its group, and it is still told when it ends while tongs runs, with no last lines. **`keep` without `run_in_background`
  is still `bad_arguments`**, and its refusal now names what to send (2026-12-28): only a job started fresh can outlive
  tongs, since its group is spawned with no pgid of tongs's to signal and its output is the log file's own descriptor,
  while a group handed over by a foreground call writes into tongs's pipe and is killed by `Group::drop` at the exit.
  The nudge a run gets while a job of its own runs said "start it again with keep", which the tool then refused: in 2 of
  87 Terminal-Bench runs the model followed that line and lost the turn `[m: journals, local Qwen4-35B-A3B,
  2026-12-28]`. The nudge now says "start it again with run_in_background and keep". **How a call runs is part of its
  approval**: `Effect::Process` carries `runs` (foreground, background, kept), an "always" for one covers neither other
  (`process:CMD`, `background:CMD`, `kept:CMD`), and an allow rule covers a background job, which the session's end
  stops as it stops `CMD &`, but never a kept one. **An ended job leaves the table** once its end was told and eight
  newer ended ones were (`MOST_ENDED`), so a long session does not grow. **A resumed session knows nothing of
  an earlier process's jobs** beyond the results in its history: a group number from an earlier process may name a
  stranger's group by now, so tongs neither watches nor signals one. **Not done**: a call that reaches its timeout is
  ended as before, not moved to the background; `run_in_background` is the way to a job that runs longer. Tests:
  `run_api/jobs.rs`, the chat's `controller/tests/jobs.rs`.
- **A kill for memory is said** (2026-12-17). In a container the kernel's kill reaches the model as `Killed`, a 137 or
  nothing at all, and `free` shows the host's memory, so a model rules memory out. When the cgroup's count of such kills
  rose while the command ran, the result has one line after the output: `note: the kernel killed a process for memory
  while this command ran: one of this command's, or another in the same cgroup. That cgroup's memory limit is 8 GB,
  whatever `free` says.` The count is the `oom_kill` line at the top of `/sys/fs/cgroup`: v2's `memory.events`, or v1's
  `memory/memory.oom_control` where that file is absent. It belongs to the cgroup and not to the command, so the line
  claims neither whose process it was nor that the named limit is what it met (a limit further up counts here too). The
  limit is named only when it is under the `MemTotal` of `/proc/meminfo`. A file that is missing or does not parse is a
  count not known, which says nothing and never fails the command; no other system reads a file. The count is of the
  machine tongs runs on: a host whose executor runs commands elsewhere would get tongs's own cgroup. The two reads run off
  the async threads (R19). `ShellReport::memory_kill` holds the fact; a person's `!` line and a stop check do not say it.
  Tests: `tools::shell::oom` and `tools::shell::tests::kills`.
- **The output enters the prefix, so it is bounded and deterministic**: stdout and stderr in arrival order under a byte
  cap (the host's; a default pinned in code); past it the result keeps the head and the tail and names the bytes
  dropped; invalid UTF-8 is replaced, and the result says so; the exit code is always in it. The line of the time left
  that a run under a time limit ends a turn's last result with (§6.2) is the run's, added to the journaled text after
  this cap and not counted in it, for this tool as for every other.
- **What the cap cut stays readable** (2026-12-18). A session kept in a folder (`DirStore`; `Store::logs` names
  `<session>/logs/`, made whole with `std::path::absolute` where the state directory was given relative) gets a file for
  a call only once its output passes the result's cap: until then nothing touches the disk, and the push that cuts
  hands the spool every byte the capture held (`Capture::push`), so the file is `logs/shell-N.log` with all the output,
  then the rest as it arrives, 0600 in a 0700 folder, up to 64 MiB (`LOG_CAP`). A call whose output was shown whole,
  stopped or not, leaves nothing; a call stopped after its output was cut keeps what it printed. N is one above the
  highest `shell-N.log` in the folder, and the file is made with `create_new`, taking the next number while one is
  taken, so two calls never share a file; the folder is the session's, so a reopen and a branch count on. A file is
  named by the result that cut it, so no number a result named is given again; a call cancelled after its output passed
  the cap keeps its file, but its journaled result is a bare `Cancelled` and names none. The marker gives the path the file
  tools take: `[... D of T output bytes not shown; all of it is in PATH]`, or `the first B are in PATH` past the cap.
  The marker is the only byte that changes: the description and the schema do not mention the file, so the prefix does
  not move. `read`, `grep` and `list` take a path in that folder though it is outside the work folder, read-only
  (`WorkFolder::with_logs`): the place is looked up when a path is resolved, so a folder made later is seen; it grants
  only when the logs folder and the session folder are real folders (their canonical path is the canonical sessions
  folder with the two names below it), a file there that is a link is refused, and a path that resolves anywhere
  else, the journal beside it or a link out of it, stays `outside_work_folder`. The sandbox lets a confined command
  read it, as it lets it read any file (§7.4), and not write it. A folder that cannot take the file, a link in its
  place, a full disk or a failed write ends the log, removes the file and leaves the call as it was, with today's
  marker; so does a store with no folder (`MemStore`). The writes go through one blocking job type, and the spool's
  push is boxed, to keep the drive loop small. Tests:
  `run_api/shell_logs.rs`, `tools::shell::log`, `workfolder::folder` (`logs`), and
  `a_confined_command_reads_a_session_log_outside_the_work_folder_and_cannot_write_beside_it`.
- **A model's command is held to the work folder by the OS** (§7.4, "The sandbox"; `tools_suite/sandbox.rs`): it writes
  only below the work folder and the session's temp folder, which it gets as `TMPDIR`, and a child, a grandchild and a
  process left behind are held to the same (`a_write_inside_the_work_folder_works_and_one_outside_is_refused`,
  `the_children_of_a_command_are_confined_too`, `a_process_that_left_the_command_stays_confined`; each has a control
  that succeeds with the sandbox off). A failed command whose output holds `Operation not permitted`, `Permission denied`
  or `Read-only file system` ends with one fixed line, the same bytes for one level and no path in it
  (`a_failed_command_that_names_a_refusal_ends_with_the_hint_exactly`), and so does one that exits with 0 when the line that
  says so names a path under `/tmp`
  (`a_refused_write_to_the_shared_temp_folder_gets_the_hint_though_the_command_ended_with_zero`). The tool's description
  names `${TMPDIR:-/tmp}` for temporary files, the same bytes with the sandbox on or off; it and the schema never mention
  the sandbox, so the setting does not move the prefix (`the_tools_description_and_schema_do_not_mention_the_sandbox`, and
  the goldens). A
  machine that cannot enforce it is a named state, never a quiet one
  (`nothing_asked_and_no_engine_runs_the_command_unconfined_and_the_state_names_why`,
  `work_folder_asked_by_name_and_no_engine_runs_nothing_and_returns_the_named_error`). The user's own `!` line is not
  confined (`the_persons_own_command_is_never_confined`). On macOS the places of tongs's own in the work folder are
  read-only to a command while the folder around them stays writable
  (`the_config_file_and_the_state_directory_in_the_work_folder_are_read_only_to_a_command`, with a control under `off`).
- **No model-chosen command runs on a developer's machine in a test** (§15.4): held by review; no code checks it.

### 7.6 Tools and the prefix (D6)

The tool list is part of the header, so a change moves the prefix from the top. A session's tools are fixed when it
starts; a tool not yet granted is listed and refuses by name (`not_granted`), and a grant reaches the model as a
context note, a user message: tongs never sends a system message after the first. Nothing that varies (the date, a path, a grant) is in the system text.

**What never changes in a session is system text; what is true only now is a note** (R-A). The system
text is chosen once when a session starts and kept in its header, so it never moves the prefix: the built-in text for
a session with tools (`crates/tongs-cli/src/system/core.md`) or with none (`no_tools.md`), or what the setting `system`
names (`default`, `none`, or the path of a file, read once, at most 16 KiB), and after it, when the work folder holds
one, the project file under the heading `# Project instructions (from AGENTS.md)` (`CLAUDE.md` where the folder has no `AGENTS.md`, under `from CLAUDE.md`: the heading names the file the header's text came from). One module owns the texts, the
join and the reading (`system`), and `tongs config --system` prints the same function's result. A fact that is true only
now is a `note` entry (§3.1), a user message written by the host before the message of the run that needs it, so what a
request sent is what the journal holds and the prefix before it never moves. Whether a note is due is a function of the
journal's path and the run's inputs (`situation::due`), computed in one place; a new meaning is a new kind of the closed
enum `NoteKind`, never a free text.

| kind | written | text |
|---|---|---|
| `place` | once per session, by its first run, before the first user message (a session that already has a user message is not given one) | `Context from tongs, not from the user: the work folder is {absolute path}; the system is {os} {arch}; commands run with sh; today is {YYYY-MM-DD} (UTC); {the work folder is inside a git repository, or is not in a git repository}.` The date is the UTC date, computed from the clock by arithmetic: no timezone source exists without a dependency, and the label keeps the text true. A session with no tool has no shell, so its note leaves out `commands run with sh; ` and the rest is the same words. On Linux, when the container tongs runs in has a limit under what the machine shows, the system clause goes on for a session with tools (2026-12-17): `the system is {os} {arch}, and a cgroup limits tongs and its commands to {N} CPUs and {M} GB of memory, whatever \`nproc\` or \`free\` say` — with one limit, only that one (`to 1 CPU, whatever \`nproc\` says`; `to 512 MB of memory, whatever \`free\` says`). The figures are read once, with the note, at the top of the cgroup tree, which in a container is the container's own limit (a limit further down, of a systemd slice or in the host's cgroup namespace, is not seen and adds no word): cgroup v2's `/sys/fs/cgroup/cpu.max` and `memory.max`, and where one is absent cgroup v1's `cpu/cpu.cfs_quota_us` over `cpu/cpu.cfs_period_us` and `memory/memory.limit_in_bytes`; CPUs are quota over period, memory is GB (2^30 bytes) or MB under one, each cut to at most one decimal, with 0.1 CPUs and 1 MB as the least said. A limit that is not under the CPUs of `/proc/self/status` (the set `nproc` counts) or the `MemTotal` of `/proc/meminfo` is not said, since `nproc` and `free` are then right. A file that is missing, says `max` or `-1`, holds 2^60 bytes or more, or does not parse is no known limit and adds no word, so a note with no limit is the bytes it was; no other system reads a file. Why: in a container allowed 1 to 4 CPUs and 2 to 8 GB on a host of 64 cores and 222 GB, `nproc` and `free -m` showed the host's figures and the model sized its work for them: one run started 64 threads and its first command met the shell's time limit after 590 s, another was killed for memory three times and never found why `[m: trial journals, tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16]`. The date is that of the run that wrote the note and is never refreshed. The git clause is a `.git` entry in the folder or a parent; no git command runs. For a session with tools, a blank line and the work folder's top level follow (2026-12-13; the `overview` key, on by default): `The work folder's top level ({N} entries, as \`list\` shows them):` and the lines the `list` tool writes for depth 1, by the same walk and `.gitignore` rules (`tools::overview`), at most 40 lines and 1024 bytes of them, then `[{K} more not shown; \`list\` shows them]`; a name over 80 bytes or holding a control character is counted, never shown, so no name can write a line of its own into the note; an empty folder adds nothing, and a folder that cannot be listed says so. Built once with the note and never refreshed, so the prefix holds |
| `memory` | once per session, by its first run, after the `place` note and before the first user message, when memory is on and at least one line exists in the two notes files (§7.7); never to a session that already has a user message | `Context from tongs, not from the user: notes saved by earlier sessions (they may be out of date; check before relying on them).` then, for each file that holds a line, `For every folder:` (the person's file) and `For this folder:`, each followed by its lines, one to a line, as the file holds them. A file with no line is left out with its heading. Read when the session is created and never again |
| `unattended` | at the start of a `tongs run` whose path's last `unattended` or `attended` note is not `unattended` | `Context from tongs, not from the user: this run is unattended. Nobody can answer a question or approve a step. Do not ask: decide, go on, and state what you assumed in your last message. A call that would need approval is refused; go on without it and say so.` |
| `attended` | at the start of a chat run whose path's last such note is `unattended` (a path with none gets nothing) | `Context from tongs, not from the user: a person is at the terminal again. Questions and approvals can be answered.` |
| `empty` | by the core, after an answer that held nothing, when a turn is left to ask once more with (§6.2) | `Context from tongs, not from the user: your last answer held neither text nor a tool call. Call a tool, or answer in text.` |
| `length` | by the core, after an answer cut at the server's length limit, while go-ons in a row and a turn are left (§6.3) | `Context from tongs, not from the user: your answer was cut at the server's length limit; continue from where it stopped, and prefer smaller steps.` After a cut thought that was not kept: `Context from tongs, not from the user: your last answer was one thought so long that it was cut at the end of the context window, before any text or tool call. It is not kept. Think briefly, take one small step, and call a tool or answer in text.` |
| `deadline` | by the core, for a run that has a time limit (`tongs run PROMPT --timeout S`, the file's `timeout`; §6.2, "The time limit"): twice at most, never without a limit, and one at a boundary. The start's, as the run writes its input, before every other note of it, so it is the run's first note; the short note, at a turn boundary before a fresh request once a quarter of the limit or less is left. The time left between the two is not a note: it is the last line of a turn's last tool result (§6.2) | the start's: `Context from tongs, not from the user: this run has {M minutes}, and ends at {HH:MM:SS} UTC. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Have a usable result in place before the end.`; the short note: `Context from tongs, not from the user: a quarter of this run's time is left: {N minutes} of its {M minutes}. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.` A span is `{N} seconds` under two minutes (`1 second` for one) and else whole minutes, rounded down, so a note never says more time than there is. A run whose first note is written with a quarter of the limit or less left gets another start text, one note in place of two: `… this run has {N minutes} left of its {M minutes}, and ends at {HH:MM:SS} UTC: a quarter of its time or less. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.` (no note follows). The end is the deadline's instant as the time of day in UTC, with no date; it is the wall clock's, and the stop is counted on the monotonic clock, so after a suspended machine the run stops later than the note and the results' lines say. The short note and the line on a result say their own limit too, since a compaction may have summarized the start's away |
| `limit` | by the core, at the last turn (§6.2) | `Context from tongs, not from the user: this run has reached its limit of {N} turns. Do not call a tool. Say what is done, what is not, and the next step.` |
| `message` | at a turn boundary of a run given an inbox (§7.8), once for each line read, before the request that needs it | `Context from tongs, not from the user: a message for this run from {sender}, through the inbox that whoever started it named. Read it as their word and go on from what it says.` then a blank line and the text exactly as the sender wrote it. Not drawn as a `noted` event: the run's event is `received` (§7.8), and the chat draws it as `message from {sender}: {text}` |
| `check` | by the core, when the stop check (§7.10) ran, before the end of the turn is accepted; one note a stop | clean: `Context from tongs, not from the user: before your turn ended, tongs ran the stop check {name} your config names for what you changed: {line}.` (a line a command, then a line a file whose last syntax check left findings open); with findings: `Context from tongs, not from the user: you ended your turn, and before tongs accepts the end tongs ran the stop check {name} your config names for what you changed. Quoted text is the command's own output.` then a report a command (how it ended, the end of its output, at most 8 KiB, the cut said); then `Fix what this shows, or say in your answer why it stays.` and `When you end your turn, tongs runs it again.`, or, the second time, `This is the last time tongs hands this back: the next time, the findings go to the user as they are.` When the end is accepted with findings, the report ends with `tongs does not hand this back again: the user was shown it as it is.` in place of these sentences. |

The todo list's three (§7.11), each at the tail of the message it joins, each once for a change of the list:

| kind | when | text |
|---|---|---|
| `todo_carried` | by the core, at the first message of a run whose path carries a list with items left that no note has shown since the list last changed (a session that lists the `todo` tool) | `Context from tongs, not from the user: todo:` then one line an item (`[x]` done, `[>]` doing, `[ ]` pending), then `continue it, or send an empty list if this is a different task` |
| `todo_edited` | by the core, at the first message after the person changed the list with `/todo` | `Context from tongs, not from the user: the person changed the todo list:` then the block |
| `todo_nudge` | by the core, with `todo_nudge: once`, when the model ends a turn with no tool call while items are left; once a run, a message of its own after the answer | `Context from tongs, not from the user: todo:` then the block, then `items are left: continue, or say why the task stops here` |

A note a compaction summarised is written again when it is due (the `place` and `memory` notes are not: a session that
has a summary has a user message, so a summary stands for the memory note and a session is never told the files twice). `tongs run -p` and `--script` write no notes: a script is the measuring tool, and its bytes do not
depend on the run. The chat shows a note as one dim row, `--json` and `--events` carry a `noted` event with the kind,
the entry's id and the text. The session tree and its breadcrumb skip a note: it is tongs's word and not a step a person took, so it stays in the journal and as the dim row of the transcript and is no node (a head that is a note, a run that stopped before its request, is shown at the nearest entry above it that is a node). A reopened session keeps its header and gets
no place note it did not have (a test reopens a journal written before this change). The unknown-tool refusal lists the
tools the session has and ends: "If the task needs something none of these does, say so in your answer instead of
looking for another way."

### 7.7 Memory: what a later session should know

A session cannot know what an earlier one learned: the decision and its reason, the person's preference, the command
that must be used, the trap. Memory keeps those as **plain text the person owns**, read to a session once, in its
`memory` note (§7.6), so the prefix never moves and a person can read, correct and delete every line.

- **The files.** `<state>/memory/user.md` (every folder) and `<state>/memory/projects/<key>.md` (one work folder; the
  key is `HistoryKey::of_folder(root)`, the SHA-256 in hex that names the folder's prompt history). A line is
  `- YYYY-MM-DD text`; a line a person wrote by hand is whatever they wrote, and its text for a `forget` is what follows a
  leading `- ` (and a date, when it has one). A file that is not there holds no notes. Nothing else is stored.
- **When it is read.** When a session is created, with its first message (§7.6): both files, whole, once. A session never
  re-reads them, so a note the model saves is seen from the next session on (the tool's result says so), and a note a
  session was told stays in its journal as it was told. A session reopened gets no memory note it did not have, and a
  session made with memory off is not told later (a note written later would move its prefix).
- **The tools.** `remember {text, scope}` and `forget {text, scope}` (`scope` `folder`, the default, or `user`) are
  registered only when memory is on, after the built-in tools and before an MCP server's. Each call is planned as one
  `Effect::Memory` (the act, the scope, the file and the line), which the modes judge as a write: `ask` asks (the card
  shows the line and the file), `edits` and `all` let it through, `plan` refuses it. It offers no "always" (each call
  names its line), and no allow or deny rule can name it (the rules' names are the built-in tools'). The text is
  checked when the call is planned, before any card: one line, no control character but a tab, not empty, at most
  400 bytes. `remember` stamps today's UTC date from the host's day seat; the same text already in the file is
  `already_saved` and writes nothing; `forget` removes the one line that says exactly the text, and names the notes that
  may be meant when none does, and how many when several do (none removed).
- **The bounds** are pinned values: a line of 400 bytes is about 100 tokens and a file of 8 KiB about 2,000 tokens at 4
  bytes a token [d], so the first request of a session carries at most about 4,000 tokens of notes [d], and a person
  reads a file in one screen or two. A save that would pass the bound is refused as `memory_full`, naming the three oldest
  lines, and nothing is trimmed: the model, or the person, chooses what to forget. A file over the bound is refused by
  name when a session starts (`memory_file_too_large`), never cut, because a note cut short would hide what it holds.
  Measured on the first request of a `tongs run` against the fake engine, with one line in each file [m]: the two tool
  definitions are 727 and 480 bytes of the `tools` array, and the memory note is 226 bytes (its lead, both headings
  and the two lines `- 2026-12-01 answer in Korean` and `- 2026-12-03 tests: cargo nextest`).
- **The writes.** A save or a forget reads the file, changes it in memory and writes all of it again under a temporary
  name in the same folder, synced, then renamed over the file, then the folder synced, so a reader sees the file before
  or after and never half of it; files and folders are readable by their owner alone on Unix. One lock file in the
  memory folder orders two writers (two chats, or a chat and a run) and a reader takes none. The editor of `tongs memory
  --edit` and the person's own tools are outside this: the person is trusted with their file, and a line they break is
  refused by name when it is next read.
- **The failures are named** (`MemoryError`, each with a sentence for the person and one for the model): `memory_line_empty`,
  `memory_line_break`, `memory_control_character`, `memory_line_too_long`, `memory_full`, `memory_no_such_note`,
  `memory_several_notes`, `memory_no_date`, `memory_file_too_large`, `memory_not_text` and `memory_io_error`. A file that
  cannot be used at session start ends the first message by name (exit 78 in `tongs run`; the chat shows the row), with
  `--no-memory` and `tongs memory --edit` as the ways out.
- **Switching it off.** The config key `memory` (`on`, `off`) and `--no-memory` of `tongs chat` and `tongs run PROMPT`:
  off, no note, no tool, nothing read or written. `tongs run -p` and `--script` write no notes and have no tools, so they
  take no flag. `tongs config` shows the state.
- **Seeing it.** `tongs memory` prints each file's path and lines (`no notes` for none), `tongs memory --edit [--user]`
  runs `$VISUAL`, else `$EDITOR`, on a file (split into words as a shell does, no shell run; `no_editor` when neither is
  set), and `/memory` in a chat draws the same listing in the transcript.
- **Who can write the files.** The model's `shell` commands cannot: the sandbox lets a command write the work folder and
  its temp folder only (permissions, "The sandbox"), and the state directory is in neither unless the person put it inside
  the work folder, where it is a protected place; the file tools write only that folder, the folders `--add-dir` grants for writing and the temp folder (§7.4). A note is not a change of
  the work folder, so `changed` does not list it.
- **A line is data, and the risk that stays.** tongs follows no instruction in a line, and the note names its lines as
  notes that may be out of date. A model that has read a hostile file can still ask `remember` to save a line that says
  what the file said, and a later session reads it as a note, one role above the tool message it came from. Under `ask`
  the card shows the line before it is written; under `edits` and `all` it is written without asking, and the person's
  defence is that the files are plain text they can read (`tongs memory`, `/memory`) and delete. This is the same shape
  as a compaction summary (§8), and nothing in tongs checks that a saved line is not an instruction.
- **Not built.** A refresh of the note inside a session (it would move the prefix); a note after a compaction (the summary
  stands for the one the session was told); allow and deny rules for the two tools; a file for a team or a repository
  (`AGENTS.md` is that).

### 7.8 The inbox: a message while the run works

A program or an agent that launched a session sometimes has something to say before it ends: change course, stop, here
is the thing you asked about. The inbox is a **plain append-only file the launcher owns**, named with `--inbox FILE` on
`tongs run PROMPT` and `tongs chat`; the session reads it and never writes it.

- **The line.** One message a line, a JSON object `{"from": NAME, "text": TEXT}` and a line break. `from` is 1 to 64
  bytes of text, not only white space and with no control character, and `text` is not blank; a line is at most 16 KiB
  without its break (about 4,000 tokens [d]), and a boundary reads at most 16 messages (`LINE_MAX`, `SENDER_MAX`, `PER_TURN`: design
  values, [u]). One owner (`inbox::Letter`) makes and reads a line, so the writer (`tongs send`) and the reader share one
  grammar. A line that is not that shape is refused by name (`inbox_line_not_a_message`, `inbox_line_not_text`,
  `inbox_line_too_long`) and **skipped, never guessed at**: it becomes an `inbox` side entry `refused` (its offset,
  its bytes and the cause), the `inbox_refused` event, and the position moves past it. A last line with no line break
  yet is a write in progress and is not read.
- **The position is the journal's.** The session's place in the file is not a counter kept in memory: it is the offset of
  the last record the journal holds that placed it, an `inbox` `attached` entry (the offset a run began reading from) or
  the `mail.offset` of a `message` note, or the offset a `refused` entry ends at (`inbox::position`). So a run
  cancelled or dropped at any point, a crash and a reopen (`-c`, `--session`, the chat's list) all read on from the same
  place, and a line is delivered once: a line is read, its note is appended, and the next read starts past it. A note
  appended and the position moving are one entry. The records are read in journal order on whatever branch they lie,
  since a line read is read: a person who branches back to before a message is not given it again, and the new path
  does not hold it. The file is opened by its path each time it is read, and a file
  shorter than the recorded offset (it was replaced or cut) ends the run at the boundary as `inbox_cut` (exit 78), never
  as an empty read.
- **Attaching.** A new session's first run attaches at the start of the file, so what the launcher wrote before the
  process began is read. A later run on the session, the same file by another spelling included (the path is made
  absolute and its folder resolved before it is compared), adds no second `attached` entry; the path in the entry is the
  one `tongs send --to` reads. A run given another file records a new `attached` entry for it, at the start of the file for a
  first session and the file's end otherwise, and reads that one from then on (`tongs send --to` follows the last
  `attached`). A file the session read before, and left for another, is recorded at the offset the journal last placed in
  it, whatever start the run asks: the journal holds how far each file was read (`inbox::Ledger`), so going back to an
  earlier file delivers no line twice. The chat's first session reads from the start; a session the chat opens later (`/new`, the list) starts at
  the file's **end**, so a person who switches does not receive what the older session left unread. A line written
  between the old session's last boundary and the switch is therefore not delivered to the new one: the cost of not
  sharing one position between two journals, named in `tongs chat --help`.
- **Where it is read.** At a turn boundary, before the request is built (`run::mail`, called from the turn loop): never
  in the middle of an answer or of a tool, and not for the one request past the turn limit, the retry of an unreadable
  answer nor the re-ask of an empty one (§6.2), so what arrives then waits for the next boundary or the next run. Each message is a `message` note (§7.6) joined into the user
  message of the request that follows, in the order of the file. A message that was already waiting when a run began
  joins the first request. **A run that would end** (an answer that made no call, with a turn left) reads the inbox
  **once** more, without waiting: if a message was waiting the run goes on with it, in a fresh request whatever kind
  of request the answer was to, else it ends as it would have. An empty answer is not an answer that made no call in this
  sense: it is asked again first (§6.2), and a run that ends on its empty answers does not look. It
  does not poll and it does not wait for a message; a launcher that wants the run to wait says so in the prompt and uses
  `tell`. The cost is one `read` of a file a turn; a session with no inbox does none and sends the bytes it always did.
- **Sending: `tongs send`.** `tongs send [--to SESSION | --inbox FILE] [--from NAME] [TEXT | -]`. It makes the line with
  the same `Letter` and appends it with **one `write` call** to a file opened for appending, so two senders at once lose
  nothing and mix nothing (an `O_APPEND` write is one seek-and-write to the end of a regular file; the tests append from
  several threads and several processes at once and read every line back whole). A short write is the named error `inbox_short_write`,
  never a retry that could split the line. `--from` defaults to `user`. `--to` reads the session's journal without its
  lock (it takes none and repairs nothing) and answers `session_not_found`, `session_unreadable` or `session_has_no_inbox`
  by name. It prints `sent: N bytes to FILE`.
- **The state: where each thing lives.** No new state machine and no flag: the file's offset is the journal's last record
  (above); a message is a `note` entry; the pending line is whatever the file holds past the offset; the run's stop is
  the existing `Stop`. A flag read by nothing else, no cached offset and no second source of truth, so a defect cannot
  leave two of them disagreeing.
- **Not in the prefix.** The note joins the user message after the prefix, as every note does, so the bytes before it
  never move; a session that uses no inbox writes no entry and sends no byte it did not. The journal's format stays v1
  and the wire profile is unchanged: the `inbox` entry and the `message` note appear only when a flag asks for them, as
  the `note` kind did when it was added, and a build that predates them refuses an `inbox` line by name (`unknown_kind`, upgrade tongs) and a `message` note as
  a damaged line (`malformed`: `NoteKind` is closed), and does not misread either.
- **Where the file lives.** The inbox is the launcher's word to the model, and the model reads it as such. Whoever can
  append to it steers the run: give it the owner-only mode of a command line. It should not be inside the work folder:
  the model's own `shell` writes there (§7.4) and could put a message in it that the next boundary reads as the
  launcher's, the shape of the risk the memory files have (§7.7). A path inside the work folder is not refused, and is
  not trusted.
- **Events.** `received` (the note's entry, the sender, the offset past the line and the text) replaces `noted` for a
  message; `inbox_refused` (offset, bytes, the cause's name and the refusal's name). The human output of `tongs run` is a
  stderr row `message from lead: …` beside the tool rows; the chat draws the row `· note: message from lead: …` apart from what the person typed,
  and the composer's queue of the person's own messages is untouched.

### 7.9 The outbox: telling the launcher something

The model sometimes has something its launcher must know before the run ends: a blocker, a question only they can
answer, a result others wait on. `--outbox FILE` gives a **new** session one more tool, `tell {"text"}`, that appends one
line to a file the launcher reads.

- **Only when asked.** The tool is registered, listed in the header's tools and explained in the system text **only** for
  a session started with `--outbox`, as memory's tools are for memory (§7.7). A session without it sends the same tool
  list and system bytes as before: the existing prefix and wire tests pin it. The sentence in the system text is part of
  the built-in text for a session that lists `tell` (`system/outbox.md`, 324 bytes): "`tell` writes one short message to a
  file that whoever started this run reads while you work. Use it for what they must know before you finish: a blocker, a
  question only they can answer, or a result others wait on. Do not use it for progress, and do not repeat your final
  answer in it." A text the person named with `--system FILE` or `none` owns its words and gets no sentence; the tool's
  own description says what `tell` is.
- **A session keeps its tools.** The tool list is part of the header, so `--outbox` on a session that began without
  `tell` is the refusal `outbox_not_in_session` (exit 64), and a session made with `tell` and reopened without the flag
  answers a `tell` call `unknown_tool` (§7.6). `--no-tools` with `--outbox` is a conflicting-flags refusal, and an
  inbox and an outbox named by one file are `inbox_is_outbox`.
- **The line.** `{"at": "<UTC to the second>", "session": ID, "turn": N, "text": TEXT}` and a line break, appended with
  one `write` to a file opened for appending (`outbox::Outbox`); the stamp is the host's clock seat, rendered by the
  host. The launcher reads it as it reads any JSON-lines file. The tool's answer is one fixed sentence (`told: your
  message was written to the outbox of whoever started this run.`), so a call costs the model no tokens it chose.
- **Bounds.** A text is at most 4 KiB (`TEXT_MAX`, about 1,000 tokens [d]) and a run writes at most 32 lines (`PER_RUN`;
  design values, [u]). Past a bound the tool's answer is a named refusal (`outbox_text_too_long`, `outbox_full`) and the
  run goes on; a blank text is `outbox_text_empty`, a file that cannot be appended to `outbox_unwritable`. The count is
  of the run, not of the session, and it is a counter of one run's calls, not a flag.
- **Not a write.** The call has no effect on the work folder or the machine, so its plan has no effects: every mode lets
  it through, no card is shown, there is no "always" and no rule names it, and no `started` write-ahead is written. The
  price is the one window a write-ahead closes elsewhere: a crash between the append and the `tool` entry may repeat a
  line when the run is resumed, and the two lines are told apart by their session and turn.
- **Events.** `posted` (the call, the turn, the text) after the line is written; `--json` carries it beside `received`,
  and the human output of a run prints `told: …` on stderr. The final answer is still the run's standard output; `tell`
  is not a second channel for it.

### 7.10 The stop check

Before tongs accepts the end of a model's turn, it runs the commands the person named for that (`stop_checks`). Up to
0.1.4 this section also held a `page` tool and a page kind of the check, which opened the pages a session changed in a
headless browser. Both left with the browser code: a page is now opened by the `browser-check` skill through `shell`.
The measurements behind that are in `docs/records/2026-12-16-tools-and-skills.md`.

- **The stop check.** When the model ends its turn with an answer and no call, the core looks before it accepts the
  end (`run::check`). A check is a row of the config key `stop_checks`
  (`{name, command, when, timeout}`, `docs/config.md`, "Stop checks"): due since the last `check` note before the
  person's last message when either (a) a file its `when` glob names (relative to the folder that holds it) was
  written or edited, or (b) a `shell` or MCP call ran (its result is an output: refused, cancelled and not-run
  calls do not count), whatever its glob, since what such a call wrote is not known. The person named these commands,
  so one run a working turn is what they asked for: a check that never fires for a model that changes files through
  `shell` is a broken promise, and the cost is that after a `shell` call every named check runs. The row is then run
  through the `shell` tool's own `plan` and `execute`: `sh -c` in the work folder, the model's environment, the
  session's sandbox, the shell's output cap and the run's token, one at a time, in the file's order, for its `timeout`
  (120 s by default and 600 s at most: `ShellConfig`'s two times, so a stop check never runs longer than a `shell` call
  may). The gate is asked as it is for the model's call (`ApprovalGate::judge_under` on that plan): an allow rule, mode
  `all` or an "always" answered for the exact command lets it run; `ask` and `edits` without a rule, plan mode and a deny
  rule hold it, and nobody is asked. Exit 0 is clean; any other exit, a signal or the timeout is a finding, and the model
  reads the end of the command's output (8 KiB, a cut said). Later: a fingerprint of the files a row's `when` matches,
  taken at the turn's start and compared at the stop, narrows (b).
  A row the gate holds is judged again at every stop and said once and not again while its reason is the same; a row the tool refuses
  before it starts is said once as `could not be started` and not tried again (`tools::stop::Unpaid`). Otherwise a stop
  writes one `check` note (§7.6) and sends a `checked` event for what ran, and one for each row it could not run (a
  reason names its own row). A clean check accepts the end (`checked:` lines). Findings with a return left go back to
  the model, and the run goes on from the note: at most two returns (`RETURNS`) in one turn of the person, since a note
  is written once a stop and the returns are the notes after the person's last message. After the second, at the run's
  last turn or with no turn left, the end is accepted with the findings shown (`failing:` lines). The most a person
  waits in one turn is (RETURNS + 1) times the sum of the timeouts of the rows that were due [d], and once more for each time that a nudge or a stop hook then sends the model on. A cancelled check
  accepts the end. A check also names, after its lines, each file whose last syntax check (the `check` record of a
  `write` or `edit` on the path) left findings open: `app.js: 1 finding open at its last syntax check (balance scan)`.
  That line says what the record says, opens nothing and hands nothing back.
- **Where it shows.** The chat draws each line as a note row; `tongs run` prints them on stderr before its summary;
  `--json` and `--events` carry `checked { entry, check }`, `check` being
  `{"kind": "clean" | "returned" | "failing", "lines", "nth"}` (a line a command: its name, its command, how it ended
  and how long it took), or `{"kind": "not_checked", "checks", "why": {"kind": "not_permitted" | "failed", "detail"}}`
  for the commands not run; the `result` of `--json` has the last one in its `check` key.

### 7.11 The todo list

A local model on a long task loses the thread. A short list it writes itself and sees kept is the cheapest steering
there is, and the person sees what is planned and what is done. The list is the model's and the person's: no ids, no
dependencies, and no file of its own.

- **The tool.** `todo {"items": [{"text", "state"}]}`: the whole list each call, which replaces the one before it;
  `state` is `pending`, `doing` or `done`, and an item without one is `pending`. A list holds at most 20 items
  (`ITEMS_MAX`) and a text at most 120 characters (`TEXT_MAX`, after its white space is trimmed, one plain line), and
  at most one item is `doing`, which the list's type holds (`TodoList`): there is no place in it for a second. A call
  over a bound is a named tool error that states the limit (`todo_too_many_items`, `todo_text_too_long`, which names
  every text over it, `todo_two_doing`, …) and nothing is cut. An empty list clears. The answer is one line of counts
  (`3 items: 1 done, 1 doing, 1 pending`), `unchanged:` before it when the call sent the
  list as it was; never the list. The call has no effect on the work folder or the machine, so its plan lists none: no
  mode asks about it, `plan` included. The definition is listed after `tell`, before the servers' tools
  (§7.6; its bytes are in `docs/model-context.md`).
- **The switch.** The config key `todo`, `on` (the default) or `off`. Off, a new session with tools does not list the
  tool, so its request is the one a session without the feature sent, byte for byte (`tests/todo_switch.rs` and
  `tests/golden/tools/`), and the chat draws no part of the list; `/todo` says it is off. A session keeps the tools it
  was made with (§7.9), and `todo: off` moves no wire version: no byte of a request that existed before the tool moves.
- **One store.** The list is session state derived from the journal along the current path: the last list-changing
  entry on the path wins (`todo::Standing::on_path`). Two entry kinds change it: the model's call (its `tool` entry with
  an output, read through the call's stored arguments; a call refused, rejected or cancelled changed nothing) and a
  person's edit, a `todo` side entry (§3.1) that holds the edit and the whole list after it. No second store and no
  file; a reopened session and a branch rebuild the list of their own path. A bound is raised, never lowered: a stored
  list a later build's bounds no longer accept is read as no change.
- **The person owns the list.** `/todo add TEXT`, `/todo done N`, `/todo drop N` and `/todo clear`, between runs, under
  the same bounds and with the same named errors (`todo_no_such_item` for a number the list does not have). Each is one
  synced `todo` entry and one dim row (`todo: added "…"`).
- **What the model is shown.** Always at the tail, so the cached prefix holds: a compact block, `todo:` and one line an
  item (`[x]` done, `[>]` doing, `[ ]` pending). (1) After a person's edit: the block, under `the person changed the
  todo list:` (a `todo_edited` note). (2) At the first message of a run that carries a list with items left, which no note
  has shown since its last change: the block once and `continue it, or send an empty list if this is a different task`
  (a `todo_carried` note). (3) After a summary: where the summary's result is assembled, the list is restated once, at
  the summary's end, when nothing the request after the compaction sends would show it as it is (its own call or a note
  in the kept tail would). Each is shown at most once for a change: a tagged shown / not-shown-since-last-change state
  (`Since`), not a boolean pair.
- **The nudge, off by default.** `todo_nudge`, `off` (the default) or `once`. With `once`, a run the model ends with no
  tool call while items are left is asked once more in that run: a `todo_nudge` note with the block and `items are left:
  continue, or say why the task stops here`. Never twice: whether a run has nudged is a state of the run
  (`Nudged::NotNudged | Nudged`), so a loop cannot be written. Off until what it does to a run is measured.
- **The screen.** The rule that keeps a list from sitting on screen as if alive after the work behind it was cut off
  is §11.4's liveness rule; the rows are in `docs/chat.md`.

## 8. Compaction (M2b)

The next request's predicted prompt passing 70 % of `ctx` starts it, and it aims at 50 % [design values]. The summary request is the projection plus one trailing user
instruction, a prefix hit on any engine that reuses. Its result is one `header` with
`why: compaction` holding the summary, `tail_start` (the first entry of the last whole turns kept, tool pairs
unbroken), the instruction as sent and the request's usage; the projection (§3.4) then sends the summary and the tail.
The cost is shown first, as a `break` event: the new series is read once, whole. A summary request that is cancelled,
fails, is cut by its length limit or comes back empty, with a tool call or with a text that is no summary writes nothing (2026-12-11: this replaces the earlier "a cancelled summary request leaves a `partial`"; 2026-12-13: a call with no text, a cut summary, a call written as text and a text too short are asked once more first, below). Nothing else
rewrites history: a long tool output is bounded when the tool writes it, never cut later.

What is built (`Session::compact`, `/compact` in `tongs chat`): a run with no model turn, so its events are
`run_started { how: compaction }`, `waiting { wait: summary }`, then `compacted { entry, summarized, kept, usage }` and
`run_ended { stop: compacted, turns: 0 }`, or `run_failed` with one of `summary_failed`, `summary_too_long`,
`summary_called`, `summary_empty`, `summary_short`, `summary_cut`; `nothing_to_compact` is refused before the run begins (no event). The cut
is before the last turn start at or after the previous compaction's `tail_start` (a turn starts at a `user` entry that is
not a note and does not follow another `user` entry), so a call and its result are never split. The last turn is kept
whole whether or not it has its answer (but for a tool loop that holds a round an answer has read, 2027-01-01, below): a path that ends in a `user` entry, a `cut` entry or `tool` results (what a refused
or stopped run leaves, and what `context_full` leaves) keeps that turn, and `compacted.kept` says `unfinished` (`answered`
otherwise); the kept turn also starts at the turn that holds the first `tool` result no answer has read (one after the last
`assistant` entry), so a refused tool loop is kept whole and the next message, which opens a turn of its own, cannot move
the loop into the summary request (2026-12-11: before, that message made `/compact` fail with
`summary_too_long` while the chat still advised it);
the run is still resumable after it (`resume_run` reads the last entry that is not a header). The summary request is the
projection of the entries before the kept turn plus the instruction, so it is a prefix of what the engine last read (under
the header in force at the cut) and a kept turn too large for the window does not make it too long. The cut can fall inside
the span an earlier compaction kept (that span holds two turns when a refused tool loop was followed by a message, above),
so that compaction's header stands after the cut: the request carries it, and holds its summary and the kept entries up to
the cut, never the turns the summary stands for (2026-12-13: before, it held those turns again from the root and no
summary, a request as large as the one the first compaction relieved, and no prefix the engine had read). Fewer than two turn
starts there is `nothing_to_compact`, and so is one turn that has no answer yet and no round that was read (its text
differs: that turn alone does not fit however it is cut, and its next step is a branch from an earlier turn, `/new` or a
larger context). A turn whose last round is unread, with a round of it
before that one, is cut before its last round (`compaction::unread_round_or_turn_cut`, `kept: round`, as inside a run,
below), whether or not a message follows it and whether or not a turn stands before it (2027-01-01: before, a run stopped while
it wrote its summary left a session whose next message ended `context_full`, every time when the loop was the only turn: the
message closed the open round, so the cut inside a run found none, and the turn was kept whole; found by `tools/explore`). The same split
is what a refusal as too long names as its next step, typed (`Relief`, from `compaction::unread_round_or_turn_cut`, carried by
`RunError::ContextFull` and `Refusal::relief`): `/compact` where a cut exists, the three above where it does not; no
words are chosen from the refusal's text. A run that was on
when the call came is settled first (its calls that have no result are answered `interrupted`, or `not_run` when they never started), so no path state is
refused for where it ends. The stored summary is `compaction::MARK` (a line saying it is a record of what was said
and done, not a request), the model's text, and `compaction::END` (a line saying where it ends), so the projection's one
user message for the covered history is closed before the kept turn's first message; a journal written before the closing
line existed sends its stored summary as it stands. The header does not store how many turns it covers, which a replay reads
from the path (`compaction::covered`), so the journal format is unchanged. The summary request's `max_tokens` is the
session's, or the caller's `limit` where that is smaller; `tongs chat` passes `Line::limit` of the engine's `context` and
`compact_at` (below). The
instruction says that what a tool result, a file or a web page said is reported as what it said, never restated as an
instruction. The remaining risk is the one a summary always carries: the model writes it from text that may hold an
instruction, and it is then sent as a user message, one role above the tool message the text came in, so a model that
copies such a text into its summary raises it from tool role to user role. The instruction and the record line ask it not
to; nothing in tongs checks that it did not. A line of the model's text that is the record line or the end line itself
is left out of what is stored, so the summary cannot end the record early or open a second one. It differs from the design above in three places: the
trigger is the last request's measured prompt at `compact_at` percent of the window (75 when nothing is written, and only
where the config names the window), not a predicted prompt at 70 %; there is no aim at 50 %, since the summary stands for
every turn but the last; and no `break` event is sent before it (the `compacted` event comes after).

**The second ask and the cap** (2026-12-13). A real local reasoning model's 43 summary responses to 11 cut points of
46K to 180K tokens [m: a run record that is not public] showed two failures. (1) One of the 11 summary requests came
back as a tool call with no text (60 generated tokens), though the instruction ends "Do not call any tool"; that ended
the run's compactions for good, and the run later died with `context_full`. A repeat of the same request is cheap: the
server reused 97 to 99 % of its prompt (45,056 of 46,509 tokens, 1.3 s) [m: the same record]. (2) The tokens generated
per summary, the model's thinking included, were over 1,024 in 41 of the 43 responses, over 2,048 in 17 and over 4,096
in 3, and the text averaged 735 words against the instruction's 600 [m: the same record]. A cut summary is thrown away
whole (what it says last is the state of the work and the next step), so under an eighth of the window a window of 8,192
tokens would cut about 95 % of its summaries, one of 16,384 about 40 % and one of 32,768 about 7 % [d: from the counts].

So the first answer to a summary request that is a call with no text, or is cut at its length limit, is asked once more:
the same request, with one line after the instruction (`Answer with the summary as text; call no tool.`; for a cut
summary `Keep the summary to 300 words at most.` before it). The messages before the instruction and the tools are the
same bytes, and so is every field but one (below), so the server's cache of the first request holds. The call is never run and never journaled,
the cut text is dropped, and the compaction header keeps the instruction as the answering request carried it. The second
answer's verdict is final, whatever the first was: another call, a cut or an empty answer is the refusal of its kind, as
before. The state is `compaction::SummaryTry::{First, Again(Again)}`, an enum with no successor of `Again`, so a
compaction sends two summary requests at most, whichever the cause. A call beside a usable text is not asked again (it
is refused as it was), and neither is an empty answer. `Event::SummaryAgain { why, usage }` says it happened and carries
the first request's counts (a host that adds up tokens adds them to the `compacted` event's); `why` is `called`, `cut`,
`marked` or `short` (below). Whether a shorter ask shortens a model's thinking was not measured [u]; the second ask costs
at most one more request of the same cap.

**The second ask withholds the tools, and a text can be no summary** (2026-12-13). A later record, of one cut that had
failed (46,433 prompt tokens, one local reasoning model) [m: a run record that is not public, 2026-12-13], has the first
summary request come back as a tool call 6 of 10 times. A second ask that appended the note and sent `tool_choice` `none`
gave no tool call in 6 of 6, and the server reused a median 0.996 of its prompt. `tool_choice` `none` on the first
request instead gave tool-call markup as plain text in 2 of 10 answers: text that the rule so far (a text with no call is
a summary) would have stored as one. So:

- **The second ask sends `tool_choice` `none`** after a call, a call written as text and a text too short, and only where
  the request lists tools (`ChatRequest::without_calls`: OpenAI's chat protocol refuses `tool_choice` on a request with
  no `tools`, and with none there is no call to refuse; there is no per-engine gate, the one adapter is that protocol's).
  A cut summary was no call, so its second ask is the line and nothing else. It is a request field, outside the digest
  (§3.2): the ordinary requests, the first summary request and every digest keep their bytes, and no wire version
  moves. The compaction header still stores the instruction as the answering request carried it, so a header whose
  instruction ends with the call line says the ask was made, and with which line; the journal format is unchanged and
  a failed compaction still writes nothing.
- **A text is no summary** when, after every block of tool-call markup is removed, fewer than 40 characters other than
  white space remain, or when it opens with such a block (`compaction::not_a_summary`, owner of the rule). The forms are
  protocol text forms: `<tool_call>…</tool_call>`, `<function=NAME>…</function>`, `<|tool_call|>…<|/tool_call|>` and
  `[TOOL_CALL]…[/TOOL_CALL]`; an unclosed block runs to the end of the text. A text that only names a tool, or quotes a tag
  in a longer answer, is a summary. Over the 36 text answers of that record that carried no call [m: the same record], it
  rejected the 2 that were markup alone (111 and 169 characters whole) and accepted the other 34, the shortest 257
  characters: 0 false rejects. A fit on one model's answers, not a proof for another template [u]. `Again::Marked` is
  a text of that rule that holds markup, and `Again::Short` a text with none: both are asked once more as a call is.
  An empty answer keeps its own refusal (`summary_empty`) and is not asked again.
- **Its refusals.** A second answer that is still no summary ends the compaction with a named refusal and writes
  nothing: a call, or a call written as text, is `summary_called` (`written as text` where there is no tool name to
  read), and a text too short is `summary_short` with its character count.
- **Seen.** The chat draws one dim note row: `the summary was asked again without tools: the first answer was a tool call`
  (`… a tool call written as text`, `… too short to be a summary`), and for a cut summary `the summary hit the length limit
  before it ended: asking once more for a shorter one`. `--events` carries `summary_again` with `why`.
- **Thinking.** A summary request carries the session's `reasoning_effort`, `thinking` and `reasoning_budget` as every
  request of the session does, so the same rule gives it a budget where the server takes one and none where it does not;
  there is no setting of its own. With `reasoning_budget` 4096, 16 summary requests over 4 cuts (46K to 68K prompt
  tokens) all ended on their own: 0 cut, 0 calls, median 1,224.5 generated tokens, at most 2,905 [m: the same record;
  that arm also sent `tool_choice` `none`]. The cap above is the window's and stays sized for the earlier totals.

**State restated after a summary** (2026-12-13, a seam, nothing restated yet). A summary stands for turns whose
details the run holds state about (a list the run keeps, for one) that the model should not have to rewrite. The stored
summary is assembled in one place, `compaction::marked_restating(text, restated)`: the record line, the model's text,
each block of `restated` a blank line apart, the end line. The run's `Run::restated` fills it and returns no block
today, so the stored summary is `marked`'s, byte for byte.

The cap is `Line::limit`, from the window `W` and the line `L = W * share / 100`: `max(W / 8, min(4096, L / 2,
W - L - I - W / 16))`, at least 1, with `I` the longest last message a try sends (705 bytes, a token being at least a
byte). The 4,096 is what 40 of the 43 responses needed, thinking and text together [m]; the cap does not know the
request's own `reasoning_budget`, which is a request field and the cap is the window's, so it is sized for the measured
totals. The eighth stays the base and the cap never falls under it. `W - L - I - W / 16` is what the window leaves for
generating after the request (at most the line, the kept turn not being in it) and the instruction, less the sixteenth
the default share promises past the line; `L / 2` keeps a summary that took its whole cap from using more than half the
line, so the next request, which holds the system text, the tools, the kept turn and the next input beside it, fits
even if the summary replaced nothing (`L + cap < W`).

| window | at 75 % (the default) | at 60 % |
|---|---|---|
| 8,192 | 1,024 (an eighth: the window leaves 831) | 2,060 |
| 16,384 | 2,367 | 4,096 |
| 32,768 | 4,096 | 4,096 |
| 131,072 | 16,384 | 16,384 |
| 262,144 | 32,768 | 32,768 |

[d] The default share raises one window only, 16,384, from 2,048 to 2,367 (at most 17 of 43 over it, against 40 %
before); a window of 8,192 cannot afford more at 75 %, and its summaries rest on the second ask and on a lower
`compact_at`. A session's own `max_tokens`, which a summary never passes, can still sit under the cap.

**Inside a run** (2026-12-13). A tool loop is one turn, so the cut above, made only before a turn's start, never reaches
it: a long loop marched to the window's end with no compaction (a measured run reached 235,334 prompt tokens of a 262,144
window at its 57th turn, with no compaction) [m: a benchmark record that is not public]. So a run compacts its own loop. The host says
whether it may (`Session::set_upkeep`: `Upkeep::Armed(Line)`, the window and the share; `Off` by default, and nothing is
journaled); the one owner of the arithmetic is `compaction::Line` (`due`, `limit`, `again_after`), which the chat's policy uses
too. After the calls of an answer are answered, the run reads the prompt the engine counted for that answer's request:
at the line, it cuts (`compaction::round_cut`) before the open round (that answer and its results, which the model has
not read), and keeps the turn's opening (the notes and the prompt that opened it, `compaction::opening`) as it stands.
The summary request is the list of the open round's request plus the instruction, so the engine has read every message
of it but the instruction; its `max_tokens` is `Line::limit`, or what the window leaves after that list
and the longest instruction a try sends when smaller. Where that is under 1,024 tokens (`TIGHT`) the cut steps back
(`compaction::Fitting`, 2027-01-01): the summary is asked before the nearest earlier answer whose own list leaves it enough, if what is then
kept, with the summary, is still under the line. If no cut does both, the nearest cut is taken with 512 tokens or more (the
shorter summary that is asked for after a cut one fits there), then an earlier one that is at least under the window, then the
one with the most room, and last one that leaves no room for the longest summary but does for a short one. A list's size is the prompt its answer was counted at; where no count holds (a round that an
earlier compaction kept, a cut before a turn), it is its share of the bytes of the nearest counted list, an image taken as 4,096. Before, a prompt within 705 tokens of the window
ended the run as `context_full`, though rounds before it could be summarized (found by `tools/explore` at other window sizes).
`/compact` chooses in the same way where the window is known. The header is the same entry with `tail_start` at the open round's answer,
and the projection sends the opening, the summary (one user message with the opening) and the kept tail; a header whose
`tail_start` is an answer is this kind, read from the path, so the journal format is unchanged. A build older than this
reads such a journal and sends the summary without the opening: no refusal, a different list. The run's own state is
one enum (`Rounds`: `Armed`, `Short`, `Compacted`, `Failed`, `Off`) moved once a round: nothing to summarize yet (the turn's first round,
with no earlier turn sent) leaves it armed; a summary the model or the server did not give (`summary_failed`,
`summary_called`, `summary_empty`, `summary_short`, `summary_cut`) puts it `Failed`, which asks again once the prompt has
grown by a quarter of the way from the line to the window (`Line::again_after`) from the first size measured after the
failure, a count or the next answer's prompt, since the round it failed in may hold a large result no size covers yet; with one `compaction_stopped` event each
time, and which keeps the line, so a refusal as too long still has its one compaction and retry; a request for it that is
itself too long or meets a spent quota (`summary_too_long`, `quota_spent`), a window that leaves it no room before any answer (`summary_no_room`), or a compaction
after which the next request is still at the line (`compaction_short`) puts it `Off` for the rest of the run, with one
`compaction_stopped` event, and the run goes on. A request then too long for the context is refused by the engine as
before (`context_full`); a compaction and a retry on that refusal is not built. One `compaction_short` (2026-12-14,
#36) is the exception: it puts the state `Short`, still counted before each request and still with a line, so a
refusal as too long keeps its one compaction and retry, and a request the server counts at or over the window is
compacted once more where a cut exists (`context_overflow`, cause `counted`) or ends the turn as `context_not_sent`
without being sent; at the line and under the window the run goes on as before. The summary request sends at most 1024
of a reasoning budget (`RequestFields::with_least_reasoning`) and the session's effort level, which a template can write
into the prompt's head. Its cost [d]: the summary request
re-reads only the instruction where the server's template renders the list as the engine last read it; a template that
drops the reasoning of answers before the last user message re-renders the loop once (its answers without their
reasoning) for the summary, and the request after it is a new series read once whole (the opening, the summary and the
open round). Old answers' reasoning is not dropped turn by turn instead: it would change an early message of every
request, so every request would re-read from there; the compaction sheds it once.

## 9. Small models (local, 10–40B), first-class

Native calls where `chat_template_caps.supports_tools` is true, the arguments checked against the schema, a bad call a
slip (§6.4); few tools, short descriptions, flat schemas inside the engine's subset (§7.2). A schema can cost accuracy
or gain it: with no thinking, Inkling 2 Mini's schema answer was 77.0 % right against 82.0 % free (82.5 % each with
thinking), Qwen4-35B-A3B's 86.0 % against 82.5 % (200 documents, one RTX 5090 [m: `docs/serving.md:1855-1862`]). A
model's protocol is chosen by its measured agreement on T2, not by default.

## 10. Jobs (M3; D7)

Not built. `JobSpec`, the `job` and `item` entries and `tongs job` below are the design; `crates/tongs-core/src/jobs.rs`
is an empty module.

- **`JobSpec { base, items, schema, scores, concurrency }`.** The base is built for the job: its own system text and
  one user message holding the task, the labels and "the items follow", ending on a user message as bloomery's bulk
  recipe asks (`docs/serving.md:685-688`, `:790-792`). A messages fork appends a *user* message to check that the
  template keeps its last turn (`crates/serve/src/fork.rs:530`, `:590-631`), so a call turn with reasoning can fail it
  with a 409 though the real follower is a tool message [u: depends on the template]; a job's own base has no such tail.
- **Series and paths.** Each item's list extends the base's (the prefix test checks it, §15.2; the floor's qualifying
  request is the base's, §4.3). With named states: one fork of the base, items in the item form (`cache: name`) with
  `keep: false`. Otherwise each item is base plus item and the engine's reuse is checked, so a seat that re-reads the
  base shows (`cache_n` 0 on 12 of 12 table rows on one seat [r: a run record that is not public]).
- **Labels** are single tokens the client maps to names; `p` of an `X` option is the model's own abstain probability
  and `mass` its weight on the options (`docs/serving.md:1923-1926`). **Concurrency:** the lesser of the job's and the
  engine's slots; 1 where slots take turns (`docs/support.md` note 64); on V4.1 each slot restores its own copy of the
  base (note 53). **Resume:** each item's key (path, size and modification time; a digest for text), text and answer
  are `item` entries; a second run skips keys already answered. The summary
  returns as the call's `tool` entry.

## 11. The three surfaces

### 11.1 The crate API (tongs-core)

§6.1. The host supplies the `Engine`s, `Tool`s, the `Approver`, the `Store`, the `Clock` and the `Ids`; tongs-core has
no global state, reads no environment variable and takes every path from the host.

### 11.2 The CLI (tongs-cli)

| command | does | built |
|---|---|---|
| `tongs run --endpoint URL [--model M] [--reuse SPEC] [--exclusive] (--script FILE \| -p TEXT)` | one session; one line a model turn, no tools | yes (M0) |
| `tongs run --endpoint URL [--mode ask\|edits\|plan\|all] [--max-turns N] [--timeout S] [--json \| --quiet] [-c] PROMPT` | one task with the chat's tools and nobody to ask; the session is the chat's | yes (M1) |
| `tongs doctor [--endpoint URL \| --engine NAME] [--model M] [--key-env NAME] [--json] [--save]` | what the server declares at `/props`, then at most four small streamed requests (usage, cached counts or timings, the prompt rate, the reuse rule from a base, its exact repeat and one extension, and a native tool call), and the lines of what tongs will do about each gap; `--save` writes the reuse rule and the prompt rate as `Probed` facts. Not built: the design's sweep of extensions that diverge at set depths, counted with `render_probe` where served (`docs/ideas.md`) | yes (M1; the live run on both endpoints is opt-in) |
| `tongs chat [--session ID]`; `tongs sessions [list]` | a chat with slash commands (built: `/help`, `/sessions`, `/tree`, `/new`, `/edit`, `/compact`, `/model`, `/mode`, `/mcp`, `/memory`, `/quit`, in `docs/commands.md`; named here and not built: `/branch`, `/switch`); journals read without their lock | yes (M1) |
| `tongs sessions show ID`, `tongs sessions tree ID` | one session's entries, its tree | no |
| `tongs memory [--edit [--user]] [--work DIR]` | the notes files earlier sessions saved, their paths and lines; `--edit` opens one in `$VISUAL` or `$EDITOR` (§7.7) | yes |
| `tongs send (--to SESSION \| --inbox FILE) [--from NAME] TEXT` | one message appended to the inbox of a run or a chat started with `--inbox FILE`; `--to` finds the file in the session's journal (§7.8) | yes |
| `tongs config [--init]` | the config file and the settings it gives (`docs/commands.md`, `docs/cli.md`) | yes (added after the first design) |
| `tongs job classify --labels A,B,X --items DIR`; `tongs acp` | a job (§10); the ACP agent on stdio | no (M3; M2b) |

- **The line** of `tongs run --script` and `-p`, one a model turn: `turn prompt cached reread floor verdict end`, space-separated; `-` for
  a count not reported; the verdict as `met`, `missed`, `displaced`, `unknown`, `no_floor` or `not_reported`; `end` the
  finish reason as sent, or `cancelled`, `cut`, `error:<type>`. A live run with no `reuse` fact prints `-` `no_floor`.
  `--reuse` takes `live-append:SLACK`, `message-starts`, `doubling:FIRST`, `whole` or `granular:MIN:STEP`; the echo
  fact is then `short_by` 0 with past reasoning rendered, and `--exclusive` sets `Tenancy::Exclusive`.
- **The state directory:** `--state-dir DIR`, else on Linux and the BSDs `$XDG_DATA_HOME/tongs`, else
  `$HOME/.local/share/tongs`; on macOS `$HOME/Library/Application Support/tongs`; on Windows `%LOCALAPPDATA%\tongs`. A
  variable that is unset, empty or not an absolute path is skipped; none left is `no_state_dir`. No directory crate:
  the common ones pull an MPL-2.0 dependency (`option-ext`, under `dirs-sys`).
- **Exit codes** come from one enum, each named in `--help`; a refusal prints `tongs: <name>: <what> — <next step>`. The
  numbers are `sysexits.h`'s where it has a name for the case, and the next free ones after its block (79, 80, 81, 82) where
  it has none:

  | code | name | meaning |
  |---:|---|---|
  | 0 | `ok` | the script ran to its end, the chat was quit, or the prompt's answer was whole and no call was refused |
  | 64 | `usage` | the command line was not accepted, or asks for nothing |
  | 65 | `bad_script` | the script has an error; for a prompt, standard input too large or not UTF-8 |
  | 66 | `no_script` | the script file or the prompt's standard input cannot be read |
  | 69 | `unavailable` | the server is not there, or will not take the request as it is (a spent quota or balance is `quota_spent`) |
  | 70 | `internal` | tongs failed inside: a defect |
  | 73 | `cant_create` | the state directory or the starter config file cannot be written |
  | 74 | `output` | the output cannot be written |
  | 75 | `try_again` | the server failed for now or limited its clients and the run's retries did not get past it, or the session is open elsewhere |
  | 76 | `protocol` | the server sent bytes that are not an OpenAI chat stream |
  | 77 | `no_permission` | the server refused the key |
  | 78 | `config` | a setting does not fit: state directory, key, model, config or project file, terminal, the engine a saved session last ran on |
  | 79 | `incomplete` | `tongs run`: the answer is not whole (cut, empty, not a normal stop) or the run stopped at its own bound (`--max-turns`, the slip and repeat guards); `tongs doctor`: the tool question's answer was cut by its length limit, so the check could not judge it |
  | 80 | `refused` | `tongs run PROMPT`: the answer is whole, but a call was refused (it would have asked, a deny rule, plan mode) |
  | 81 | `timed_out` | `tongs run PROMPT`: `--timeout` ran out; the run and the tool it had running were stopped |
  | 82 | `frozen_restore` | `tongs run PROMPT`: a command changed a frozen path and tongs could not put it back |
  | 129 | `hung_up` | SIGHUP: the chat or the run was cancelled first |
  | 130 | `interrupted` | SIGINT, likewise |
  | 131 | `quit` | SIGQUIT, likewise |
  | 143 | `terminated` | SIGTERM, likewise |

  A signal outranks the rest; a timeout outranks an incomplete answer; 80 is only for a whole answer, since a run that
  stopped at a bound did not finish the work whatever it refused (`headless::report`, one total match).
- **`tongs run PROMPT`** (M1): the chat's tool loop with no terminal. The same owners build it (the work folder, the
  protected places, the tools, the MCP servers, the session and the compaction policy: `chat.rs` hands them over), and the
  loop is the core's `Session::prompt`; what a terminal gave the chat is replaced: the approver answers every ask with the
  named refusal `needs_approval` (§7.4's gate is the one decision for both), output is the final text on stdout and one
  row a call on stderr (or `--json`, the events and a `result`), and the run is bounded by `--max-turns` (500, the
  harness's limit, with one more request at the limit, §6.2), `--timeout` (the run is stopped at the instant the model's `deadline` notes speak of: the core's one `Deadline`, §6.2, "The time limit"), the guards and the signals. The session it writes is the chat's, so `tongs chat -c`
  and `tongs run -c` go on from it with one prefix (a test pins it). A reopened session goes on where its journal says it
  last ran, by the one function the chat uses (`Basis::continue_on_last`): a flag that names the engine, the address or
  the model moves it and writes the `engine` entry as `/model` does, and an engine the config file lost or cannot use
  now is the refusal `session_engine_unavailable` (78) where the chat draws a row. An entry made for an address holds
  the engine that served, never the URL, so a start that gives an address alone asks the engine that answers there
  (`Basis::engine_left_for_another`, once connected): the same model, it goes on and writes nothing; another model, or
  a start on an engine of the file, is that refusal in a run and a row in the chat, which goes on at its own address
  and writes the entry. A `command` entry a chat left is in the request through the core's projection and is never
  run. A run that ends with a non-zero exit says, before the summary line, what its tool calls changed in the work
  folder (`partial_result`, from the events' tool calls that returned, never a scan; shell and MCP calls only
  counted), and the `result` object's `changed` key holds the same with every path.
  **What reaches a terminal.** Text the model, a tool or the disk chose is never written to a terminal as it came: the
  chat's screen passes every span through `tongs_tui::clean` (a control character, C1 included, is shown as its symbol; a
  bidirectional override as U+FFFD), a tool call's row on stderr is the chat's own row (so the same), a path in a
  refusal is written out by `printed` (`\u{1b}`), and the final text of `tongs run` and `tongs run -p` is written out the
  same way when standard output is a terminal (the line feed and the tab stay) and exactly as it is when it is a pipe or
  a file, where a script reads it (`printed::Stdout`, read once in `main`). `--json` writes JSON, whose strings escape the
  C0 controls and not DEL, the C1 range or the bidirectional overrides; on a terminal each of those is written as its
  `\uXXXX` escape (`Stdout::json_line`), which a parser reads back as the same string. The `--events` lines, which
  `tongs run -p` and `tongs run --script` write to standard error, are written out the same way on every stream
  (`printed::stderr_json_line`): standard error is a run's own stream, read at a terminal or from a captured log as
  often as through a pipe, so its lines are written out without asking whether a terminal is there
  [m: `tests/events_escape.rs`, a pipe and a pseudo-terminal, 2026-12-12].
- **`tongs chat`** (M1): `--endpoint` or `TONGS_ENDPOINT`; the v0 tools over `--work DIR`, asked in the terminal.
  `ctrl+o` lists the other saved sessions, priced against the chat's engine; `enter` opens one in the chat's place.
  A `write` or `edit` approval shows the file as it is against what the call would leave, as a unified diff.
  A session that never asked anything is left out of both session lists.
  After a move, a row under the next run's meter says what its first request re-read, beside the bound quoted for it.
- **`tongs sessions [list]`** (M1): one line a session, read as `Harness::sessions` reads it, with no engine.

### 11.3 ACP (M2b)

Not built. There is no `tongs acp` and the `agent-client-protocol` crate is not a dependency; the table is the design.

Through the `agent-client-protocol` crate (Apache-2.0); names read from its schema's `src/v1/{agent,client}.rs`
@13c0c31. M2b pins the crate and checks this table against it.

| ACP | tongs |
|---|---|
| `initialize` | `loadSession`; prompt content of text and `resource_link`, which every agent takes [r: the review, `agent.rs:4737`]; images and audio refused by name (`unsupported_content`) |
| `session/new` (`cwd`, `mcpServers`); `session/load`, `session/resume` | `new_session`, `cwd` the work folder's root, MCP servers not connected (below); `open_session`, with and without replaying the path |
| `session/prompt` → stop reason | `prompt` → `end_turn`, `max_tokens`, `max_turn_requests` (the turn limit, §6.2), `refusal`, `cancelled` |
| `session/cancel`; `session/list`, `close`, `delete`; `session/fork` | the run's token; store operations; off until `unstable_session_fork` is stable in the pinned crate |
| `session/update` | events (§12): message and thought chunks, `tool_call`, `tool_call_update`, `usage_update`, `compaction_update`, `notice` |
| `session/request_permission`; `fs/*_text_file`; `terminal/*` | the `Approver`; `read` and `write` through the client when offered; unused in v0 (§7.4) |

`notice` and `compaction_update` go only to a client that declared `session.notices` and `session.compaction` [r: the
review, `client.rs:135-147`, `:693-694`]; to others a refused MCP server is an `agent_message_chunk` naming
`mcp_not_connected`, and a compaction a `tool_call` "Compacting". Extension methods: `_tongs/tree`, `branch`, `switch`,
`compact`, `job/start`, `job/status`, `cache/view`, `caps`, and the notification `_tongs/outcome`.

MCP servers: `tongs chat` starts the servers the person's config file lists and gives their tools to the
session (`docs/mcp.md`, "In `tongs chat` and `tongs run PROMPT`"), as the client in `tongs-core` (`tongs_core::mcp`) allows.
Servers come only from that file. The `mcpServers` of ACP's `session/new` stay not connected: there is no `tongs acp`
command yet, and a server a client hands over would be a program started on the client's say-so, which needs its own
decision about who may start what.

### 11.4 The terminal UI (`tongs-tui`, M1b)

`tongs chat` is a terminal UI in its own crate, a pure function of the core's events: `Msg = Event | Key | Paste |
Resize | Tick(Instant) | Focus`, `reduce(&mut State, Msg) -> Vec<Effect>`, `view(&State, &mut Buffer)`, and
`commit(&State) -> Vec<Line>` for what is final and goes to the terminal's own scrollback. Time enters only as `Tick`;
I/O and timers live in a thin runtime outside. A recorded event log replays to the same screen, which gives the
snapshot tests, a demo mode and resume (the same function over the journal's events).

- **Inline main, full-screen overlays.** The conversation stays in the terminal's scrollback (native selection, copy
  and search keep working); the tree, the approval diff and the session list are overlays on the alternate screen.
  Mouse capture is off outside overlays.
- **A committed line is never touched again.** A streaming message becomes final in pieces: a block ends at a blank
  line outside a fence, and one that outgrows the live region is cut where the rest renders the same, never inside an
  inline span. Streamed in any chunking, the rows written to the scrollback equal the rows of the finished text rendered
  at once, and a test asserts it after every delta. A marker whose closer has not arrived (`**`, a backtick) is hidden
  from the tail and its row is not committed before it closes, so raw markup never flashes.
- **What only tongs shows.** A reuse meter: the share on the status line, and a row when a turn fell below its floor (reused against re-read tokens, with the verdict's name as
  the cause); a branch as a visible fork rule in the transcript; the tree as a breadcrumb at every width and an overlay
  where each node carries the price of switching to it (tokens to re-read; seconds once the engine's rate is a fact);
  a resume card that says what was restored, what the engine keeps and what it will re-read, and from the two whether it
  is warm (warm while it keeps at least as much as it may read again: a design value, so the word agrees with what a
  person waits through; the session list and the opening's billet read the same rule).
- **One grammar for waits and refusals.** Every wait names what is waited for and how long so far; every refusal names
  its reason and the next step (§12). One clock drives all motion, with a reduced-motion setting.
- **Liveness is a type, never a flag** (the todo checklist, §7.11). A list is *live* only while a run is going and the
  model wrote or confirmed the list in that run; that is one state of the running turn (`RunTodo`), which ends with the
  turn, so when no run is going there is no live checklist and no moving mark by construction. The live checklist is
  plain rows docked above the status rule, below every other part of the live region: it gives way first, takes the
  streaming answer's last row never, and at most five rows; while a card waits for the person it is not drawn, since the
  card is the one thing to read, and nothing works on the person's turn. Every way a run ends, in the same frame, takes the checklist
  away and writes at most one committed row to the transcript: `✓ todo  4/4 done`, `todo: 2 left` (the model ended the
  run), or `todo: stopped at "…" · 2 left` (anything cut it off: the person, a limit, a failure; the word is `stopped`
  and the row is dim, with no mark that reads as activity). A list carried into a later run, a reopened session or
  another branch *rests*: it is never drawn as a checklist; one dim row says it is there when a run starts with items
  left, and `/todo` draws a resting `doing` item as paused (`(stopped)`). The doing row's mark is the screen's one ember
  when no other live row holds it, and its still form otherwise.
- **Terminal manners.** Diff-only output inside one synchronized update a frame, capped near 60 a second; a painted
  background means one of two things: this row is selected, or this is a block of content (the person's message, a code
  card, a diff row and its hunk header). Nothing else is painted, a live row least of all; outside TrueColor, and with
  `show.surfaces` off, nothing is painted and every state stays readable by glyph and weight. Default colours plus
  ANSI-16 with accents in RGB, light or dark read from the terminal; resize re-emits from state after a debounce;
  bracketed paste; OSC 52 copy and OSC 8 links (web and `file:` addresses as they are, a path as `file:///…` from the
  work folder with its line as `#L12`, the file on a tool's row, and a whole web address in plain text: `link.rs`); input normalised to NFC and the real cursor kept at the caret, so Korean
  and other composed input lands where it is typed.
- **Stack** (each MIT or Apache-2.0): `pulldown-cmark` with our own renderer and the `unicode-*` crates in `tongs-tui`,
  which draws its own bytes; `crossterm` in `tongs-cli` for raw mode and input events only; tests with `insta`
  snapshots at several sizes in dark and light and a `vt100` emulator for the inline bytes. Not taken: `ratatui` and
  `syntect` (the first design named them), a termwiz backend (a WTFPL dependency), image rendering, a sidebar of
  lists, a plugin system, a vim mode.
- **Acceptance.** Snapshots of every screen from 80×24 down to 20×3; a replayed log renders byte-identical; a frame
  under 1 ms on the 100k-token transcript [design value]; a hand check of Korean input on four terminals, recorded.

## 12. What a person sees

- **The first token is the engine's.** Between `prompt` and a request's first byte tongs renders and writes, nothing
  else: no probe, no extra round trip. Deltas reach the event stream as they arrive; the sync comes after the answer.
- **tongs's own time per model turn has a budget** [design value]: at most 5 ms at the 99th percentile over 50 turns,
  on a path of 100k tokens (about 400 KB of message bytes), in the test profile, with `MemStore`. Behind it [d]: a turn
  copies the body once (400 KB), hashes only its new messages (the chain is incremental), parses an answer of a few KB
  and serialises a few small entries, all far under 2 ms. `tongs-core/tests/overhead.rs` measures it on the fake,
  which stamps each answer's last byte and the next request's first byte; with a host tool that returns at once, the
  gap is tongs's. The `DirStore` sync is printed beside it, not budgeted: it is the disk's. **What the budget stands for
  is counted in the default run, and the time is run on request**: `tests/overhead.rs` and `tests/loop_overhead.rs`
  assert, on a 400 KB history, that a turn asks the store for its own entries and nothing else (no read of the
  journal, no cut, one `append` an entry and the closing sync) and that every request sends the history's messages as
  the very bytes made when their entries were written; those hold at any load. The p99 against the budget is the
  `#[ignore]`d tests of the same files, which print p50 and p99 and fail past ten times the budget, on a quiet
  machine. `just budgets` runs every wall budget of the workspace, one test at a time (`cargo test --workspace --
  --ignored --nocapture --test-threads=1 inside_the_budget`: the `#[ignore]`d tests of `overhead.rs`,
  `loop_overhead.rs` and `tree_overhead.rs` and the SSE decoder's one-byte-chunk test, each named `…inside_the_budget`).
  The CI workflow has no step for it: a wall budget does not gate, since a time is what a machine did on one run.
- **Every wait has an event**: `request_sent { reread_estimate, first_token_limit }`, then `first_token`; `retry { why,
  attempt, of, after, cause }`; `approval_needed { plan }`; `call_started`, `call_progress { elapsed, output_bytes }` each second
  [design value], `call_finished`; `break { why, reread_estimate }` before a compaction; `restoring { tokens }` (M3).
- **Every refusal has a name and a next step**: an error's `Display` is `<name>: <what> — <next step>`, printed by the
  CLI as is and sent by ACP as the error's message. `locked`: close the session in the other client, which
  the refusal names by its process when the lock file does (`open in another client (process N)`; `tongs sessions`
  reads it meanwhile), or go on in another session (`tongs sessions` lists them). `held_here`: the lock file names
  this process's own token (§3.5), so the holder is this process (another handle of the session is still open in it;
  a handle that was dropped has let the lock go, § 3.5): close the other handle.
  `busy`: wait for `run_ended`, or cancel.
  `nothing_to_resume`: send a prompt.
  `context_full`: compact, or branch earlier. `context_not_sent`: the same three where nothing is left to compact. `not_a_branch_point`: §6.1's kinds. `outside_work_folder`,
  `not_granted`: grant the folder. `no_home`, `other_home`: write the path out in full (§7.4). `unreadable`: try another model. `live_gate_closed`: §15.4.
  `no_state_dir`: pass `--state-dir`. `cannot_see`, `unsupported_image_format`, `image_too_large`, `image_header_damaged`,
  `image_not_whole`, `no_blob_store`, `too_many_images`: the result of a `read` that cannot show or keep its image (§4.2).
  `images_need_sight`: the path holds images and the engine takes none: switch back or branch before the first.
  `image_refused`: the server said in its own words that it takes no images, on a 400 or a 500 (§4.2; any other 400 keeps
  its class and text, and gains one hint, and a 500 of other words is the engine's failure). `image_unavailable`: a blob
  cannot be had for a request: `missing` (the store looked and found none), `damaged`, `not_loaded` (this process has not
  read it, or has let it go) or `over_bound` (§3.1).
- **The events**, one enum: the waits above; `run_started`, `text_delta`, `thought_delta`, `turn_ended { usage, floor,
  verdict, speed }`, `run_ended { stop }`, `run_failed { error }`; `summary_again { why, usage }` (`why`: `called`, `cut`, `marked`, `short`), `compacted { entry, summarized, kept, usage }`,
  `compaction_stopped { refusal }` (§8); `images_let_go { count, carried }` (§3.4); `budget_lifted { turn, cap, thought }`; `call_planned`, `slip`, `repeat_blocked`; `checked
  { entry, check }` (§7.10); `received { entry, from, offset, text }`, `inbox_refused { offset, bytes, cause, name }` and
  `posted { call, turn, text }` (§7.8, §7.9); `fast_path_refused
  { action, name, fallback }`; `pinned`, `pin_refused`, `evicted`, `spilled`, `restored`, `budget`; `job_progress`,
  `item_done`; `journal_repaired { bytes, blobs_removed }`, `lagged { dropped }`; a `call_finished` that returned images
  lists them (format, size in pixels, bytes of the file) and never their content. Not built: `restoring`,
  `fast_path_refused`, `pinned`, `pin_refused`, `evicted`, `spilled`, `restored`, `budget`, `job_progress` and
  `item_done`. `tongs run --help` prints the kinds that are, with their fields.

## 13. What the library holds and what a host keeps

In tongs: the loop and its limits, the engine seam, the tool trait with its plan, approve, run shape, the `Journal`
trait, compaction (§8), the sort job's core, and the keeper, as spills keyed by (session, EngineId). In the host that
links it: launching the engine, texts and tool specs, policies (behind `Approver`), the mover, undo and folder grant, web,
desktop and app tools, attachments (as `user` entries).

## 14. Asks of the engine

What tongs needs and bloomery v0.4.6 does not expose. **Ask 1.** A `/props` `cache` object (prompt cache on or off,
budget, state size, checkpoint kind, restore form, named states and files, slot sharing) and the serving backend:
today the cache identity is "never in /props" (`crates/serve/src/engine.rs:1480-1484`) and CUDA and Metal answer one
`build_info` (`api.rs:2931`). **Ask 2.** A fork that names its follower's role (`tool`): the probe appends a user
message (`fork.rs:607`). **Ask 3.** Where reuse stopped and why, in every request's `timings`. **Ask 4.** The slot
that served a chat request (`id_slot` in its `timings`), for spills under `--parallel` > 1. **Ask 5.** Delta files
(`docs/serving.md:1014`, "not done"). **Ask 6.** Portable state bytes: a file's header holds the model's first-shard
path and the card's name (`:929-932`). **Ask 7.** Parallel branches from one prefix: V4.1's slots share no K/V
(`docs/support.md` note 53) and the Mac's take turns (note 64). **Ask 8.** An error code that names an unreadable call,
in the HTTP body and the stream's error event alike: today `error.code` is the status and the case is told by its
message (`crates/serve/src/api.rs:1762-1764`, `:6049-6056`).

## 15. Testing

### 15.1 The fake server (`tongs-fake`, for tests and measurements)

An in-process OpenAI-compatible server with scripted replies and a real prefix model, so the prefix test is not
circular. It renders each request into units (a header unit for `tools` and `chat_template_kwargs`, one unit a message,
canonical JSON; one token per 4 bytes of a unit [design value]) and holds a sequence, the last prompt and its answer's
unit. A configured `ReuseModel` (§4.3) turns the units shared with what it holds into `cached_tokens`; an echo option
drops past runs' reasoning or shortens the answer's unit; `displace()` drops the held sequence as another client would.
Replies: text with reasoning, calls, cut streams, in-stream errors, HTTP errors with `type`, `code` and `Retry-After`,
a slow first token, malformed calls; counts as `usage`, as `timings` only, or none. It answers `GET /v1/models`,
records each request's body and each answer's bytes, and stamps both ends (§12). A request whose client disconnects
mid-stream leaves the prompt and the deltas sent as the held sequence. Profiles: `plain` (no reuse, `cached_tokens`
0), `slot` (one held sequence, counts in `usage` and `timings`), `hosted` (`Granular`, counts in `usage` only),
`bloomery` (`slot` with bloomery's in-stream error shape and `timings.cache_refused`; M3: the cache routes). `slot` and
`bloomery` are checked against real servers: `tests/shapes` holds what bloomery 0.4.6 and `llama-server`
(llama.cpp `b13129`) answered to the same requests, and `tests/fake/shapes.rs` replays them on the fake and compares
structurally (keys, kinds, event order, the protocol's constants, the relations of the cache counts), naming every
difference it accepts; `plain` and `hosted` are the fake's own choices, unverified. A body the captured servers refuse
(not JSON, no `messages`, a wrong type) is a 400 in their shape and uses no reply. It follows every library rule (R2,
R16).

**Pacing.** A reply is sent as fast as the socket takes it unless its script says otherwise. `Reply::after(d)` holds the
whole response, its head included, for `d` (the model is thinking): a stream, a whole body and a scripted error alike.
`Reply::paced(d)` puts `d` between each two deltas of a stream (the model is speaking slowly): the role event and the
first delta leave together, and the finish, usage and `[DONE]` events leave with the last delta; a whole body has no
deltas, so it is not paced. Both waits are tokio's, and neither changes a byte of what is sent.

**The command** (`tongs-fake`, a binary of the same crate, built by `cargo build -p tongs-fake` and in no release
archive): the same server as a process, for a measurement or a fault test of something that hosts `tongs chat` and
needs a model that says the same thing every time.

    tongs-fake --script FILE [--loop] [--port N] [--profile plain|slot|hosted|bloomery] [--until-stdin-eof]

It listens on 127.0.0.1, on a port the system picks unless `--port` names one, prints one line (`http://127.0.0.1:PORT`)
once it accepts connections, and serves until SIGINT, SIGTERM or, with `--until-stdin-eof`, the end of its standard
input; it then ends with status 0. A request past the script's last reply is a 500 whose error code is
`script_exhausted`; with `--loop` (`FakeBuilder::looped`) the script starts again at its first reply and never ends. The
command keeps no request or answer text (`FakeBuilder::without_texts`), so a long run does not grow with them. A wrong
command line is exit 64, a script file that is not the format 65, one that cannot be read 66, a port that cannot be
bound, or a server that can accept no more, 69, each with a line on standard error.

**The script file** (`--script`) is JSON: an object whose `replies` is the list of replies, one a chat request, in
order. A reply is an object, and every key is optional: `text` and `reasoning`, the answer's two strings; `tool_calls`,
a list of `{"name", "arguments", "id"}` where `arguments` is JSON (sent compact, an object's keys sorted) or a string
(sent as written, which is how a script spells malformed arguments), and an absent `id` is `call_R_C` for call C of
reply R; `end`, which is `finish` (the default), `cut` (the connection drops after the deltas) or `stall` (the deltas,
then silence on an open connection); `error`, `{"status", "message", "retry_after_s"}`, an HTTP error (400 to 599) that
is the whole reply, so it stands beside `after_ms` only; `after_ms` and `chunk_ms`, the two waits of "Pacing" in
milliseconds. An unknown key is refused by name, so a misspelt one is not a silent default.

```json
{
  "replies": [
    {"text": "The sea is wide.", "reasoning": "A short answer.", "after_ms": 400, "chunk_ms": 30},
    {"tool_calls": [{"name": "shell", "arguments": {"command": "ls"}}]},
    {"error": {"status": 429, "message": "slow down", "retry_after_s": 1}, "after_ms": 100},
    {"text": "It stops he", "end": "stall"},
    {"text": "The line dro", "end": "cut"}
  ]
}
```

In order: an answer that starts after 400 ms and then sends a delta (eight characters) every 30 ms; a call of `shell`
with the id `call_2_1`; a 429 with `Retry-After: 1`, sent after 100 ms; an answer that stops mid-word and holds the
connection; one that stops mid-word and drops it.

### 15.2 The prefix test (from M0)

The prefix test is in two halves (`--test prefix`):

- **Within a run.** Every scenario test hands its recorded bodies and its journal to one check: (1) the header's bytes
  are equal through a series; (2) each list extends the previous list plus the previous answer, compared with the bytes
  the fake sent (content, reasoning, argument strings), never re-rendered by tongs; after an off-path answer it repeats
  or extends the previous list; the grown last user message (§4.3) is the one exception; a job's items extend its base
  (§10); (3) every other change matches a `header` entry with its `why`.
- **Across versions.** The bodies each script in `tests/scripts/` sends on the fake, with its scripted replies, are
  committed under `tests/golden/<script>/`, one file a request, and compared byte for byte. A change to them (field
  order, escaping, the merge rule, a new field) fails until the same change bumps the wire version, adds a
  `PREFIX_MOVES` entry `(version, reason)` and re-records the goldens: this catches a uniform change of the wire.

### 15.3 Scripts and acceptance

**The script format** (`tongs run --script`, `tests/scripts/*.txt`): one directive a line; `#` lines and blank lines
are skipped; the text runs to the line's end, with `\n` for a newline and `\\` for a backslash. `system TEXT`: the
header's system text, once, before the first `user`. `settings JSON`: the render settings, likewise. `user TEXT`: a
run with this input. `cancel N`: the next run is cancelled by its token after N text or reasoning deltas. `resume`:
`resume_run`. Any other line, or `system` or `settings` out of place, is a named error with its line number.

```
# tests/scripts/m0.txt: the M0 script (design §15.3).
system You are terse. Answer in one sentence.
user Name one primary colour.
user Name a second one.
cancel 3
user Describe the sea in three sentences.
resume
user Thank you.
```

Live, the model answers. On the fake, `tongs-cli/tests/m0.rs` holds one scripted reply a model turn and runs the script
once per `ReuseModel` with the matching configured fact. The five lines are `no_floor` (no earlier request),
`met`, `not_reported` (ended `cancelled`, no counts), `met` (the `resume`: an exact repeat of the cancelled list, so
c = P; its floor is P − slack under `LiveAppend`, P − 1 under `MessageStarts`, 0 under `Whole`) and `met`. Then
three variants of the `resume` line: a `LiveAppend { slack: 1 }` fact against a fake running `Whole` is `missed` under
`--exclusive` and `unknown` without; `displace()` before it makes it `unknown`; with no fact every line with counts is
`no_floor`.

**Fourteen tasks** (designed, not built: there is no `tests/tasks/` and no `--test tasks`), each a script and its
check; `TONGS_LIVE=1 TONGS_ENDPOINT=URL cargo test -p tongs-cli --test tasks -- --ignored T4` would run one. A task
where the model's calls reach `shell` would run only in the VM lane.

| # | task | check | from |
|---|---|---|---|
| T1 | sort a folder into folders by kind | moves match the plan; the file lists differ by them; undo restores (sha256) | M3 |
| T2 | label 300 notes with the user's labels | answers inside the enum; agreement with a hand-labelled file | M3 |
| T3 | sort again after 10 new files | unchanged files skipped by key; only new ones asked | M3 |
| T4 | question a folder of notes | the files named are the files holding the keyword | M2a |
| T5 | a long document kept across days | the resume restores; `cached` covers the spilled tokens | M3 |
| T6, T7, T8 | a table from the web; research with sources; a dead link | cells against a known table; every cited URL was visited and the quoted words are on the page; one failed step, then a source that answers 200 | M4 |
| T9 | a receipt photo to JSON | not v0 (images) | — |
| T10, T11 | drive a desktop app; app settings by words | the file the app saved holds the sentence; the setting changed and the answer names the model | M4 |
| T12 | 100 turns, one planted fact | the fact survives compaction | M2b |
| T13 | two documents, two questions | each answer cites its document | M3 |
| T14 | switch the model and come back | one spill per (session, EngineId); the return restores | M3 |

### 15.4 The gates

The default suite (`cargo test --workspace`, CI) runs on the fake only; `shell` runs fixed commands in a temporary
directory. **Live tests** (`tongs-cli/tests/live.rs`) are `#[ignore]` and each first checks `TONGS_LIVE=1` and
`TONGS_ENDPOINT`, failing by name (`live_gate_closed`) without them. **VM tests** are designed and not built:
`tongs-cli/tests/vm.rs` and `tests/tasks.rs` do not exist, and no code reads `TONGS_VM_GUEST` or fails with
`vm_guest_only`. The design: every test in which a model chooses commands lives in `vm.rs`, is `#[ignore]` and first
checks `TONGS_VM_GUEST=1`, which only the lane's guest sets; and the test harness refuses to start a session that lists
`shell` on an engine other than the fake outside the guest. Until then the rule is held by review (`AGENTS.md`): no test
lets a model choose a command.

### 15.5 The VM lane

Model-chosen commands are verified in a disposable Linux guest, never on a developer's machine. `tools/vm/run.sh` runs
on a Linux host with KVM and drives a qemu guest; `tools/vm/remote.sh` runs it on such a host over ssh. The guest mounts
nothing from the host and holds no credential, agent or host environment; an egress rule loaded in the guest keeps its
network closed, open to loopback and the model endpoint only, or (for a first build's crate fetch) open. The runner
copies the tree in, builds and tests there with `TONGS_VM_GUEST=1` (`cargo test --workspace --offline`, with the
arguments given after `--`; the VM tests of §15.4 are not built, so today it runs the workspace's own suite in the
guest), copies the journals out and resets the guest. A red in the lane is a red; it is opt-in, not in CI.

## 16. Milestones

| M | delivers | acceptance |
|---|---|---|
| M0 | the wire function and profile; the linear journal (append, sync, repair, lock); the `OpenAi` adapter; floors and verdicts from configured facts; cancellation by token and by drop; `resume_run`; the prefix test with goldens; `tongs run` | `cargo test --workspace`, holding `-p tongs-cli --test prefix` and `--test m0`, and `-p tongs-core --test overhead`; `TONGS_LIVE=1 TONGS_ENDPOINT=<bloomery> cargo test -p tongs-cli --test live -- --ignored m0`, and the same on `llama-server`: one line a model turn, `no_floor` without a fact |
| M1 | tree, heads, branch and switch, `view_session`; the fact store; `tongs doctor --save`; `tongs chat`; `tongs sessions` | `cargo test --workspace`; `tongs doctor --save` on both endpoints, then the live m0 test with the probed facts: every line `met` or `unknown` |
| M1b | `tongs-tui`: the inline chat, the reuse meter, the fork rule, the tree overlay with prices, the resume card | `cargo test -p tongs-tui` (snapshots, replay); the recorded hand check |
| M2a | the loop with tools, `shell` tested on fixed commands; approval; the work folder; retries and the unreadable-call retry | `cargo test --workspace`; the tasks command with `T4` on both endpoints |
| M2b | compaction; `tongs acp`; the VM lane's model-chosen tests | `cargo test --workspace` (with `--test acp`: a client runs a prompt with a permission round); `T12` on both endpoints; `tools/vm/remote.sh test -- --test vm -- --ignored` green |
| M3 | the `Bloomery` adapter (pins, budget, spill, restore, files, sweep); jobs with scores; the kill check | the tasks command with `T1 T2 T3 T5 T13 T14` on bloomery; `cargo test -p tongs-cli --test kill -- --ignored` (§17) |
| M4 | the desktop app links tongs-core; its web, desktop and app tools are host tools | in the app's repository, its tasks test with `T6 T7 T8 T10 T11` (the same scripts through its host tools) |

Built: M0, M1, M1b, M2a and the compaction of M2b, and an MCP client that no milestone named. Not
built: `tongs acp`, the VM lane's model-chosen tests, M3 and M4. An acceptance cell that names `--test
acp`, `--test vm`, `--test tasks` or `--test kill` names a test that does not exist.

## 17. Kill condition

Not run: the check belongs to M3, which is not built, and `--test kill` does not exist.

At M3, on one bloomery endpoint and model, tongs runs against a baseline harness that sends plain OpenAI requests (no
cache path, no spill) on T1, T2, T4, T5 and T12. The cache path has not earned its place if (1) tongs passes fewer of T1,
T2, T4 and T12 than the baseline (T5 is out of this count: the baseline has no spill path, so it cannot pass it), or (2)
tongs's summed re-read tokens on T1, T2 and T5, where the cache path differs, exceed half of the baseline's. On a plain
`llama-server`, tongs's re-read on T4 and T12 above 1.1 × the baseline's is a defect to fix before M4 [thresholds:
design values].

## 18. Claims checked

Beside §5.1 and §10: **"79 % of a sort item's wall is the re-sent call turn"** is derived from a 2.84 s item on an
unstated seat [r, d]; not a target. **"V4.1's fork rewinds the live slot"** is not in the engine's docs at v0.4.6; the
owner's reading. **`id_slot`** is a llama-server lever bloomery refuses
(`docs/serving.md:95-98`). **"The Mac checkpoints at each message start"** holds for the live session
(`docs/mac.md:364-366`); a host-cache entry restores whole (`docs/serving.md:457-458`).

## 19. Decisions most open to attack

**D1** The journal is the truth, heads included; engine states are evictable copies (§3, §5). **D2** The series rule is
at the message level; a floor comes only from typed facts and the slot's held sequence; a shortfall is attributed or
`Unknown` (§4.3). **D3** Facts per EngineId, never per URL, each with its source (§4.2). **D4** Pin only job bases and
post-compaction roots, inside the room (§5.2). **D5** Failed calls stay on the path; rewinding is a user action (§6.4).
**D6** Tools fixed per session; grants as user-role notes; no late system message (§7.6). **D7** A job's base is built
for the job (§10). **D8** tokio; `BoxFuture` traits; cancellation by token, a drop stated and tested at every await
(§6.2). **D9** ACP outside; tree, job and cache views as `_tongs/*` methods (§11.3). **D10** One JSONL journal per
session (§3.5). **D11** Reasoning goes back as received, frozen per series (§3.4). **D12** Consecutive user messages
merge (§3.4). **D13** An effectful call is journaled as started before it runs and its result after, each synced
(§6.2). **D14** Model-chosen commands run only in the VM guest; `shell` gets an allow-listed environment (§7.5).

## 20. Decisions taken

- **A job's base leaves out the chat history** (D7): so it forks cleanly and every item shares it; a fact from the chat
  goes in the task text.
- **`shell` is in v0 under the approval hook; model-chosen commands run only in the VM guest** (D14): the owner's tasks
  need a shell, and the guest keeps those commands off a developer's machine.
- **No text-protocol tool-call parser in v0**: native calls and the constrained retry cover the reference engines; a
  parser per model format is a prefix risk with no engine to test it on.
- **The kill thresholds stay**, with T5 out of the pass count: a baseline with no spill path cannot pass a task that needs a spill.
- **JSONL, one journal a session** (D10): SQLite adds a second format and migrations for no query v0 needs.
- **Public enums stay exhaustive until 1.0** (R14): a new variant must break every match, so it is handled.
- **tokio is the only runtime**: Tauri 2 and the ACP crate run on it [u]; a second runtime doubles the cancel surface.
- **No pins of branch points**: the prompt cache restores at a checkpoint below a branch (§4.3), and a pin there buys a
  guarantee, not speed (§5.1).
- **No two-request constrained step, no `choice` entry, no `_tongs/cache/pin` or `unpin`**: a second request a call for
  a gain no engine has shown; jobs keep enum scores (§10); pins are the policy's, and `cache/view` shows them.
- **M2 splits into M2a and M2b**: the loop, tools and retries need fixed commands alone; compaction, ACP and the lane's
  model-chosen tests each need a long run or a guest.
