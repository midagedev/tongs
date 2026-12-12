# Records: a thinking budget for the first answer of an agent task, 2026-12-12

These are the runs behind the README's line on the thinking budget. T1 to T3 replay one saved request against
`bloomery-serve` (T1 also against `llama-server`), with no budget, with another temperature, and with a budget. T4 replays
the same request against a hosted copy of the same model. A replay sends the saved request body as it was and changes only
the field a table names. tongs was not the client: a script sent the body, so these runs show what the model does with the
request, not what a tongs session does. Every number is a single run on one machine, as run: a record of what happened, not
a benchmark. The saved requests and answers are not in this repository.

## The request and the instrument

- **Request A:** the first request of an agent run on this model, made by an earlier tongs build and saved as it was sent:
  5,090 prompt tokens, 2 messages, 7 tools, no sampling field and no thinking field. The task of that run asks for one HTML
  file with scripts, and the first `write` of that file falls inside the answer to this request. Each setting below sent it
  8 times, 4 at a time, to a fresh server on an empty card.
- **Judged per answer.** An answer is *anomalous* when it has any of these:
  - **a:** it stops with no text and no call (the reasoning ends in the middle of a sentence);
  - **b:** its first `write` is short (under 12,000 characters), lacks `</html>`, or has arguments that are not JSON;
  - **c:** a script block of the page that is not an import map or JSON and has no `src` fails `node --check` (Node v24), or
    holds a hex literal with a letter after it.
  A row can carry both b and c, so the kind counts can add up to more than the anomalous count. A first call that is not
  `write` (`list`, `shell`) is clean by this rule and is left out of the first-write counts.
- **What the instrument does not judge.** Syntax and completeness only. No file was opened in a browser or graded against the
  task, so a file that parses and closes may still be a poor one.
- **Servers, T1 to T3:** `bloomery-serve` 0.4.6 (`abc85f3b6ee7`, a CUDA build for sm_120a) with the MTP draft on unless a row
  says off, `--alias qwen4 --parallel 4 --slot-ctx 262144`; Qwen4-35B-A3B in the `UD-Q4_K_XL` quantization; one RTX 5090,
  power limit 600 W. The draft was asserted from the server's startup lines (`load draft=mtp`, `setup draft=mtp`) and from
  `draft_n` greater than 0 in every row. The server's own sampler applied, since the request carries none: temperature 0.8,
  top_k 40, top_p 0.95, min_p 0.05, a random seed for each request. All outputs of an arm were distinct.

## T1. No budget: the draft on and off, and another engine

| setting (A rows unless said) | n | anomalous | kinds a / b / c |
|---|---|---|---|
| `bloomery-serve`, draft on | 8 | 6 | 3 / 2 / 2 |
| `bloomery-serve`, draft off | 8 | 5 | 0 / 3 / 5 |
| `bloomery-serve`, draft off, the model file's own sampling (temperature 1.0, top_k 20, top_p 0.95) | 8 | 7 | not kept in this record |
| `llama-server` (commit `59b7165`), its own defaults, which are the file's sampling | 8 | 5 | not kept in this record |
| request B (the same kind of request, from another run), draft on / draft off | 4 / 4 | 3 / 3 | |
| `llama-server`, request B | 4 | 3 | |

- With the draft off the anomalies stay (5 of 8 against 6 of 8, one-sided Fisher p 0.50), so the draft is not the cause.
  Eight rows per arm cannot exclude that it adds a little: the note written before the runs said that a gap of 5 of 8 against 3 of 8
  would give p 0.31, and that telling 25 % from 8 % takes about 60 rows per arm.
- At the same sampling the two engines differ by 7 of 8 against 5 of 8 (p 0.285), which is no difference at n = 8. The
  record reads the cause as the model, its quantization and the request, not one engine.
- Kind a, the stop inside the reasoning, also happens with the draft off (1 of 12 across A and B).

## T2. Another temperature, draft on

Only `"temperature"` was added to the saved body.

| temperature (A rows) | n | anomalous | a / b / c | median reasoning characters | median decode tok/s per stream (server) |
|---|---|---|---|---|---|
| 0.3 | 8 | 5 | 2 / 3 / 1 | 71,587 | 137.1 |
| 0.6 | 8 | 6 | 1 / 4 / 4 | 61,782 | 125.8 |
| 0.8 (the draft-on row of T1) | 8 | 6 | 3 / 2 / 2 | 53,905 | 124.8 |

