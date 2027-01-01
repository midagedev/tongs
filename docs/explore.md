# The explorer: every short order of events, with no model

`tools/explore/explore.py` runs `tongs run PROMPT` against a scripted server that plays the model, once for every order of a
fixed list of events up to a depth, and judges each run by rules that must always hold. It asks one question: is there an
order of answers, tool results, server failures and stops after which tongs loses an answer, hangs, refuses a good call, ends for no
reason or cannot go on in its session? It needs Linux (it reads `/proc`), Python 3 and the standard library; no model, no GPU, no network.

```
tools/explore/run.sh target/release/tongs                                        # the nine standard explorations
python3 tools/explore/explore.py --binary PATH --events core --depth 3           # 19,683 orders
python3 tools/explore/explore.py --binary PATH --order 'cut > callCut > read' --dump /tmp/run.json
python3 tools/explore/explore.py --binary PATH --order 'read > stopRunning > text' --how kill
python3 tools/explore/explore.py --self-test                                     # the rules, on runs it makes up
```

A broken rule is printed with how many orders break it and the shortest of them, as the `--order` that runs it again.

## The events

An order names what each request in turn is answered with; when it is used up, the model answers well, so a run that can go on
ends with an answer. The list was made from the shapes of model turns, tool results, bad arguments and run ends counted in
2,553 recorded runs of tongs on Terminal-Bench and other benchmarks (2026-12-31), plus `shell` with every subset of its
optional arguments. No recorded text is in it.

| `--events` | orders | default depth |
|---|---|---|
| `all` | every event | 1 (98 orders) |
| `core` | 27 events: answers, silence, thoughts, cuts, good and bad calls, jobs, server failures | 2 (729) |
| `window` | small and large rounds that fill a window of 14,000 tokens, with a summary that works, is a call, is empty or is cut (the first two times it is asked for) | 4 (1,024) |
| `stop` | a stop at one of seven places, after none or one of 13 events; at two of them in a row; and while the history is summarized, after ten ways to fill the window of 14,000 tokens, with and without an answered turn before; each by SIGINT, SIGTERM, two SIGTERMs, `--timeout` and SIGKILL | 1 (1,325) |
| `torn` | one or two of 13 events and an answer, and the ten ways to fill the window; then the journal is cut where a crash in a write could cut it, after each of its last 12 lines and in the middle of it, and `tongs run -c` goes on from each | 2 (192, some 2,100 journals) |
| `mcp` | two calls to scripted MCP servers that answer, fail, refuse, answer nonsense, die or start a process, with a third server that ends at its start; and a stop while a server does not answer | 2 (166) |

The seven places: before the answer begins, in its text, in its thought, in a call, while a command runs, in the wait before a
request is sent again, and right after the answer. After a stop `tongs run -c` goes on in the
session with the rest of the order. A run may end before it comes to its stop; the first lines say how many came to it, and a
place that fewer than half of its orders come to is a broken rule.

`--no-cached` makes a server whose `usage` names no cached count. `--summary good` keeps the orders whose summaries work; with
`--window` it asks the one question of another window size: does a run whose summaries work ever end with a full window?

## The rules

They are at the head of the script. Two of them hold a list of what is right by design:

- `ALLOWED_ENDS`: an end other than `ok` is allowed only where the order holds what causes it. `slip_limit` needs two calls in
  a row that cannot be used, `context_full` a full window and a server whose first two summaries are empty.
- `refused_by_design`: `shell` with neither a command nor a stop, and `keep` on a job that is not in the background, fit the
  schema and are refused.

A change of the design changes these lists in the same commit.

## The chat

`tools/explore/chat.py` does the same for `tongs chat`, where the order is a person's. It types into the chat's pseudo-terminal, reads
the screen with a small terminal of its own, and learns from the state that the chat reports (OSC 7501) when a turn works, waits for
an approval or has ended. The server holds its answer at a place, the acts are typed there, and the answer goes on.

```
python3 tools/explore/chat.py --binary PATH                                      # one or two acts at each place, 5,378 orders
python3 tools/explore/chat.py --binary PATH --steps 2                            # an act at one place, then one at another
python3 tools/explore/chat.py --binary PATH --order 'streaming: say esc' --dump DIR    # one order, its screens and its journal
python3 tools/explore/chat.py --binary PATH --order 'idle: say term' --pace fast --times 500      # for a fault that comes now and then
```

- **Places**: before the answer, in a thought, in the text, in a call, on an approval card (as soon as it shows, and once it takes
  keys), while a command runs, in the wait after a 503, after a cut connection, as the answer ends, at rest, in `/compact`.
- **Acts**: a message, a pasted one of two lines, a `!` line, a draft; Esc, Ctrl-C, Up, `y`, `n`, Shift-Tab, Ctrl-B; `/new`,
  `/compact`, `/tree`, the session list, `/inspect`; a smaller window; and as the last act a quit, SIGTERM, SIGHUP, SIGKILL or a
  terminal that goes away. Two or more acts are typed twice: each after the screen has answered the one before (`slow`), and at once (`fast`).
- **After the acts** the chat is brought to rest, what the composer holds is sent, one more message is sent, the chat is quit, and the
  session is opened again. The rules are at the head of the script: no text is lost or sent twice, every message gets its answer, a
  stop stops, no answer leaves the screen or the journal, no command runs that was not allowed, the terminal is given back, and the
  reopened session shows the same answers and sends nothing by itself.

