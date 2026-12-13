# The soak: does tongs leak memory over hours of use?

`tools/bench/soak.py` runs four tongs processes at once against scripted model servers for hours, samples their memory
every 10 seconds, and says for each whether memory is `flat`, `grows with history` or `leak suspected`. It needs Linux
(it reads `/proc`), Python 3 (written and checked on 3.12) and the standard library only; nothing is built and no model is loaded.

```
python3 tools/bench/soak.py --binary /path/to/tongs --out /path/to/run --hours 12   # start, or resume the same --out
python3 tools/bench/soak.py --report --out /path/to/run                              # the verdict per arm, any time
python3 tools/bench/soak.py --selftest                                               # the rule on synthetic data
```

A run in the background needs its own session, since the supervisor must outlive the terminal (`setsid nohup … &`, or
a service). On WSL, keep the virtual machine up from the Windows side while it runs. Stop it with `SIGTERM` to the pid in
`OUT/supervisor.pid`; it stops the arms and writes a marker row. Rerunning with the same `--out` continues: samples are
appended, and every arm that was stopped starts again (`-c` goes on in the same session) with a marker row that says
why. The run ends at `--hours` after its first start.

## What runs

Every arm is a separate tongs process with its own server (`tools/bench/soak_server.py`, also usable alone), a work
folder, a state directory and a `HOME`, all under `OUT/<arm>/`.

| arm | what it is | what is expected |
|---|---|---|
| A | `tongs chat` in a 120x40 pseudo-terminal, one long session, a new prompt a second after each turn ends | memory may grow with the history it keeps |
| B | the same, with `/new` every 50 turns (`--reset-every`) | a plateau |
| C | `tongs chat`, left alone at its composer | flat memory, about no CPU |
| D | one `tongs run PROMPT --inbox FILE`: the server appends the next prompt to the inbox just before it ends a turn, so one process goes on | as A, with no screen |

A and B type `/mode all` after the start (the chat is started with `--allow-all`), so nothing asks for approval; the
work-folder rule and the sandbox are what refuse the writes outside the folder.

The server answers as `llama-server` does (`tests/shapes/llama`). A turn is one of ten scenarios, chosen by the tag in the
prompt: an answer with markdown only, write then edit then read, a shell command with kilobytes of output, a command
that fails, two writes outside the work folder (refused), three calls in one answer, grep and move, `remember` and
`forget`, and a long answer. One turn in three streams reasoning first. The server reports a window of 32768 tokens at
`/props` (`--window`; tongs's own rule then compacts at 75 %), counts a token as a quarter of the bytes sent, and reports
cached tokens as the prefix a request shares with the one before it. A chat therefore compacts about every twenty
turns, and the server answers the summary request with a summary. The largest tool result a scenario produces is about
4 KB, so one round cannot carry a request past the room a summary needs. (With a window of 12288 and results of up to
about 18 KB, one round took a request of the headless arm to 11674 tokens, and its compaction stopped for the rest of the
run: `summary_no_room`. `--compact-at N` names a lower line, and
then also writes the window as `context` in the engine's entry, which tongs requires beside it.) All arms see the same
replies (the same seed).

## What is sampled

`OUT/<arm>/samples.csv`, a row every `--interval` seconds (10): `rss_kb` (VmRSS of the tongs process), `hwm_kb` (its
high-water mark), `anon_kb` (RssAnon), `swap_kb` (VmSwap), `vmdata_kb`, `threads`, `fds`, `cpu_s` (user plus system), the same summed over the
process tree under it (`tree_*`: the commands the model ran), and from the server `turns`, `compactions` (summary
requests), `sessions`, `refusals`, `tool_calls`, request count and bytes, plus the bytes of the session files
(`session_bytes`, and `session_cur_bytes` of the newest one) and the bytes tongs drew (`pty_bytes`), and the largest prompt the server saw (`max_prompt_tokens`) and how many requests were
over the window (`over_window`). The machine's `mem_avail_kb` (MemAvailable), `psi_mem_some10` (memory pressure) and
`load1` are on every row, because a second job on a shared machine takes pages from an idle process. `OUT/<arm>/requests.csv` has a row a request: kind, turn, prompt tokens, cached tokens.
A row with an `event`
and no numbers is a marker: `start:…`, `tongs_exited`, `stuck_turn` (with the screen's last text in `events.log`),
`new_session_unconfirmed`, `compaction_stalled` (400 turns with none), `over_window`, `finished`. `OUT/progress.log` has a line a minute. `OUT/PREREGISTER.txt` is the rule, written
before the first sample.

## The verdict rule

The rule is `RULE` in `soak.py`, copied to `OUT/PREREGISTER.txt` before the first sample; this is its summary. Warm-up is
the first 30 minutes of a process (`--warmup-min`). After it, the process's memory is fitted against time (Theil-Sen over bin medians,
MiB per hour). Memory is `anon_kb + swap_kb`, the anonymous pages the process holds, resident or swapped out, not VmRSS:
VmRSS also counts the binary's file pages, which another job on the machine can take back and give again without any
change in the process. VmRSS and its slope are printed beside; the second hour is minutes 60 to 120 of the process, the last hour its final 60 minutes. A run under 3
hours has no such pair, and the verdict says `short`. An arm that was restarted is judged on its longest process.

- B and C: `leak suspected` when the slope is above 1 MiB/hour **and** the last hour's median is more than 10 % above
  the second hour's. Also when the process's open fds or threads grew (the last hour's median above the second hour's
  by more than 2, or 5 %). Otherwise `flat`.
- A and D: `flat` when that does not hold. When it does: `grows with history` if memory against the session file's bytes
  is linear (R² at least 0.9), the growth is at most 8 bytes of memory per byte of session file and B (when run) is
  flat; else `leak suspected`. The report also gives MiB per turn, MiB per KiB of session file, and the memory of the
  first sample after each compaction.

The assignment's own test for A, the memory right after each compaction, is printed but is not the verdict's discriminator:
tongs keeps every journal entry of a session in memory (`Tree` in `tongs-core`, `tree.rs`: `push` appends and nothing
removes), a compaction shortens the next request and drops no entry, so memory can rise after one without a leak. The
headless run (D) uses the same tree. B is the control (the
same turns, the history dropped every 50), and the 8 bytes per byte caps what the history may cost. A run in which the
server saw a request over its window, or in which compactions stopped, is marked as such beside the verdict. When
10 % or more of the samples after warm-up have MemAvailable under 4 GiB or memory pressure (PSI some10) above 1 %, the
report says so beside the verdict; the verdict itself does not change. The 8 bytes
per byte and R² 0.9 are provisional guesses made before any data. `--selftest` writes synthetic runs (a
flat one, 5 MiB/hour in C, 1.5 and 0.5 MiB/hour, fd growth, history growth, a leak in A, an idle process whose pages
another job took, a leak that moved to swap) and checks each verdict.

## What it does not show

Scripted answers are short and regular: a real model's long reasoning, images, MCP servers and the `page` tool are not
exercised. The pseudo-terminal answers only two terminal queries (cursor position and device attributes). A run of 12
hours bounds a leak smaller than a few MiB per hour only weakly against allocator noise; the report prints the numbers
behind each verdict so they can be judged.