- Temperature is not the lever. A lower one lowers kind c (script errors: 1 of 8 at 0.3, 4 of 8 at 0.6, 7 of 16 at 0.8 and 10
  of 16 at 1.0, the last two pooled over two arms each), and does not lower the failure to write a whole file. At 0.3 the
  three first writes were 9,304, 2,944 and 9,798 characters, all short, and the three clean rows were `list` first calls.
- A colder run did not think less: the median completion was 24.8k, 25.2k and 24.9k tokens at 0.3, 0.6 and 0.8, and the
  reasoning characters rose with the cold (+33 % at 0.3, a weak signal at n = 8).

## T3. A thinking budget, draft on, temperature 0.8

The budget is the request field `reasoning_budget` (tokens). `enable_thinking: false` is the chat template's own switch,
sent in the template's render settings. The rows of "no budget" are the draft-on and draft-off rows of T1, run earlier on the
same configuration and not in the same sitting.

| setting (A rows) | n | anomalous | a / b / c | first call: write / list / shell / stop | clean first writes | Fisher p, fewer than 6 of 8 |
|---|---|---|---|---|---|---|
| no budget, draft on | 8 | 6 | 3 / 2 / 2 | 4 / 1 / 0 / 3 | 1 of 4 | |
| no budget, draft off | 8 | 5 | 0 / 3 / 5 | 7 / 1 / 0 / 0 | 2 of 7 | |
| `reasoning_budget` 4096 | 8 | **1** | 0 / 0 / 1 | 7 / 1 / 0 / 0 | 6 of 7 | 0.020 |
| thinking off (`enable_thinking: false`) | 8 | **0** | 0 / 0 / 0 | 5 / 1 / 2 / 0 | 5 of 5 | 0.003 |
| `reasoning_budget` 1024 | 8 | **2** | 0 / 0 / 2 | 6 / 2 / 0 / 0 | 4 of 6 | 0.066 |

| setting | median completion tokens, all rows | median reasoning characters | median request wall, all rows / write rows |
|---|---|---|---|
| no budget, draft on | 24,911 | 53,905 | 203 s / 230 s |
| no budget, draft off | 24,830 | 50,413 | 223 s / 237 s |
| `reasoning_budget` 4096 | 16,720 | 14,040 | 157 s / 162 s |
| thinking off | 10,485 | 0 | 89 s / 129 s |
| `reasoning_budget` 1024 | 12,694 | 3,809 | 122 s / 146 s |

- The three settings pooled: 3 anomalous in 24, against 6 of 8 (p 0.0021) and against 11 of 16 with the draft on and off
  together (p 0.0004). Clean first writes pooled: 15 of 18, against 3 of 11 (p 0.004). 4096 and thinking off cannot be ranked
  (1 of 8 against 0 of 8, p 0.50).
