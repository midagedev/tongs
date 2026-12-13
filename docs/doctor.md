# Check your engine: `tongs doctor`

Before a first session, ask the server what it can do. `tongs doctor` reads what the server declares, sends at most four
small questions, one after the other, and says, for each thing it found or could not find, what tongs will do about it:

```
$ tongs doctor --endpoint http://127.0.0.1:8080
server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls yes · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · 2 calls in one turn
– budget  not declared: set "effort_field": "reasoning_budget" (or
          "budget_field") in the entry

tongs will:
  - offer its tools and run the calls the model makes
  - show what each request kept and re-read, from the server's usage, and judge
    it against a floor where a reuse rule gives one
  - with --save, limit the wait for a first token at 30 s plus 4 times the
    prompt's size read at 909 tokens a second (a long prompt reads slower than
    this short one), and give a reopened session's re-read its seconds as an
    estimate
  - with --save, price a session and its tree by live-append:4, and judge each
    request against that rule's floor
  - use the window of 16384 the server declares for the context meter and
    compaction, unless `context` in the engine's entry names another

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 909 tokens a second as this engine's facts
```

The transcript was run against `tongs-fake`, the stand-in server the tests use, so its numbers are the stand-in's and
yours will differ. A row is `✓` (it held, with the numbers it held on), `✗` (it was tried and failed, with the reason's
name) or `–` (the server did not report or declare it, or the check was not made and why: not tried, or an answer a
length limit cut, which cannot be judged). Nothing is guessed: a `/props` key the server does not declare is `not
declared`, and a stream count the server does not send is `not reported`.

- **What `not reported` means on each row.** None of these is a failure:
  - `cached` (`not reported`): the stream carried neither `usage.prompt_tokens_details.cached_tokens` nor
    `timings.cache_n` (with `timings.prompt_n`). The server may still reuse its cache internally, or it may not; tongs
    cannot observe it, so sessions record each request's verdict as `not_reported` and show no reuse meter.
  - `speed` (`not reported`): the stream carried no `timings` object. Tongs keeps no prompt rate, so there is no
    derived first-token limit (only the transport ceiling) and reopened sessions show no re-read time estimate; decode
    speed falls back to tongs's own clock (`~tok/s`).
  - `reuse` (`not reported`): the server reported no cached-token counts, so tongs cannot check prefix reuse or derive a
    rule from its answers. Session verdicts stay `not_reported` rather than `met` or `missed`.
- **What it asks.** First nothing: the model list and the server's `/props` (its name and build, its window, its slots,
  whether its template takes tools and parallel calls). Then four streamed requests, never at once, the whole run bound to
  one minute: a plain question (does the stream carry `usage`, does the server count cached tokens or send `timings`,
  how fast did it read the prompt), the same question again and once more with its answer and a follow-up (how much of
  the prompt it reports it did not read again, which gives the reuse rule: `live-append` when the repeat reuses and the
  extension holds up, or `whole` when the repeat re-reads all tokens because it lacks the first answer and the extension
  reuses the held sequence), and one question with one tool offered (does
  a native call come back with arguments that parse; two are asked for when `/props` declares parallel calls). The tool
  question may write 2048 tokens, room for a model that reasons first; an answer the limit still cut is `not checked`
  (`cut_by_limit`, with retry advice), never a failed call.
- **The exit.** 0 when the engine can run a tool session. Otherwise the named exit of what stopped it: 69 when the server
  is not there or the model never calls a tool (a model that writes the call out as text is named `call_as_text`), 75 for
  a server that is loading, busy or cut, 77 for a key it refuses, 79 when the tool answer was cut by its limit.
- **`--json`** prints one object with the same facts. **`--save`** writes the reuse rule and the prompt rate it measured
  as this engine's facts, source `probed`, so that the reopen card's seconds and the first-token limit come from them;
  without it nothing is written, and the last line says how to save. The rate is that of one short prompt (the first
  request's, or the tool question's when the first read under half as fast, as a server's first request after it starts
  does), and a long prompt reads slower per token, so the card's seconds are an estimate (`~`), and the first-token limit
  is 30 s plus four times the read of the request at that rate: an engine that reads a long prompt three times slower
  than the probe saw is not cut off while it is still reading.
  A server whose `/props` declares `"reasoning_budget": "request"` (it takes an integer `reasoning_budget` in each request,
  `-1` for no cap) is kept too, as the thinking budget the engine takes, source `declared`: the `budget` row passes, and a
  chat or run on that engine whose entry declares no `effort_field` sends `--effort` as a budget and, with no effort set, asks
  for `medium`. A start reads that declaration at its own connect, so `--save` is not what turns it on: the kept fact is for a
  later start of a build of the server that does not declare it. Any other word is shown as written and read as nothing
  declared. A server that declares nothing is probed, as a start probes it, by one more streamed request that is not one of the
  four above: one short message, one answer token, no tools, carrying the configured `budget_field` (default `reasoning_budget`) at 4096, for at most 10 seconds. The
  `budget` row says what came of it, always marked `–` (open, never `✓`) when unconfirmed: `unconfirmed` (asked for a budget of N via `<field>`, and the server answered 2xx with no sign it was read; set `budget_field` in the engine's entry if the server reads another name), `refused` with the status (400 or 422) or `not settled` with why (a key, a route, a busy
  server, no answer). `--json` carries it as `budget_ask` (with `status` `unconfirmed`, `refused` or `no_answer`, and `field`). The doctor probes whatever is kept, so `--save` undoes a refusal an
  earlier start kept, and it does not probe where the server declares a budget or `TONGS_ASK_BUDGET` (or `ask_budget` in the
  config file) is off. A start probes only where it has no other word, and keeps the answer by itself, so `--save` is not
  needed for it.

A server that is still loading its model, is busy or refuses the key is named, with the next step, by `tongs doctor`, by
`tongs run` and by `tongs chat`: see `docs/servers.md`.

## Which servers tongs has been run against

Each run is recorded in `docs/records/`, made from one real run of `tongs doctor` against the server: the server's build as
`tongs doctor` printed it on its first line, the date of the run, and the output pasted as printed. A record is not made
from the fake server tongs tests against, and not from a server that was not run. The first records are
[`2026-12-12-servers.md`](records/2026-12-12-servers.md): `bloomery-serve` 0.4.6 and `llama-server`, each with one model on
one GPU, and five hosted models through OpenRouter. With the doctor of that time the `reuse` row failed (`no_rule_fits`) on
both local servers. For `bloomery-serve` the record traces it to the probe: its first answer was all reasoning. Commit
`b48cb2c` changed the doctor (an answer cut by the limit is not judged, the tool question gets 512 tokens, the reuse check
replays the answers as a session does, and a first read slowed by a server's start is left out of the stored rate). The
same file holds R6, a run of `tongs doctor --save` with that doctor against `bloomery-serve` 0.4.7, where all five rows held
and `reuse` gave `live-append:1`. `llama-server` and the hosted models were not run again after the change, and the record
gives no cause for the `llama-server` failure.