`run.sh` runs each act alone and 1,000 orders of one or two acts, the same ones every time, with every stop of a queued text among them.

Not in it: the words and colours of a screen, Markdown, the editor, the prompt search, `/model`, hooks, MCP, a changed scheme, how another
terminal wraps lines again after a resize (the script's own does not). Left out of the rules: an answer
drawn twice after a resize; the order of the texts once Up is used, and a draft that Up put an earlier prompt over (Down brings it back);
processes left by SIGKILL; what was typed and not yet sent when the chat is ended. One thing is known: where a Ctrl-C byte and a
signal that ends the chat arrive within microseconds, the kernel can throw away the last output, the sequences that give the
terminal back with it (8 and 9 of 600 such runs in two orders). Ctrl-C again and again, 2, 10 or 33 ms apart, until the chat was gone never did
(2,400 runs; both aarch64 Linux, 2027-01-01).

## A disk that fails

`tools/explore/disk.py` makes every write of a run or chat fail, one at a time, and what goes with a write. `faults.c`, a small library that it builds with `cc`
and puts before the C library of the binary, counts what tongs does under the folder of the order: a file or folder made, a file opened to be
written, a write, a sync, a cut, a rename, a removal. An order is played once with no fault to count them, and then once for each.

```
python3 tools/explore/disk.py --binary PATH                                                       # all of it, 2,383 faults
python3 tools/explore/disk.py --binary PATH --events chat --order 'say' --fault full:30 --dump FILE    # one
```

- **Faults**: `full`, no space from that operation on, a write keeping its first half; `once`, that operation alone fails; `readonly`, nothing can
  be written from that operation on.
- **Orders**: 13 first runs of a session (calls, effects, a background command, a cut, a 520, a summary), 3 that go on with `-c` from a journal
  whose last line is torn, and 5 chats.
- **After the fault** the disk is well again, and the session goes on: by `tongs run -c`, or in the same chat and then in one opened after it. The
  rules are at the head of the script: the failure is told with the system's reason, a run that lost a record is not `ok`, no file is half written,
  the session goes on with every whole line of its journal, no command runs again, and the chat says what the model does not read. A chat that could not begin is followed by a new one.

Not in it: reads, locks and the removal of the temporary folder; what the model's commands write, and the creating and renaming of the file tools (`write`, `edit`), which call the system without the C
library; their writes and syncs are in it. Nor a disk that says a write is done and loses it.

## What it has found

Run on 0.1.9, the first four explorations find the defects that benchmark runs had found one at a time: the
final answer lost after a job's end was told (#117), a thought that fills the window (#113), a `stop` with a command refused, a
summary that failed and was not asked for again (#111). They were known when the explorer was written, so this shows that it can see
such defects, not how many it misses. In 0.1.12 it found two that were not known (#124) and one that was a rule of the design, a cut
connection that ended the run. In 0.1.13 `stop` found one that was not known: a session stopped while its history was summarized
could not go on. Other window sizes then showed that a run needs no stop to end so: a request that came within 700 tokens of the window left
its summary no room, and the run ended `context_full` with rounds left to summarize. At 32 window sizes from 8,400 to 16,150, with
summaries that work, 120 of 8,192 orders ended so before that was mended and 16 after, none of them an order that had gone well; those 16 are at windows under 9,900, where one
step of the order takes more than a third of the window. `torn` and `mcp` found nothing in the build they were written on.

The chat's explorer found no defect in 0.1.14, in 5,378 orders of one or two acts at a place, 66,520 of three, and 7,744 of an act at each
of two places. To see that it can find one, eight defects were put into the chat, each in a build of its own: a stop that
drops the queue, a turn's end that sends only the first queued line, a stop that sends the queue, a card that takes keys at once, an end that
leaves paste reports on, a stop that stops nothing, a rejected command that runs, and a `!` line that is dropped. What `run.sh` runs names
each of the eight (aarch64 Linux, 2027-01-01).

In 0.1.14 the failing disk found two that were not known. `tongs run` and the chat ask a server once whether it takes a thinking budget and keep
the answer; when that could not be kept, the session had a budget that nothing vouched for, and `-c` refused to open it
(`session_effort_not_taken`), also once the disk was well. Now it asks again. And where a message, an answer or a call's result could not be
recorded, the chat named the failed write and not that the model does not read what is on the screen. To see that it can find more, five
defects were put in, each in a build of its own: a failed write or a failed sync of the journal that is not told, a half written line that is
not cut, a half made file that stays, and one that takes the place of the whole. It named each of the five (aarch64 Linux, 2027-01-01). A
real file system of 4 MiB with 0 to 128 KiB left, 36 runs, ended as the made-up faults do.

## What a clean run does not show

- **Nothing about scores.** The model's next step is fixed by the order, so the effect of a prompt or of a tool's wording is not
  here. That takes a model.
- **Not every path.** Orders are complete only up to the depth, and only over the listed events. A defect in what the machine
  has or lacks (an unset `GOPATH`, say) is found only if an event looks for it.
- **Not how often.** A rare failure is played as often as a common answer: the share of orders that end badly says nothing about
  real runs.
- **Not covered yet**: hooks, images, two runs in one session at once. What the chat does not cover
  is in its section.
