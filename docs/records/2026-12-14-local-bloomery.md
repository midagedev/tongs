# Records: tongs 0.1.2 against `bloomery-serve` 0.4.7 (three local models), 2026-12-14

One Linux GPU host, one local server (`bloomery-serve` 0.4.7, build `fd5a006eb014`), three models (`Qwen4-35B-A3B`,
`Qwen3.8-Flash-Next`, and `DeepSeek-V4.1-Flash`), running `tongs doctor --save` and small coding tasks under `tongs run`
with the Linux Landlock sandbox enabled. Addresses are written as `127.0.0.1:<port>`, working folders as `~/work`, and
state directories as `<state-dir>`. One run per task: a record of what happened, not a benchmark. Dates are UTC.

## Conditions

- **tongs:** development build of `0.1.2` (`x86_64-unknown-linux-gnu`), with Linux Landlock sandbox enabled (`--mode all`).
- **Server:** `bloomery-serve` 0.4.7 (`fd5a006eb014`), 1 slot, 32,768-token window declared on `/props`, serving one
  model at a time on a 32 GB GPU (`32202 MiB` free VRAM before launch).
- **Tasks:**
  - **T1 (`ringbuf.rs`):** single-file Rust ring buffer with an overwrite bug (`(self.head + 2) % self.cap` instead of
    `+ 1`); prompt asked to fix the bug, add edge-case tests (`cap == 0`, `cap == 1`), and verify with `rustc --test`.
  - **T2 (`parser.py` + `test_parser.py`):** two-file Python key-value parser missing duplicate-key rejection and
    surrounding quote stripping; prompt asked to fix `parser.py` and pass `python3 -m unittest`.

## B1. `Qwen4-35B-A3B` — Task T1

Server already running (`127.0.0.1:<port>`). Run summary (`tongs run`, exit `0`):

| | |
|---|---|
| stop, turns, tool calls, refusals | `end_turn`, 9 turns, 8 tool calls, 0 refusals |
| tokens | prompt 31,888, cached 28,319, completion 991 |
| speed | decode 198 tok/s, prompt 705 tok/s, first token 2.6 s |
| cache verdicts | `no_floor` 9 (no saved facts in fresh state dir) |
| verification | `rustc --test ringbuf.rs` → 3 passed, 0 failed |

Sandbox observation: the model first attempted `rustc --test ringbuf.rs -o /tmp/rb_test`, which Landlock refused
(writes outside `~/work` and `$TMPDIR` are blocked); the model switched output to `./ringbuf_test` inside `~/work`
and passed cleanly.

## B2. `Qwen3.8-Flash-Next` (`UD-Q4_K_XL`) — `doctor --save` and Task T1

Server ready in 15 s (`model qwen38-next`, 1 slot, window 32,768).

`tongs doctor --save` (exit `0`):

```
bloomery-serve 0.4.7 (fd5a006eb014) · model qwen38-next · 1 slot · window 32768
declares tools yes · parallel calls yes · images no · thinking off: switch

✓ usage   prompt 277 · completion 32 tokens
✓ cached  276 of 277 prompt tokens counted cached, in usage
✓ speed   531 tokens a second, reading 277 tokens of prompt
✓ reuse   live-append:1 · the repeat kept 276 of 277, the extension 308 of 334 ·
          the answers were cut at 32 tokens, before any text
✓ tools   a native call with arguments that parse · 2 calls in one turn
✓ budget  declared: a thinking budget in each request via reasoning_budget, -1
          for no cap
```

Saved facts: `live-append:1`, prompt rate 531 tok/s, `reasoning_budget` declared.

Task T1 (`tongs run`, exit `0`):

| | |
|---|---|
| stop, turns, tool calls, refusals | `end_turn`, 6 turns, 6 tool calls, 0 refusals |
| tokens | prompt 23,544, cached 19,964, completion 1,676 |
| speed | decode 121 tok/s, prompt 1.0k tok/s, first token 2.2 s |
| cache verdicts | `met` 5, `no_floor` 1 (first turn has no floor) |
| verification | `rustc --test ringbuf.rs -o ./rb_test && ./rb_test` → 3 passed, 0 failed |

## B3. `DeepSeek-V4.1-Flash` (`bq3km`) — `doctor --save`, Task T1, and Task T2

Server ready in 53 s (`model ds41-flash`, 1 slot, window 32,768).

`tongs doctor --save` (exit `0`):

```
bloomery-serve 0.4.7 (fd5a006eb014) · model ds41-flash · 1 slot · window 32768
declares tools yes · parallel calls yes · images no · thinking off: switch

✓ usage   prompt 245 · completion 32 tokens
✓ cached  244 of 245 prompt tokens counted cached, in usage
✓ speed   166 tokens a second, reading 245 tokens of prompt
– reuse   not checked: the answers were cut at 32 tokens, before any text, and
          the counts fit no rule (the repeat reused 244 of 245 tokens and the
          extension 244 of 259 tokens), which an answer with text might
✓ tools   a native call with arguments that parse · 2 calls in one turn
✓ budget  declared: a thinking budget in each request via reasoning_budget, -1
          for no cap
```

Task T1 (`ringbuf.rs`, exit `0`) and Task T2 (`parser.py` + `test_parser.py`, exit `0`):

| | T1 (`ringbuf.rs`) | T2 (`parser.py` + `test_parser.py`) |
|---|---|---|
| stop, turns, tool calls, refusals | `end_turn`, 4 turns, 5 calls, 0 refusals | `end_turn`, 4 turns, 5 calls, 0 refusals |
| tokens (prompt / cached / completion) | 13,801 / 10,022 / 831 | 13,340 / 12,160 / 521 |
| speed (decode / prompt / first token) | 56.6 tok/s / 331 tok/s / 7.3 s | 56.5 tok/s / 233 tok/s / 1.4 s |
| cache verdicts | `no_floor` 4 (no reuse rule saved by doctor) | `no_floor` 4 |
| verification | `rustc --test` → 4 passed, 0 failed | `python3 -m unittest -v` → 3 passed, OK |

## What did not work as it should

1. **`tongs doctor` left `reuse` unchecked on `DeepSeek-V4.1-Flash` by a 1-token template offset.** In B3, the probe's
   first prompt was 245 tokens; the exact repeat reused 244 of 245 (`slack = 1`, fitting `live-append:1`); the extended
   prompt (259 tokens) reused 244 of 259 — exactly `first - 1`, because the model's chat template appends a 1-token
   `<think>\n` generation prefix and drops prior `<think>...</think>` blocks on subsequent user turns (`Echo.short_by = 1`).
   Because `probe::judge` evaluates the extension floor with `Echo::default()` (`short_by = 0`), the extension demanded
   245 cached tokens and missed by 1, so `--save` kept no reuse rule and T1/T2 stayed `no_floor` despite reusing
   10,022 / 13,801 and 12,160 / 13,340 prompt tokens during the real tool runs.