- The three kind-c rows are real code errors: `Unexpected token ';'` (4096), `Unary operator used immediately before
  exponentiation` and `Identifier 'VOLC' has already been declared` (1024). A second check with a different extractor
  (Python's `html.parser` and `node --check`) found the same 18 writes, the same 3 failures, and `</html>` at the end of
  every file. The written files were 22 to 34 KB.
- First answers that were not a write: 1 of 8 (4096, a `list`), 3 of 8 (thinking off: two `shell`, one `list`), 2 of 8 (1024:
  a `list`, and a `list` with a `shell`), 6 of 24 in all. The no-budget rows had 2 `list` calls in 16 and 3 stops.
- The budget does what it says. `reasoning_budget` was accepted with tools on all 16 requests (HTTP 200). The server cut the
  thought at the budget to the token (a 4096 row whose answer was only a `list` call ended at 4,138 completion tokens, which is
  4,096 and the call's 42; a 1024 row at 1,066 is 1,024 and 42), the thought stopped in the middle of a sentence, and the
  answer followed at once with no text before the call in 16 of 16. With thinking off, the reasoning was empty in 8 of 8 and
  no think tag appeared in any content; the prompt was one token longer (5,091), the template's system line reading
  `Reasoning effort is set to off.`
- Draft acceptance of the three settings was 0.81, 0.84 and 0.81 (0.71 with no budget). The server's decode rate for a stream
  was 99, 86 and 103 tokens a second (4096, off, 1024), lower than the no-budget runs' 125, because the write phase decodes
  slower than the thinking phase at the same batch; the cause was not read.
- Post hoc, computed after the runs and not a prediction: over the 31 first writes of the six no-budget arms of T1 and T2,
  the 5 clean ones had 37.5k to 50.2k characters of reasoning before the write, and none of the 23 writes above 51k characters
  (up to 91k) was clean (p 0.0003).
- The prediction written before the runs was 4 anomalous of 8 per setting (2 to 6); they measured 1, 0 and 2. The completion
  and wall predictions missed too, because they used one characters-per-token figure for the whole answer: measured, a written file is
  2.5 characters a token and the first 4,096 tokens of thought are 3.2 to 3.7.

**What these runs cannot separate.** Each lever cuts three things at once: the tokens of reasoning (about 18 to 19k down to 4k,
1k and 0), the context the write starts at (about 23 to 24k tokens down to about 9k, 6k and 5k), and the plan. Thinking off has
no plan and the cleanest writes, so a plan is not what makes a clean write; the length of the thought or the depth of the
context is.

**What was not measured.** Whether a file written after a 4k, 1k or no thought is good (it was not run or graded); another
temperature than 0.8; request B; a second seed; any effect on the end result of a whole task.

## T4. The same request on a hosted copy of the model

Request A (the saved answers report 5,090 prompt tokens in each of the 8) was sent to `qwen/qwen4-35b-a3b` through
OpenRouter, not streamed, with the model name replaced and nothing else changed: no budget field and no sampling field.
Eight replays, four at a time; the service chose the provider of each. The script that ran them calls the copy a
full-precision one; each provider's precision was not checked. Each row is as the script printed it, with the verdict of
the re-judging below.

| row | provider | first call | reasoning chars | file chars | `</html>` | scripts | completion tokens | wall | verdict |
|---|---|---|---|---|---|---|---|---|---|
| r00 | PrimeIntellect | write | 66,041 | 34,837 | yes | syntax error | 36,084 | 191 s | broken (c) |
| r01 | Makora | write | 68,663 | 3,295 | no | an import map only | 29,022 | 73 s | broken (b) |
| r02 | Darkbloom | write | 77,825 | 5,581 | yes | syntax error | 29,161 | 269 s | broken (b, c) |
| r03 | Makora | write | 84,325 | 1,583 | no | none | 30,274 | 158 s | broken (b) |
| r04 | Makora | write | 52,501 | 28,141 | yes | parse | 29,154 | 127 s | clean |
| r05 | DeepInfra | write | 46,064 | 25,108 | yes | parse | 26,192 | 96 s | clean |
| r06 | Morph | list | 53,452 | | | | 17,655 | 156 s | clean by the rule |
| r07 | Makora | write | 38,492 | 29,119 | yes | parse | 24,774 | 97 s | clean |

- **3 clean of 7 writes; 4 broken.** The eighth answer was a `list` call. Every row ended with `tool_calls`.
- **The first pass of the script judged all seven writes broken.** It ran the page's import-map block through `node --check`
  as JavaScript, which is not JavaScript, so every page with an import map failed. The rows above were judged again from the
  saved answers with the rule of T1 to T3 (import-map and JSON blocks skipped, the module script checked as a module). Two
  errors stand: r00 at line 47, `Unary operator used immediately before exponentiation`, and r02 at line 60, `Invalid
  destructuring assignment target`. The files of r01 and r03 are cut short, without `</html>`; r01 holds only an import map
  where its script would be. The message content of r03 held 24 characters, `</function>` and `</tool_call>` on two lines.
- The three clean writes are the three with the shortest reasoning among the seven writes (38,492, 46,064 and 52,501
  characters); the four broken ones had 66,041 to 84,325. That is read off seven rows. The median over all eight rows is 59,746.5
  characters (derived), against 53,905 and 50,413 for the two no-budget local arms of T1.
- Not measured: the hosted copy with a budget, the providers' quantization, and the quality of the three clean files.
