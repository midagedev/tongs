# The explorer: every short order of events, with no model

`tools/explore/explore.py` runs `tongs run PROMPT` against a scripted server that plays the model, once for every order of a
fixed list of events up to a depth, and judges each run by rules that must always hold. It asks one question: is there an
order of answers, tool results, server failures and stops after which tongs loses an answer, hangs, refuses a good call, ends for no
reason or cannot go on in its session? It needs Linux (it reads `/proc`), Python 3 and the standard library; no model, no GPU, no network.

```
tools/explore/run.sh target/release/tongs                                        # the standard explorations
tools/explore/run.sh target/release/tongs --whole                                # nothing sampled, for a release candidate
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
- **Acts**: a message, a pasted one of two lines, a `!` line, a draft; `esc`, `ctrl+c`, `↑`, `y`, `n`, `shift+tab`, `ctrl+b`; `/new`,
  `/compact`, `/tree`, the session list, `/inspect`; a smaller window; and as the last act a quit, SIGTERM, SIGHUP, SIGKILL or a
  terminal that goes away. Two or more acts are typed twice: each after the screen has answered the one before (`slow`), and at once (`fast`).
- **After the acts** the chat is brought to rest, what the composer holds is sent, one more message is sent, the chat is quit, and the
  session is opened again. The rules are at the head of the script: no text is lost or sent twice, every message gets its answer, a
  stop stops, no answer leaves the screen or the journal, no command runs that was not allowed, the terminal is given back, and the
  reopened session shows the same answers and sends nothing by itself.

`run.sh` runs each act alone and 1,000 orders of one or two acts, the same ones every time, with every stop of a queued text among them.

Not in it: the words and colours of a screen, Markdown, the editor, the prompt search, `/model`, a changed scheme, how another
terminal wraps lines again after a resize (the script's own does not). Left out of the rules: an answer
drawn twice after a resize; the order of the texts once `↑` is used, and a draft that `↑` put an earlier prompt over (`↓` brings it back);
processes left by SIGKILL; what was typed and not yet sent when the chat is ended. One thing is known: where a `ctrl+c` byte and a
signal that ends the chat arrive within microseconds, the kernel can throw away the last output, the sequences that give the
terminal back with it (8 and 9 of 600 such runs in two orders). `ctrl+c` again and again, 2, 10 or 33 ms apart, until the chat was gone never did
(2,400 runs; both aarch64 Linux, 2027-01-01).

### The chat's controller, in the process

`chat.py` cannot aim at an instant between two events. `crates/tongs-cli/src/chat/controller/tests/orders.rs` can: it is a unit test that puts events into the
chat's controller itself, in every order. The person sends a message or a `!` line, types, presses `enter`, `esc`, `ctrl+c`, `ctrl+d` or `↑`, asks for `/compact`, `/new` or `/model`, goes to another turn in the tree, retries it or edits its message, opens another session, and allows a command; a signal comes;
the runtime starts the work, makes or refuses the branch, opens the session or does not, takes the message into the session, asks for an approval, ends the run, returns, fails, or is dropped. After every event: one piece of work at most is out, and the chat and its
screen know whether it runs; `esc`, at most four times, stops it. In the end: every text was sent once, stands in the composer, was cleared by `ctrl+c` or by an `esc` that gives up an edit, or a row says that it was not sent; and the chat quits.

`cargo test` runs the orders of up to two acts of a person, and of three where they are a message, a `!` line, `esc`, `ctrl+c`, `ctrl+d`, `/new` or a signal, with every step of the
runtime between them. All acts, three of them, and two beside a letter or a job, on a release candidate (1,472,744 orders, 133 s on 20 cores of aarch64, 2027-01-02; `TONGS_ORDERS=4` in front plays four, which nobody has timed):

```
cargo test -p tongs-cli --bin tongs orders:: -- --ignored --nocapture --test-threads 1
```

Two more sets have a letter from another session come at every place of an order, and a job that the model starts and that ends: a letter is read once or said to be unread, and does not
wait in a free chat; the end of a job wakes a free chat; and a quit or a move to another session names a job that still runs before it ends it. 3,684 and 30,264 orders by default, 666,801 and 212,819 of two acts.
Five builds, each with one of these broken on purpose, were found.

Not in it: a letter and a job in one order, two letters, a compaction by the policy, a switch to an existing branch, the keys of the tree or the list while a session opens or a move is out. Left out of the rules: with Up in an order, a text that is lost or sent twice, and whether the end of the chat tells of a text that Up may have brought back; whether the
message of a run that failed or was dropped is in the session (the chat says that the run failed); and which message a `not_sent` row is about.

### Markdown, in parts

`crates/tongs-tui/src/stream/tests/pieces.rs` joins 40 pieces of Markdown (words, emphasis, code, fences, lists, titles, a table, links, a picture, HTML, a rule, wide and joined characters, tabs, CRLF) in every
order, and draws each text at three widths: at once, and as it would come from a model, by one byte with 4 and with 9 rows kept open, and by 3, 7 and 2 with 4. The rules: no row is wider than the screen, every word is drawn, and the
parts give the rows of the whole. `cargo test` runs two pieces, 1,640 texts; three are 65,640:

```
cargo test -p tongs-tui --lib pieces -- --include-ignored
```

Not in it: colours and link targets, a resize while text comes, fewer than 4 open rows (there a line is final before the next one can make a title or a table of it).

### The composer's keys

`crates/tongs-tui/src/state/tests/keys.rs` puts 32 acts at the composer into every order: words typed, Korean letter by letter, a paste, a command, a `!` line, an `@` word, the editing keys, undo and redo, `↑` and `↓`, the history
search, the editor, the two menus, a run that ends or is stopped, the earlier prompts and the file list arriving, and a narrower screen. The rules, after each order:

- a word that was typed is in the composer, under a recalled prompt or a search, in the queue, or sent; where the last key takes words away, undo has it
- the end of the chat shows every word that was not sent and tells of it, and joins no prompt to it that was only brought back
- a word under the text stays there at an undo; the prompt of an edit does not come back as a draft once the edit is sent
- the caret is on a character and inside its rows, and every row is as wide as the screen
- redo brings back what undo took; a search that is left changes nothing; a theme that was only looked at is not kept

Each order starts twice: at an empty composer, and in an edit of an earlier message with a draft aside. `cargo test` runs two acts, 1,056 orders, and three of the 11 acts around a recalled prompt, 1,463. Longer are four acts,
1,082,400 orders, and five of the 11, 177,155:

```
cargo test -p tongs-tui --lib keys:: -- --include-ignored
```

Not in it: cards, the tree, the session list and the job list (the chat's controller has those), more than one narrower size, and what a command does once it is sent.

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

## Hooks

`tools/explore/hooks.py` gives a run hooks that answer, fail, hang or leave a process behind, at each of their eight places.

```
python3 tools/explore/hooks.py --binary PATH                                      # every hook alone, and a stop inside each: 1,534 orders
python3 tools/explore/hooks.py --binary PATH --events two                         # every pair of hooks, 5,763
python3 tools/explore/hooks.py --binary PATH --hooks 'pre_tool=deny post_tool=exit1' --order 'shellRan > text' --dump FILE
```

Every hook is run with 14 orders of model and server events, and the session then goes on with the same hooks. The rules: the first hook of a place runs as often as the
place is come to, a failure is told each time by its name, nothing that a failed hook printed is sent, a denied command does not run and any other does, what a hook
adds is in the requests once, and the model is sent back at most twice. `stop` stops the run while a hook is running, in the five ways of `explore.py`.

`chat.py --places hooks` has a person act while a hook runs: one that holds the chat at one of seven places, or runs beside a card (`notify`), and then passes, adds,
denies, blocks, sends back, fails, or hangs until its timeout (a `session_end` hook also past the 5 s that a chat waits). The acts and the rules are the chat's, and: a failed hook is on the screen, what a hook adds is in a
request, a blocked message is in none, and a message that a stop kept out of the session is said to be out of it. 606 orders of one act, 15,618 of one or two.

Not in it: a `notify` hook at the end of a turn or a question, battle's own hooks, the words of the rows.

## MCP servers in the chat

`chat.py --places mcp` gives the chat two scripted MCP servers, one of which ends at its start, and has a person act at the card of a call (`asked`) and while a server holds a call and then answers, answers
with 200,000 bytes, fails, refuses, ends, closes its output or writes what is no JSON (`served-echo` and the rest). The acts and the rules are the chat's, and: the call ends in its result or in the name
that `docs/mcp.md` gives, `a` on the card lets the next call of that tool go without one, a call that was refused does not reach the server, and the server that failed is told. 153 orders of one act, and 3,265 of one act at each of two places, where a call to a server that is gone ends in the same name and does not reach it; `run.sh` has one of two places for `a`.

Not in it: a signal or a key while the servers start (`chat_pty.rs` has those), the rows of `/mcp`, a server that is gone or offers other tools when the session is opened again, a server that the chat must kill at its end.

## The hooks of a repository

`tools/explore/trust.py` opens a chat in a folder that carries hooks, answers its question, and then changes the files and the decision.

```
python3 tools/explore/trust.py --binary PATH                                      # two acts after the start, 2,604 orders
python3 tools/explore/trust.py --binary PATH --order 'yes: writeB say trust untrust' --dump FOLDER
```

- **Starts**: yes, no, an empty line, and `--trust-project-hooks`.
- **Acts**: the hooks file becomes another version, broken, a link, a file in a linked folder, or goes; a second file, `.claude/settings.json`, comes, and a third, `.claude/settings.local.json`, with hooks, broken, or without any; `/hooks trust`
  with no hash, the right one, its long form, a wrong one and a word; `/hooks untrust`; a decision while the model answers; a message; `/new`; the chat closed
  and opened again; `tongs run` with no flag, the right hash and a wrong one.
- **Rules**: a small model of the promises (which version is on the disk, decided and in force) stands beside tongs and is compared after every act: which hooks
  ran, whether the start asks and shows each command, what the config file holds, what `/hooks` lists, and what a start or a run says that it left out.

Not in it: a config file that cannot be written (a unit test has it), a script that a trusted hook calls.

## Stop checks

`tools/explore/checks.py` gives a run `stop_checks` whose commands pass, fail, fail once, print too much, print nothing, hang, ignore the signal, are killed, are missing or leave a process behind, for files that the run
writes and files that it does not, after 18 kinds of turn; then every pair of checks, the modes that hold a command back, and a stop inside a check. After each the session goes on with a turn that changes nothing. The rules are at the head of the script.

```
python3 tools/explore/checks.py --binary PATH                                      # all of it, 1,416 orders
python3 tools/explore/checks.py --binary PATH --checks 'fail@any mend@w' --order 'write > text' --dump FILE
```

It found that after a turn that ended with a check still failing, the next request told the model to fix it and that tongs would hand it back, where the person had been shown it and had asked for something else. Not in it: a check row that the
tool refuses before it starts, the chat's own gate and its "always", and checks beside hooks or MCP calls.

## Pictures

`tools/explore/images.py` has the model read pictures, 1, 8, 20 or 21 in an answer, the same one again, and files that cannot be sent (half a
PNG, a GIF, one too wide), among answers, cuts and failures. The session then goes on with `tongs run -c` on the same server, on one that takes no pictures,
with a picture's bytes gone from the session, or with the files changed. The rules: no request holds over 20, each picture that was read is in the next
request with the bytes it had then, none goes while there is room, and what cannot go on is refused by name before anything is sent.
One or two events make 840 orders, `--depth 3` makes 11,816.

Not in it: a JPEG, a picture from an MCP server, a summary of a path with pictures, a server that refuses them in its own words.

## Several at once

`tools/explore/pair.py` runs several tongs over one state directory. `held` keeps a run at one of five places (before the answer, in it, in a
command, in the wait after a 503, in a hook) and starts another command beside it, or kills it and goes on at once; `race` starts 2, 3 or 6 runs at the same
instant, in one session or each in its own; `notes` has 2, 4 or 8 sessions save notes of one folder at the same instant; `chats` has a chat in a session, idle or held at one of three places, and a command, a second
chat in that session, a chat of its own, or one that chooses the open session in its list beside it; `config` has 2, 4 or 8 `tongs config set` at the same instant. The rules: a second run of an open session is refused as
`locked` and sends nothing, reading commands work beside it, no journal is written by two, each message is in a journal as often as its run says, and every note
that a run was told is saved is in the file once; the chat that had the session goes on in it; and every change of the config file that was said to be written is there, with the comments and the mode of the file.

It found that two `tongs config set` at the same instant lost changes: in 37 of 90 cases on 0.1.16. The chats found nothing.

Not in it: two machines over one network folder, two chats that answer a trust question at the same instant (they write the config file through the same code).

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

In 0.1.15 the hooks found two that were not known. A hook that had given its verdict and ended, but had left a process that held its output open, was waited for
until its timeout and then told as `hook_timeout`, its verdict lost: a command that a `pre_tool` hook had denied ran. And a signal during a `session_end` or `notify` hook was not
heard until the hook ended, up to its timeout of at most 60 s. Pictures and several at once found nothing. Eight builds with one rule broken on purpose
(a denial ignored, a third return, exit 1 taken for 0, 21 pictures, one picture too many let go, half a PNG sent, no session lock, no lock on the notes) were each found.

In 0.1.16 the hooks in the chat and of a repository found four that were not known. A message that was stopped while its `user_prompt` or `session_start` hook ran
stayed on the screen and was not in the session, and nothing said so; the context of a `session_start` hook stopped so was never added. A chat ended a `session_end` hook
after 5 s, whatever its timeout, and did not say so. `/hooks trust` with a wrong hash, where the hooks were trusted and running, called them not trusted and listed them twice.

The orders of the controller found five more. Where the chat ended, a message that waited for the turn was not said to be unsent; one sent while a `!` line was being stopped was
drawn as sent and thrown away; and what was typed while `/new` ran was gone. Where a run had ended but not returned, and returned with an error, the next message ran on a screen that
looked idle, where `esc` stopped nothing; and a message stopped there was not said to be out of the session.

With the tree and the list of sessions in the orders it found three more: a draft was gone once an earlier message was chosen for an edit; an edited message whose branch
was refused was not said to be unsent; and what was typed while a move was out was gone when the chat ended before the move did.

The pieces of Markdown, and the review of them, found four in how a long answer is drawn while it comes: a list numbered `1.` throughout began again at 1, blanks or a closing mark at the end of a paragraph became a row
of their own before code, a table or a title, CRLF in code drew an empty row, and the underline of a title stayed under it as a row. It also found that a table on a narrow screen, drawn with its cells one under another, cut the long ones.
The composer's keys found one: a draft under a prompt brought back by `↑` was lost, past undo, when that prompt was changed or sent.

## What a clean run does not show

- **Nothing about scores.** The model's next step is fixed by the order, so the effect of a prompt or of a tool's wording is not
  here. That takes a model.
- **Not every path.** Orders are complete only up to the depth, and only over the listed events. A defect in what the machine
  has or lacks (an unset `GOPATH`, say) is found only if an event looks for it.
- **Not how often.** A rare failure is played as often as a common answer: the share of orders that end badly says nothing about
  real runs.
- **Not covered yet**: what the sections above name. What the chat does not cover
  is in its section.
