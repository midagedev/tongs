# What people running local models ask of an agent harness

A survey taken on 2026-12-14 to choose what tongs builds next. Three passes: the issue trackers of other harnesses, the
llama.cpp tracker, and community writing. It records the asks, where tongs stands on each, and the order we took from
it. Counts are keyword and title matches from GitHub search on that day, so they are rough weights, not totals.
Reactions and comments are given as `reactions/comments`.

## How it was taken, and its limits

- **Harness trackers.** 16 queries on each of 12 repositories (OpenCode, Pi, Aider, Cline, Roo Code, Continue, Goose,
  Codex CLI, Crush, Qwen Code, Gemini CLI, OpenHands) through the GitHub search API: about 1,200 unique issues, about
  35 bodies read in full, no comment threads. Hits about hosted APIs were dropped.
- **llama.cpp.** Issues, pull requests and discussions about `llama-server` raised by agent use, sorted mostly by
  comments. The search rate limit was hit once; the list is not exhaustive. What `llama-server` does today is taken
  from single threads, so every "not there" below is as of the thread, not verified against a build.
- **Community.** About 10 web searches and 31 pages: Hacker News threads, llama.cpp issues and discussions, blog posts,
  other trackers. Reddit threads could not be read. Quotes come only from pages that were fetched.
- Thin or missing: koboldcpp, exllama/TabbyAPI, MLX, model swapping. The Aider, Continue and Crush data is old.

## The asks, by weight

### 1. The whole prompt is processed again every turn

The largest complaint in every pass. A server's KV cache holds only for an identical prefix; one changed token near the
top means minutes of prompt processing on one GPU, where a hosted API would only show a larger bill.

Caused by the harness:
- anomalyco/opencode#23595 (16/8): a system note that moves between turns.
- anomalyco/opencode#19081 (24/16): reasoning text stripped from earlier assistant messages on replay, "the backend is
  then forced to reprocess the entire context from that turn forward on every subsequent turn".
- anomalyco/opencode#29672 (15/4): environment facts and the skills list in the system prompt lower the hit rate.
- A blog report of an attribution block added at the head of the system prompt, and one of tool order changing
  between turns.
- Summarising compaction rewrites the prefix (QwenLM/qwen-code#5760), and a short side request can take the main
  conversation's slot and replace its cache (llama.cpp discussion 13606, and a Pi extension's note on slot pinning).

Caused by the server, on hybrid and sliding-window models:
- ggml-org/llama.cpp#22746 (33/126), #21831 (30/53), #20225 (1/39; "about 8 minutes a turn at 15k context"), #19690
  (11/23), #19794 (0/33).
- Slot save and restore that is never reused on those models: #25913 (11/12), #28194 (open).
- Checkpoints held only in RAM, competing with the weights on unified memory: #20697 (63/22), #21690 (13/50).

Harness-tracker volume: about 11 issues, 51 reactions, 64 comments.

tongs today: a prefix that does not move, a reuse meter on every turn, the doctor's reuse probe. Not there: naming
where a prefix first changed and why, compaction that keeps the cache, slot pinning, use of a server's cache files.

### 2. The harness does not know the window the server really loaded

Ollama's OpenAI-compatible route ignores `num_ctx` and serves its default; LM Studio defaults small; a server started
with a smaller `-c` or more parallel slots has less room than the model card says. The prompt is cut without an error,
or the answer comes back empty with `finish_reason: "length"`, or the request fails with a 400.

- aaif-goose/goose#1253 (2/13), RooCodeInc/Roo-Code#7159 (8/11), anomalyco/opencode#40908 (11/3; "if the user changes
  the context size on the server, opencode doesn't know"), earendil-works/pi#9566 (4/10).
- ggml-org/llama.cpp#17284 (10/55): a 400 on overflow where the asker wanted truncation.
- Six or more independent community sources.

Harness-tracker volume: about 18 issues, 42 reactions, 124 comments.

tongs today: reads `/props`. Not there: the loaded window on Ollama and LM Studio, a loud mismatch line, a server-side
token count before sending, a named overflow.

### 3. Tool calls from local and small models fail

