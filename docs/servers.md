# Servers: the first run and attaching to one

## First run

tongs does not start a server. It talks to one that is running and speaks the OpenAI chat protocol
(`/v1/chat/completions`); the next section says how to attach to the two it was checked on, and to a hosted API.

```
$ tongs run --endpoint http://127.0.0.1:8080 -p "say hello"   # the answer on stdout, a line of counts on stderr
$ tongs chat --endpoint http://127.0.0.1:8080                 # the chat
$ tongs config --init                                         # writes a starter config file; `tongs config` shows it
```

- The `tongs run -p` line is the check that the address is right: it needs no terminal and no config file. Its stderr
  line has the columns `turn prompt cached reread floor verdict end`; `tongs run --help` explains each. When its
  standard input is not a terminal it reads that input to the end first, so a script that leaves input open waits:
  redirect it (`< /dev/null`).
- `tongs chat` needs a terminal. With `TERM` unset, empty or `dumb` it is refused as `dumb_terminal` (exit 78).
- `tongs config --init` writes a file with one engine for a server on this machine and one for a hosted API (its
  address and model name are placeholders to replace), and never over a file that is there. Then `tongs chat` uses the
  file's default engine, and `tongs chat --engine hosted` the other. See `docs/config.md`, "The config file".
- A new chat starts in the mode `ask`: every write and every command asks first (`docs/permissions.md`).

## Attaching to a server

The server's address is the first of these that is set: `--endpoint`; `$TONGS_ENDPOINT`; the `endpoint` of the engine
the file's `default` names. `--engine NAME` picks the engine instead, and then `$TONGS_ENDPOINT` is not read at all
(the full rule is "What wins" in `docs/config.md`). To an address whose last part is a version (`/v1`, `/api/v4`) tongs adds
`/chat/completions`; to any other address it adds `/v1/chat/completions`. Start the server as its own documentation
says; tongs does not start or stop one.

- **`llama-server` and `bloomery-serve`.** The repository keeps what both answered to the same requests, and the
  adapter is read against those answers: `bloomery-serve` 0.4.6 and `llama-server` at llama.cpp commit `79fb30779`
  (`/props` `build_info` `b13129-79fb30779`), both captured on 2026-12-09 (`tests/shapes/README.md` names the builds,
  the model and the flags). `tongs run --help` gives both the same reuse rule, which an engine of the config file writes
  as:

  ```
  "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true }
  ```

  `live-append:1` says the server keeps the last sequence it read and reads at least one token of it again.
  `--exclusive` says tongs is the only client of the server: with other clients a request below its floor is `unknown`
  and not `missed`. Set it only when it is true. The verdict of each request says whether the rule held: `met`, or
  `missed` when the server reused less than the floor.
- **Without `--reuse`** every verdict with counts is `no_floor`: `tongs run` still prints `cached` and `reread` as the
  server reported them, and judges nothing. The other forms of `--reuse` are listed by `tongs run --help`.
- **`llama-server --no-reasoning-preserve`.** On one machine with one model (`docs/records/2026-12-12-servers.md`, R4), five
  sessions of three prompts with tools on a `llama-server` started with that option each had a `missed` request, 6 of 39
  judged, always the first request after a new prompt; five sessions with the option on (the default at that commit) had
  0 of 38. The record infers the cause from the journal, not from the server's code. If you see `missed`, look at the
  server's options first.
- **The context window** is the window the server loaded for the model. tongs reads it from `/props`
  (`default_generation_settings.n_ctx`; `llama-server` and `bloomery-serve` declare it) and, where `/props` names none,
  from Ollama's `GET /api/ps` (`context_length`, only while the model is loaded; a model named without a tag is `latest`
  there, as Ollama's API documents, and no other tag) and, for a model it lists without one, `POST /api/show`
  (`serving_context_length`, the limit Ollama's configuration declares without loading the model, so the warning and the
  `doctor` row say declared, not loaded), then from LM Studio's `GET /api/v1/models` (`loaded_instances[].config.context_length`). With no
  `context` in the engine's entry the chat uses that number. With one above what the server loaded, the start (the
  chat's first row, and the standard error of `tongs run PROMPT`) is one warning with both numbers and where the loaded
  one was read, and for Ollama the fix on the server side (`OLLAMA_CONTEXT_LENGTH`, or `PARAMETER num_ctx` in the model's
  Modelfile, then load the model again): tongs plans against the loaded number, because the server refuses or
  silently cuts what is over it. A configured number below the loaded one stands. A server that names none is said
  unknown once, and the configured number stands. With the window known, the status line shows how full the context is
  and the chat can compact by itself. The window is read once, when the engine connects, so a model Ollama has not
  loaded then stays unknown for the session. `docs/config.md`, "The config file", has the rule.