The largest class in the harness trackers: about 48 issues, 379 reactions, 632 comments. Calls arrive as bare text or
XML, inside the reasoning stream, or as stream pieces that are not valid JSON; the server's parser answers 500.

- anomalyco/opencode#20995 (48/39), #24316, #21034; QwenLM/qwen-code#124.
- ggml-org/llama.cpp#20193 (6/6) and #20650 (open): a 500 where the raw text was wanted; #22684 (4/20) and #21118:
  calls emitted inside reasoning; #20352, #22072: invalid JSON in streamed arguments.
- Community: the same call repeated until the turns run out.

tongs today: the doctor's tool probe, a repeat guard, compaction that refuses tool-call markup. Not there: recovering a
call from text or from the reasoning stream, a doctor row that names the template or parser cause.

### 4. Long prompt processing looks like a hang and dies on a fixed timeout

- earendil-works/pi#3715, cline/cline#9328, RooCodeInc/Roo-Code#7366 and #6570 (3/12), OpenHands/OpenHands#8768: a
  five-minute client timeout that cannot be raised.
- ggml-org/llama.cpp#22997 (6/32): the server ends prompt processing past 60 seconds; #17079 (7/14): show progress;
  pull request 34464 (open): notice a client that left during prompt processing.
- Community: a 16,000-token system prompt taking about 90 seconds on a Mac.

Harness-tracker volume: about 16 issues, 43 reactions, 126 comments.

tongs today: an idle timeout with retry. Not there: a limit derived from the measured prompt rate, progress while the
prompt is read.

### 5. Smaller asks

- Thinking tokens eat the output limit and the answer is empty (Ollama's `num_predict` default): mostly handled by
  tongs's effort and budget settings.
- Prompts too heavy for small models: cline/cline#5915 (60/62), #5924.
- Finding the served models without configuration: anomalyco/opencode#6231 (264/63). tongs already asks the server.
- Parallel subagents fighting over one slot: anomalyco/opencode#27110 (46/15). tongs has no subagents.
- Offline use: about 7 issues, 50 reactions, not read.
- Server asks not tied to one harness: the Responses API (ggml-org/llama.cpp#19138, 56/19), split prefill and decode
  (#21266, open, 24/35), effort passed through the Anthropic route (#30564).

Asks we expected and did not find: predicted outputs for edits, compaction done by the server.

## What a server can offer that tongs does not use yet

Read from the source and documentation of one server that implements the llama-server API with additions
(bloomery-serve), without running it. Each is new client work in tongs.

| capability | route or field | use |
|---|---|---|
| token count for a chat request | `POST /chat/completions/input_tokens`, `/tokenize`, `/apply-template` | count before sending |
| cache contents | `GET /cache` (per entry: tokens, age, time left) | say why a turn missed |
| named, pinned caches and cache files | `POST /cache/save`, `/cache/load`, `GET /cache/files`, `/slots/{id}?action=save\|restore` | keep the KV of a branch |
| timings | `timings.cache_n`, `cache_ms` | already read for the reuse meter |
| progress | `return_progress` → `prompt_progress` | today sent once, after the prompt is read |
| overflow | 400 `exceed_context_size_error` | name it with both numbers |

Not offered there: context shift (refused by name on purpose, since it breaks the prefix cache), `id_slot` other than 0.

## The order taken

1. The real window and a count before sending (ask 2). Any server.
2. Seeing the server: `/health`, `/props`, `/slots`, `/metrics`, cache contents, Ollama's loaded models, from one
   command and from inside a chat.
3. Tool-call recovery, and a doctor row that names the cause (ask 3).
4. Naming where the cache broke: compare this request's bytes with the last one's and say what moved (ask 1). First
   check: whether tongs replays reasoning text unchanged.
5. A timeout that follows the measured prompt rate, and progress where the server streams it (ask 4).
6. With a server that has named caches: the KV of each branch of the conversation tree kept, so a branch switch or a
   compaction does not reprocess. Needs a design first; the risks seen are cache memory running out and shared prefixes
   shorter than a checkpoint interval.

Server-side pairs for 3, 5 and 6 (raw text instead of a 500, progress during the prompt, pinned caches by name) should
keep llama-server's shapes where one exists, so other servers can take them.