- **Counting before sending, and the refusal.** Where a server offers `POST /v1/chat/completions/input_tokens`
  (`llama-server`'s `input_tokens` route, `bloomery-serve`), a request is counted once the last prompt's count is within
  `COUNT_MARGIN` (8192 tokens) of the compaction line, at most one count before each turn and 2 seconds each (an ask again
  inside the turn, after a compaction, is not counted a second time); a count over the line compacts first, so a request
  over the loaded window is not sent. The first request of a session has no earlier prompt to be near the line with, and
  a request that grows by more than the margin between two counts is not counted: the server's own refusal meets it.
  Whether an engine counts is the engine's own fact: after `/model` the engine moved to is asked on its own route, and
  one moved away from keeps what was found. A count route that answers `404`, `405` or `501`, or `200` with a body that
  is not JSON, with no `input_tokens` number, or with `input_tokens: 0` (a request holds at least its header's tokens),
  will answer so every time: that is named once — one row in the chat, one line on the standard error of `tongs run`, a
  `context_counted` event in `--json`; `doctor` shows it too — the engine is asked no more, and the last prompt's count
  is the estimate on that engine until tongs exits (a resumed session asks once again). A count that times out, cannot
  connect, is cut mid-body or answers any other status (`5xx`, `429`, a refused key) is the estimate for that turn only,
  named each time, and the next request near the line is counted again. A request refused as
  too long (`400`, type `exceed_context_size_error`, with `n_prompt_tokens` and `n_ctx` where the server sends them) is
  named with both numbers, compacted once and sent again inside the same turn; a second refusal ends the turn with
  `context_full`. An answer with no text that ended at `finish_reason: "length"` while the last prompt is within the
  margin of the window gets the same naming and the same single retry inside the turn (`--max-turns 1` still asks
  again, and the empty cut is no turn of its own and does not count as a cut); a second one ends the turn with
  `context_full`.
- **The thinking budget** (a cap on thinking in tokens, sent under `reasoning_budget` by default or under the engine's
  `budget_field`) is asked for when something says the server takes one, and tongs asks for `medium` (4096 tokens,
  `docs/config.md`, "Keys of an engine") when no effort is set. Four things can say it, in this order: the engine's
  entry sets `"effort_field": "reasoning_budget"` or `"budget_field": "<name>"`; a fact kept for the engine says so (kept
  by `tongs doctor --save`, or by an earlier start's probe, below); the server's `/props` declares `"reasoning_budget":
  "request"` (read at each start, no request of its own); or the one probe below got a 2xx answer.
  What the two captured servers declare (`tests/shapes/*/03-props.body`): neither names `reasoning_budget` (`bloomery-serve`
  0.4.6 has `thinking_off`; `llama-server` has `supports_reasoning_effort` in `chat_template_caps`), and a hosted API has no
  `/props`. So on those a start by `--endpoint` alone probes the server, once: before its first turn, `tongs chat` and
  `tongs run PROMPT` send one request of one answer token (`"max_tokens":1`, the message `Say ok.`, no tools, streamed, with
  `"reasoning_budget":4096`, or the engine's `budget_field`), and wait for it at most 10 seconds. What the answer says is
  kept for the engine (its address and model) in the state directory, where `tongs doctor --save` keeps its facts, so no
  later start probes again:
  - **2xx:** the server did not refuse the field, which gives no sign it read it (a server may accept and ignore an unknown
    field). Each request asks for the budget via that field from then on, and tongs states only what it did and that
    the 2xx gave no sign it was read (`thinking_budget_asked: 4096 (medium, 2xx unconfirmed)`): in a chat the last
    line of `/config`, in `tongs run` a line on standard error. Set
    `budget_field` in the engine's entry if the server reads another name.
  - **400 or 422:** the server refused the field. Nothing is sent, the refusal is kept as the fact `refused`, and the start
    says so once (`thinking_budget_refused: …`). An `--effort low|medium|…` is then refused naming why. `tongs doctor
    --save` probes again and undoes a kept refusal.
  - **Anything else** (401, 403, 404, 408, 429, a 5xx, no answer in 10 seconds, a server that cannot be reached, a cut
    stream): nothing is kept and no budget is sent, one row says so (`thinking_budget_unknown: …`), and the next start probes
    again. It never fails a start that asked for no effort, which asks once and waits for nothing more.

  **A start that was asked for an effort**, by `--effort` or by the `effort` of its engine's entry, cannot go on without an
  answer. So a server that is only busy (429, 502, 503, 504, 520 to 524, 529, 530 or a lost connection) is asked again by the rule a run's
  requests have (the bullet on a server that says "not now", below): after 1, 2, 4, 8 and 16 seconds and for a `429` once
  more after 30, or after the server's `Retry-After`, the last time within 75 seconds, and each is given 10. `tongs run`
  says each wait on standard error (`rate limited · retry 1 of 6 in 1s`; not with `--json` or `--quiet`) and `tongs chat`
  on one line before it opens, and `ctrl+c` ends it at once. A `--timeout` then counts from this
  question: a wait that the time left cannot hold is not begun, and a server still silent at its end is exit 81. The effort
  is never dropped: where the server settled nothing, the start ends before its first turn as `effort_unsettled`, naming
  what it answered, exit 75 (69 when it is gone or the quota is spent); after a 401, 403 or 404 it ends as
  `bad_value`, exit 64, or for the entry's `effort` as `config_bad_value`, exit 78.
  A `/model` move asks once.

  The probe is not sent where an entry names `effort_field` or `budget_field`, where `--effort off` was given (it has no
  budget to ask about), or by `tongs run -p`, `--script` and `tongs config`. To turn it off, set `TONGS_ASK_BUDGET=off` (or
  `0`, `false` or `no`) or `"ask_budget": "off"` in the config file; the variable wins. With it off, a start asks for a
  budget only where something else says the server takes one, says so once where it sends none (`thinking_budget_unknown`),
  and refuses an `--effort` naming why. To have the budget without any probe, name an engine in the config file that takes
  it (and set `budget_field` if the server reads a name other than `reasoning_budget`), and start with it:

  ```
  "local": { "endpoint": "http://127.0.0.1:8080", "effort_field": "reasoning_budget" }      # tongs chat --engine local
  ```

  A hosted API is asked as any server is, or its entry says `effort_field` (`reasoning_effort`, `thinking`) or it gets no
  effort. `-p` and `--script` ask for no effort and send what they always sent.
- **A server that serves several models** is refused as `model_ambiguous` until you pass `--model NAME` (or `model` in
  the engine's entry).
- **A server that is not ready** is named by what it is doing, with its own next step, never by a bare status. While
  it loads its model (`llama-server` and `bloomery-serve` answer 503 `unavailable_error` "Loading model" until it is
  loaded), `tongs chat` shows one live line, `tongs: ADDRESS is loading the model · 48 s`, and opens by itself when the
  server is ready; `ctrl+c` (exit 130) or `ctrl+d` (exit 0) stops waiting, since the chat has not taken the terminal yet,
  and the line says so (`(ctrl+c or ctrl+d quits)`) when the terminal is wide enough, else `(ctrl+c quits)`. On Windows there is no `ctrl+d` watcher, and
  the line says `(ctrl+c quits)`. When the server's 503 body names a step or counts bytes (`bloomery-serve` does: `phase`,
  `bytes_done`, `bytes_total`), the line adds them (`· 48 s · load 12.5 of 31.4 GB`); the server's words are written out
  (no control character reaches the terminal), a count past its total reads as the total, and a narrow terminal drops the
  way out first, then the bytes. A line typed while it waits is kept and is the composer's when the chat opens. `tongs run` says it once on
  standard error (not with `--json`, `--quiet` or `--events`) and waits as long as the transport waits for a silent
  server (ten minutes), or `--timeout` seconds when that is shorter. A server that answers 503 `unavailable_error` with
  `Retry-After` is `busy` (exit 75), and one that answers 401 or 403 is `key_refused` (exit 77): neither is waited for at
  the start, and when `--model` names the model the start goes on without the list, so the request meets the refusal
  itself (a busy one is the next bullet's, a refused key is `http_401`). Any other refusal stays the generic
  `http_<status>`. `tongs doctor` names the same three. The loading words are the two servers' own (`llama-server`'s are
  in `tools/server/server-http.cpp` at the commit `tests/shapes` names); `tests/shapes` holds no loading answer. This
  wait is for the start alone: it ends when the server first answers its model list, and no time in it counts toward
  the first-token time of the first request. A 503 that comes back to a request (a server that loads again, or is
  busy) is the next bullet's retry policy, never this wait.
- **A hosted API** is an engine with the API's base address (the one that ends in its version, as `/v1`), a `model`,
  and `key_env`, the name of the environment variable that holds the key: the key is never a flag and never in the
  file. `https` is supported. `--model` names the model to ask for: a server that lists several is refused as
  `model_ambiguous` without it. tongs does not use `HTTP_PROXY` or `HTTPS_PROXY`, and it sends the whole request, `AGENTS.md` and
  the files the model read included, to the engine you configured (`SECURITY.md`). The same two lines as for a local
  server, with the key kept in the environment:

  ```
  $ export EXAMPLE_API_KEY=...        # your key; the name is yours, and only the name goes on the command line
  $ tongs run --endpoint https://api.example.com/v1 --model MODEL-NAME --key-env EXAMPLE_API_KEY -p "say hello"
  $ tongs chat --endpoint https://api.example.com/v1 --model MODEL-NAME --key-env EXAMPLE_API_KEY
  ```

  Without `--reuse` the verdicts are `no_floor` (see above). A key the server refuses is `key_refused` when it refuses
  the model list and `http_401` when it refuses a request, exit 77 either way, and says to pass the variable's name with
  `--key-env`.
- **A server that says "not now" is waited for.** A request answered before any output with `429` or `529` (a hosted
  service limiting its clients) or `502`, `503`, `504`, `520` to `524` or `530` (the last six are
  a proxy's word for a service that failed behind it) is sent again: a request-rate `429` up to 15 times, after 1, 2,
  4, 8 and 16 seconds, then a fixed 30 seconds for each of ten more (331 seconds in all), and the rest up to five times
  after 1, 2, 4, 8 and 16 seconds (each moved up to 20 % either way), or after the `Retry-After` the server gave, in
  seconds or as a date, when that is 60 seconds or less; past the fifth retry of a request-rate `429` a `Retry-After`
  under 30 seconds waits the 30, so the ten retries always cover 300 seconds. Under a `--timeout` a request-rate `429`
  is asked again past the 15th retry too, every 30 seconds while the wait and 30 seconds more fit in the time left. A
  compaction's summary request keeps the five retries for every status. A `429` whose body says the quota or
  balance is spent (z.ai codes `1309`, `1113` and `1314`, OpenAI `insufficient_quota`) is not retried, in a turn or in a
  compaction: it ends `quota_spent`, exit 69, and says to renew or top up. A z.ai usage limit that resets at a time its
  message names (`1308`, `1310`, `1316` to `1321`) ends the same way, and says to run again after the time the server
  names. A lost connection is retried the same way once the run has been answered; a server that was never
  reached fails at once (`connect`, exit 69). A stream that began is sent again in three cases: the connection is cut before the answer's end (not with
  `--script` or `-p`, which measure the server: there a cut ends the run); it ends in an `error` event
  that names a load (code `429`, `502`, `503`, `504`, `520` to `524`, `529`, `530` or `1305`, or type `rate_limit_error` or `overloaded_error`), or it
  says nothing for `idle_timeout` seconds (300; `--idle-timeout` on `tongs run PROMPT`) after its first piece; a keep-alive comment, an empty chunk or a usage chunk is the server speaking and counts as something. The text
  the failed attempt streamed is dropped, the request is the same bytes, and no call runs twice, since a call runs only
  from an answer the journal holds. Any other error in a stream ends the run, the session saved up to
  there. One silence stays open in this release: a server that sends its response head, or a first piece with no text,
  and then nothing is waited for until `--timeout` or a signal, because tongs cannot tell it from a cold prompt still
  being read (the first-token limit exists only for an engine whose prompt rate is recorded). Each wait is shown:
  `rate limited · retry 2 of 15 in 4s` (for a request-rate `429`; `of 5` for the rest; past the 15th the count is the
  retries made and those that still fit) in the chat's status row, one
  line on stderr in `tongs run` (`--quiet` hides it), a `waiting` event of `kind` `retry` in `--json`, and `retries`
  and `retry_wait_ms` in the `result`. The retried request is byte for byte the first, so the cache prefix and the
  journal are what they would have been without the wait; `--timeout` counts the waits, and `esc`, `ctrl+c` or a signal ends
  one at once. When the retries run out the run ends `rate_limited` (429 request-rate, 529) or `engine_unavailable` (the
  rest), exit 75, with the server's own message and the next step; a `Retry-After` over 60 seconds is not waited for,
  and the run says how long the server asked.
- **A model that answers with nothing is asked once more.** An answer that ends with `stop` and holds no text and no tool
  call (a model that reasoned, then stopped) is kept in the journal off the path and sent in no request. The run asks
  again in the same turn, after a note that says the last answer held neither text nor a tool call, and goes on if the
  answer is readable. A second empty answer in the turn ends the run: exit 79, and the line says it was asked again. A
  long thought (16 KiB or more) that ended this way is kept instead, unless it would not fit the known window or the
  session sends no reasoning: some hosted endpoints end a thought in mid-sentence with `stop`, so the thought is sent
  back with the note and the model goes on from it, up to 2 times in a row. It goes back as an assistant message with
  empty `content` and the thought in `reasoning_content`. For a server that refuses such a message, set
  `"reasoning": "drop"` in the engine's entry. That leaves the reasoning of every turn out of the requests, not only such
  a thought, and only a new session takes it: it does not free a session that is already refused. A server whose chat
  template drops past reasoning gains nothing from the kept thought. The re-ask counts as a turn toward `--max-turns`
  and as a request in the speed figures. It is shown: one row in the chat, an outcome line of `tongs run` that ends
  `empty:asked`, and the same word on `turn_ended` in `--json`.
- **A router in front of several providers is pinned to one.** A router such as OpenRouter serves one model name from
  several providers and picks one for each request. A prompt cache belongs to a provider, so a request that lands on
  another one reads the whole conversation again, and tongs's verdict for it is a miss it cannot explain. An engine
  entry's `extra_body` adds the router's own field to every request, and `budget_field` names the place the router reads
  a thinking budget:

  ```json
  {
    "default": "openrouter",
    "engines": {
      "openrouter": {
        "endpoint": "https://openrouter.ai/api/v1",
        "model": "qwen/qwen4-35b-a3b",
        "key_env": "OPENROUTER_API_KEY",
        "budget_field": "reasoning.max_tokens",
        "extra_body": { "provider": { "only": ["modal/fp8"], "allow_fallbacks": false } }
      }
    }
  }
  ```

  Each request then carries `"reasoning":{"max_tokens":N},"provider":{"allow_fallbacks":false,"only":["modal/fp8"]}`
  before `stream`, the same bytes every time ([config.md](config.md#extra-request-fields)). The numbers of that route,
  all from requests the operator made by hand and with a build that had these fields, none made by tongs's tests: an
  exact repeat of a prompt of about 10,800 tokens reported 0 cached tokens with no pin, and 10,752 of 10,801 with it;
  with the pin and the `reasoning` object, three benchmark tasks passed three of three, all 36 chat requests were
  answered by the one provider, 435,328 of 509,112 prompt tokens were reported cached, and 32,348 of 38,030 completion
  tokens were reasoning [r: the operator's requests, 2026-12-16]. Not known: what this router does with the `-1` tongs
  sends for no cap (the `max` level, and the one request after a thought the budget cut) [u]. `tongs doctor --engine
  openrouter` sends the same fields, so its `cached` and `reuse` rows are of the pinned route.

## Cache release

`bloomery-serve` (from 0.4.12) keeps a session's prompt-cache states and holds a slot for it after the last request,
until its own rules drop them. A server whose `/props` declares `"cache_release": 1` or a later version (`cache_release`
and the route are its contract, `tongs-cache-release.md` in the bloomery repository) is sent two things, and every other
server neither; tongs reads the number with the rest of `/props` and never tries the route to find out.

- **`cache_key` on every chat request of a session**: 32 lowercase hex digits, 128 bits, the same on every request of
  the session, after a reopen and on every branch, and another for another session. It is not the session id: it is
  derived from the session's random ids, its id and its first entry's (SHA-256, cut to 16 bytes), so it is in no journal
  and a session made by an older tongs has one too. It is written after the other fields and before `stream`, in no
  digest, and not to the count route (`/chat/completions/input_tokens`); a server that declares no `cache_release` gets
  the same bytes as before, so the wire version is unchanged.
- **One `POST /cache/release` with `{"cache_key":"…"}`** when the session is done with: at the end of every
  `tongs run PROMPT` (an answer, an error, `--timeout`, `ctrl+c` or SIGTERM, or any failure once the session is open),
  after its jobs are stopped, and in `tongs chat` on quit, `/new` and opening another session when the engine's entry
  says `cache_release = "end"` ([config.md](config.md#every-key); off by default, so `tongs chat -c` finds the cache
  warm).
  Never during a turn. tongs waits at most 2 s for the answer and does not ask again. A release that fails is one dim
  row in the chat; in a run it changes neither the result nor the exit code. One that let something go is one dim row
  too, `released this session's cache on the server: 3 states (179 MiB), 1 slot` (and `N busy slots when its request
  ends` for slots the server releases later), and `tongs run`'s closing line on standard error has the same words after
  `released`; an answer of zeros (nothing was held, or it was released already) says nothing. `tongs run --json` puts
  the answer's counts in the result as `released` (`states`, `slots`, `host_bytes`, `slot_positions`, `gave_back`,
  `pending`), `null` when nothing was asked or the request failed.

## Seeing the server

`tongs server` prints what the configured server reports now, read-only, and `/server` in the chat shows the same
reading in the transcript, for the engine the chat is on at that moment (after `/model` it reads the new one). Neither
sends a model request. The first row, `endpoint`, is the address that was read. Each route is a section. A section the
server does not offer says `not offered` (the server answered 404 or 501), one it refuses says `refused (401)`, one that
is still loading its model says `loading`, one that cannot be reached says `unreachable: ...`, and one whose body does
not parse says `unreadable: ...` for that section only. Nothing is invented: a field the server did not send is `—`.
Every string the server sent is written out before it is printed (a control character shows as `\u{1b}`), and a row
is cut to 80 display columns with `…`.

The routes are asked at the same time under one bound of 10 seconds, and `ctrl+c` ends a reading at once. A route that
answered 404 or 501 is not asked again by a later `/server` or watch tick of the same engine. The two Ollama routes
are asked only when `/props` did not answer: `/api/version` first, once, and `/api/ps` only if it answers.

What each section shows, and where the field is named (fetched 2026-12-14):

- `/health` — `status`. llama.cpp's server README: `{"status": "ok" }` once the model is loaded, and a 503
  `{"error": {"code": 503, "message": "Loading model", "type": "unavailable_error"}}` while it is loading
  (<https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md>).
- `/props` — `model_alias`, `model_path`, `build_info`, `default_generation_settings.n_ctx` as `n_ctx`,
  `total_slots`, `chat_template_caps.supports_tools` and `.supports_parallel_tool_calls`, `modalities.vision` as
  `vision`, `is_sleeping`. The README lists `total_slots`, `model_path`, `chat_template_caps`, `modalities`,
  `build_info` and `is_sleeping` (same page); `model_alias` and the two `supports_*` keys are read from a captured
  llama-server b13129 answer (`tests/shapes/llama/03-props.body`).
- `/slots` — per slot `id`, `is_processing` (shown as `processing` or `idle`), `n_ctx` and `next_token.n_decoded` (same
  README, "GET `/slots`", and the capture `tests/shapes/llama/04-slots.body`). Neither source has a field for the
  tokens a slot holds, so none is shown. An entry with no `id` is not a slot: `N entries unreadable`.
- `/metrics` (llama-server needs `--metrics`) — only the series the README table names are labelled: `llamacpp:prompt_tokens_seconds`,
  `llamacpp:predicted_tokens_seconds` (tokens/s), `llamacpp:prompt_tokens_total`, `llamacpp:tokens_predicted_total`,
  `llamacpp:requests_processing`, `llamacpp:requests_deferred` and `llamacpp:n_tokens_max` ("High watermark of the
  context size observed", shown as `context size high watermark`). Every other series is counted in `other metrics`
  and is in the JSON by its full name and labels. A line with a timestamp is read without it; `NaN`, `Inf` and
  `Infinity`, with or without a sign and in any case, are shown as they are. A number is read from its first 19 digits
  and one power of ten, which may not pass 22 either way (the exponent and the digits behind the point together): up to
  2^53 in those digits the value is the nearest double, and past it, as a server that prints 17 digits does, it is within
  one unit in the last place. So `0.000001` and `61.508333333333326` are read as numbers, and `1e-30` and `1e30` are
  shown as the server wrote them (a string in `--json`). A line with no number, or one that repeats a series, is counted
  in `N lines unreadable`; after 4096 lines the reading stops
  and a row says so.
- bloomery-serve's `/cache` — `ram.limit_bytes`, `ram.used_bytes`, `ttl_s`, and per entry `id`, `kind`, `tokens`, `state`,
  `name`, `pinned`, `age_s`, `ttl_left_s` (<https://github.com/midagedev/bloomery/blob/main/docs/serving.md>, "GET
  /cache"). `/cache/files` — its page of files, per file `file`, `loadable`, `reason`, and the `entries` it holds with
  their `tokens`. The documentation describes this answer in prose only; the shape was read from the server's source,
  `crates/serve/src/cachestore.rs` (`files_of`, `file_json`) in the same repository.
- a detected Ollama's `/api/version` (`version`) and `/api/ps` (per model `name`, `size`, `size_vram`, `context_length`,
  `expires_at`, shown as date, time and zone) (<https://docs.ollama.com/api-reference/get-version> and
  <https://docs.ollama.com/api/ps>).

```
$ tongs server --endpoint http://127.0.0.1:8080
endpoint  http://127.0.0.1:8080
health
  status  ok
props
  model_alias                   qwen3-8b
  model_path                    /models/qwen3-8b-q4_k_m.gguf
  build_info                    b13129-79fb30779
  n_ctx                         16384 tokens
  total_slots                   2
  ...
slots
  slot 0  processing · n_ctx 16384 tokens · n_decoded 57
  slot 1  idle · n_ctx 16384 tokens · n_decoded —
metrics
  prompt throughput            480 tokens/s
  ...
  other metrics                2 series not shown
cache
  not offered
...
```

`--json` prints one object on one line: `endpoint`, then one key a section (`health`, `props`, `slots`, `metrics`, `cache`,
`cache_files`, `ollama_version`, `ollama_ps`), each `{"state": "answered" | "not_offered" | "loading" | "refused" |
"unreadable" | "unreachable", ...}` with `data` when it answered, `status` when it refused and `detail` when it could not
be read. The `data` keys are the server's own field names (above); a list that held entries without an `id` carries an
`unreadable` count, and `metrics` carries `series` (every series by its full name and labels), `unreadable_lines` and
`cut_at_lines`. `--watch SECONDS` (1 or more) reprints the reading every SECONDS seconds until interrupted (`ctrl+c` exits
130).

Exit codes follow `tongs doctor` (`docs/doctor.md`): 69 when no route could be reached, else the code of the first
refusal (77 for a 401 or 403, 75 for a 408, 425, 429 or 5xx, else 69), else 75 when the model is still loading, else 0.
64 is a bad command line.

When the last turn's reuse was a miss, `/server` in the chat adds one line with what the server shows about the slot
now: from `/cache` the slot entries (`s0 idle, 10 tokens held, 10m00s left`), else from `/slots` each slot's state. Only
what the server sent; no cause is guessed.

## Which servers and models it was run against

Source: [`records/2026-12-12-servers.md`](records/2026-12-12-servers.md), runs R1 to R4 and R6. 2026-12-12; R1 to R4
with tongs 0.1.0 (commit `637b712172e9`, built from source on aarch64 Linux), R6 with `b48cb2c8a`; one NVIDIA RTX 5090
(32 GB) on another machine, reached over a TCP forwarder; the model is Qwen4-35B-A3B in the `UD-Q4_K_XL` quantization; one
server at a time, one request at a time. A request is judged only where a reuse floor exists, so the first request of a
session is not.

The server builds, as the records in this repository name them. `llama-server` is three builds, and no other is recorded:

- **`b1-59b7165`: the runs.** llama.cpp master at commit `59b716523f1ba73be12a9f0f51eb4c072b7fa523` (2026-12-03), a CUDA
  build that was already installed on the GPU machine and was not built for these runs. R1 to R4 ran against it on
  2026-12-12: `tongs doctor`, the chat with tools under `--reuse live-append:1 --exclusive`, and the
  `--no-reasoning-preserve` sessions (`records/2026-12-12-servers.md`). The thinking-budget replays of
  `records/2026-12-12-thinking-budget.md` sent it a saved request the same day, with a script and not tongs as the
  client. tongs was not run against it again after commit `b48cb2c`.
- **`b13129-79fb30779`: the captured answers.** llama.cpp commit `79fb307792c43ed312ca512b27d16d77305c3a5f`, built from
  that commit as a CUDA build. `tests/shapes/llama` is what it answered on 2026-12-09 (the day of the `created` stamps in
  its bodies), and the adapter is read against it (`tests/shapes/README.md`).
- **Build `12774`: one measurement.** llama-server 1.1.0 at commit `171527522`: what it answers to an `image_url` part
  on a text-only model, measured on 2026-12-11 (`crates/tongs-core/src/engine/image_words.rs`). Nothing else is recorded
  of it.

`bloomery-serve` is 0.4.6 in the runs (`abc85f3b6ee7`) and in the capture (`9572620802ce`), and 0.4.7 (`648b5ef5-dirty`)
in R6.

| | `bloomery-serve` 0.4.6 (abc85f3b6ee7), MTP draft, 4 slots | `llama-server` b1-59b7165, 1 slot |
|---|---|---|
| `tongs doctor` (R1 to R4): exit, wall time | 0, 0.75 s (freshly started server) | 0, 4.19 s (first start), 1.02 s (again) |
| same: rows `usage`, `cached`, `tools` | all `✓` (2 calls in one turn) | all `✓` (2 calls in one turn) |
| same: row `reuse` | `✗ no_rule_fits` | `✗ no_rule_fits` |
| `tongs doctor --save` after the doctor fixes (R6, `bloomery-serve` 0.4.7 `648b5ef5-dirty`) | all five rows `✓`, `reuse` is `live-append:1`, 3331 tokens a second | not run |
| a chat with tools, `--reuse live-append:1 --exclusive`: the meter after each turn | 4 prompts: 90, 98, 98, 99 % warm | 3 prompts: 90, 98, 98 % warm |
| requests judged against the floor that missed it | 0 of 11 (the chat; its first request has no floor) | default flags: 0 of 38 in 5 sessions |
| same, `llama-server` started with `--no-reasoning-preserve` | not run | 6 of 39 in 5 sessions, each the first request after a new prompt |
| journal against the server's own log, per request (reread, reused, generated tokens) | 12 of 12 equal | 10 of 10 and 8 of 8 equal (two chats) |

What these runs do not show. One machine, one model and a few sessions each: not a benchmark, not a ranking of servers or
models. With the build of R1 to R4 the doctor's `reuse` row failed on both servers. On `bloomery-serve` the record traces
it to the probe: its first 32-token answer was all reasoning, so the extension request was not the sequence the server
held; sessions with the rule given by hand were judged `met`. Commit `b48cb2c` changed the probe and R6 passed, but R6 also
ran a newer server build, so it does not say which change mattered. `llama-server` was not run again, and the record gives
no cause for its failure. Only the `--no-reasoning-preserve` row has misses, and the record reads their cause as an
inference from the journal, not from the server's code.

Strata: [`records/2026-12-13-strata.md`](records/2026-12-13-strata.md). 2026-12-13; the released tongs 0.1.0 (x86_64
Linux) against Strata 0.2.30 (engine 0.1.73) serving Qwen3.6-35B-A3B `UD-Q4_K_XL` at 32K on one RTX 3060 12 GB under WSL2.
One tool task with `tongs run` ended with exit 0, six tool calls all parsed and applied, and the tests passing; the chat
started, answered and quit. Four things did not work as they should, all on tongs's side: the thinking budget went out as
`reasoning_budget`, a field Strata does not read, while tongs 0.1.0 said it was sent — Strata reads
`reasoning_budget_tokens` (and `reasoning_effort`), so configure a Strata engine entry with `"budget_field":
"reasoning_budget_tokens"` (for example `"strata": { "endpoint": "http://127.0.0.1:8080", "effort_field":
"reasoning_budget", "budget_field": "reasoning_budget_tokens" }`, or `"effort_field": "reasoning_effort"` for effort
levels; not yet re-run live against Strata); the doctor's `reuse` row fails although the server keeps the prefix; a session
continued with `-c` re-read about half its prompt; and the doctor's `tools` row passed once and was cut by its length limit
once.

Hosted models: the same record, run R5. 2026-12-12; tongs 0.1.0 (`9d3702136`, aarch64 macOS, CI release build) against
`https://openrouter.ai/api`. The task was one prompt, `tongs run "<fix stats.py's median for even lengths, add
test_stats.py with three asserts, run it>" --mode all`, with the sandbox on. The check ran outside tongs:
`median([1,2,3,4]) == 2.5`, `median([3,1,2]) == 2`, and the model's own test file exits 0.

| model | exit | turns | tool calls | independent check | cached of prompt |
|---|---|---|---|---|---|
| meta/muse-ember-1.1:free | 0 | 5 | 5 | pass | 10,820 of 14,086 |
| nvidia/nemotron-3.5-super-vl:free | 0 | 5 | 4 | pass | 0 of 14,706 |
| nvidia/nemotron-3-ultra-550b-a55b:free | 0 | 5 | 4 | pass | 0 of 15,438 |
| recursive/flint-v1.1:free | 0 | 6 | 6 | pass (one `shell` call `bad_arguments`, recovered) | 13,184 of 15,994 |
| liquid/lfm-3-1.7b:free | 0 | 6 | 5 | pass | 15,360 of 18,221 |

Each of the five finished the task and passed the check. Three more were not usable: `scaledown/toolcall:free` refuses a
request that has no tools (HTTP 400), `google/gemma-4-26b/31b:free` answered 429, and `nvidia/nemotron-3-nano-omni:free`
gave no answer in 90 s. One run each shows that the wire works against these models, not how good any of them is. In this
run the doctor's tool check wrongly failed for `meta/muse-ember-1.1:free`, whose answer it cut at 128 tokens; commit
`b48cb2c` gives that question room for 512 and reports a cut answer as not checked, and no run against a hosted model
since is recorded.

A hosted GLM-5.4 on its vendor's endpoint (z.ai, the OpenAI chat protocol) is what tongs's own development rounds have
run on since 2026-12-12: long sessions that read, edit and run commands in this repository. No count of those sessions
was kept, so this is a statement of use and not a measurement. On 2026-12-14 `tongs doctor --hosted-cache --save` was
recorded against that endpoint (`granular:4096:64` in 11 samples / 20 probe requests,
[`records/2026-12-14-hosted-glm54.md`](records/2026-12-14-hosted-glm54.md)), and `bloomery-serve` 0.4.7 was recorded
against `Qwen4-35B-A3B`, `Qwen3.8-Flash-Next`, and `DeepSeek-V4.1-Flash`
([`records/2026-12-14-local-bloomery.md`](records/2026-12-14-local-bloomery.md)).
