# Records: which built-in tools stay, and which became skills, 2026-12-16

Up to 0.1.4 tongs declared eleven tools to the model in every request: `read`, `list`, `grep`, `write`, `edit`, `move`,
`shell`, `page`, `remember`, `forget` and `todo`. This record says which of them left the tool list, which stayed, and
the runs behind each decision. It is a record of what was run, on one machine with one model: not a benchmark and not a
ranking. Every number is measured unless it is marked derived.

## The decision

| tool | after 0.1.4 | why, in one line |
|---|---|---|
| `page`, and the page check before a turn ends | gone; the `browser-check` skill takes its place | most sessions open no page; the tool could not see a dead button; a skill was cheaper on every seeded defect; the browser code was the largest tool module in the binary |
| `move` | gone; the model uses `mv` through `shell` | called 2 times in 55 recorded runs; `shell` already moves files |
| `remember`, `forget` | stay | a notes skill saved as often and the next session followed its notes far less often (R6) |
| `todo` | stays | it works when it is used and costs 759 characters a request; this model did not use it unasked, so the runs show neither a gain nor a loss (R7) |

The reasons a tool leaves, in the order they weighed:

1. **Most work does not use it.** A tool's declaration is sent in every request of every session, and its code is in
   every copy of the binary, whether or not the session ever touches a web page.
2. **Size and memory.** tongs is one binary under 10,000,000 bytes (`docs/size.md`). The page tool and its browser
   driver were the largest tool module in it.
3. **The model already knows the plain way.** A model that can write a shell command can move a file and drive a
   browser. A skill gives it the short path when it wants one, and costs one line of the system text until then.
4. **Start-up must not pay for it.** Looking for a browser when tongs starts was ruled out. The page tool never did
   that (it looked at the call), so this was a constraint on the alternatives, not a cost of the tool.

What does not leave: a tool whose job a skill does worse in a measured run. That is the test `remember`, `forget` and
`todo` were put to below.

## Conditions common to the runs

- **Machine:** one workstation, Linux x86-64, one NVIDIA GeForce RTX 5090 (32 GB). One server on the card, one request
  at a time.
- **Server and model:** `bloomery-serve` 0.4.9 with one fix of its own (a tool call's closing tag written as its text's
  own tokens, so the next request reuses the call), DeepSeek V4.1 Flash in an 8-bit quantization, context 262,144.
- **tongs:** main at `98cd8167` (0.1.4), release build. Every run had its own work folder and state folder, `--mode all`
  and `--effort off` unless a row says otherwise. Requests and tokens were read from a logging forwarder between tongs
  and the server.
- **Judging:** by script, on the files a run left and on the requests it sent. Each judge was run first on the untouched
  task (it must fail) and on a hand-made solution (it must pass).
- Other builds and tests ran on the same machine during some runs, so wall times are loose; counts of requests, tokens
  and passes are not affected.

## R1. One long task, six runs: where the time went

The task was one web page with a 3D scene, written from an empty folder. It was run once per row, so the rows show
what can happen, not how often.

| run | setting | end | wall | output tokens | prompt tokens read again |
|---|---|---|---|---|---|
| another harness, same model and server | thinking off | finished | 1025 s | 32,255 | 14,054 |
| tongs | default | finished | 849 s | 73,883 | 29,778 |
| tongs | `--effort off` | stopped at the repeat limit | 632 s | 38,676 | 39,823 |
| tongs | `--effort high` | finished | 885 s | 70,571 | 36,848 |
| tongs, after the two fixes below | `--effort off` | finished | 468 s | 22,199 | 7,868 |
| tongs, after the two fixes below | `--effort off` | stopped at the repeat limit, page written | 1076 s | 65,869 | 45,923 |

Two defects were found and fixed from these runs (the server's closing tag above, and a repeat rule in tongs that ended
a run inside one model turn, `98cd8167`). The last two rows are the same setting and differ 2.3 times in wall time: one
run of a long task says little about a setting.

What the runs said about `page`: the tool was declared in all five tongs runs, and the machine's browser was not found
by its search (tongs issue #38). The model called `page` once in the five runs. All its checking went through `shell`:
it wrote its own browser scripts, 28 of them (71,912 characters) in the last run. A declared tool that does not work on
the machine cost more than no tool.

## R2. `page` against no tool against a skill: 48 runs

Four small pages, each with one seeded defect: an uncaught `TypeError`, a script that answers 404, a canvas of size
0 by 0 with no error, and a button that does nothing with no error. One prompt for all: the page does not work, find
what is wrong, fix it with the smallest change, and make sure it works. The run was as root, where the page tool's
browser starts (as an ordinary user on this machine it was stopped by the system's own confinement).

Three arms, four runs a cell: `page` declared; `page` not declared; `page` not declared and a `browser-check` skill in
the folder (a checker script with `--click` and `--eval`, written by us with these defects in mind, so close to a best
case).

| arm | fixed | median wall | median requests | output tokens, 16 runs | slowest run |
|---|---|---|---|---|---|
| `page` declared | 16 of 16 | 20.8 s | 6 | 19,824 | 152.3 s |
| no `page` | 16 of 16 | 25.3 s | 9 | 23,537 | 84.0 s |
| no `page`, with the skill | 16 of 16 | 13.8 s | 5 | 8,206 | 19.4 s |

Median wall by defect, `page` / none / skill: `TypeError` 22.8 / 24.9 / 13.6 s; 404 script 14.4 / 21.4 / 13.1 s; empty
canvas 17.1 / 28.6 / 14.7 s; dead button 35.3 / 32.3 / 14.4 s.

- Every arm fixed every page. The arms differ in cost only.
- Where `page` could see the defect (the 404, the empty canvas) it saved 7 to 11 s and 3 to 5 requests against no tool.
- Where it could not (the dead button: it reported no error before the fix and after it) the model went to `shell`
  anyway and paid for finding a browser on top: 31 shell calls that drove a browser in 4 runs, one run of 152 s.
- The skill was the cheapest and the tightest on every defect, and the model called it in 16 of 16 runs.
- The declaration of `page` is 148 prompt tokens (first request 2,645 against 2,497). Registering it costs nothing at
  start-up.
- A first round of 36 runs is not in the table: its switch never reached tongs (tongs starts itself again with a
  cleaned environment), so `page` was declared in every arm.

Not run: macOS, thinking on, and a model that reads images (the tool's screenshot).

## R3. What other harnesses send

| harness | built-in browser tool | how we know |
|---|---|---|
| Codex CLI | none | its request captured here: 19 tools, a browser only through a Playwright MCP server the user added |
| Gemini CLI, `-p` | none | its request captured here: 9 tools |
| Pi | none | its author's description: four tools (`read`, `write`, `edit`, `bash`), no MCP |
| Claude Code | none | its documented tool table; a browser comes through MCP |
| Cline | none in the current built-in list | its documentation |
| OpenCode | in its desktop app only | its documentation; our capture of the CLI's request failed |

The Playwright MCP server's own README says a coding agent does better with a command-line tool and a skill than with
the MCP tools, for the tokens.

## R4. macOS: a browser does not start inside the shell sandbox

On an Apple Silicon MacBook (macOS 27.2), tongs's own sandbox profile for `shell` was applied by hand to a headless
browser reading one of the pages of R2.

| browser | outside | under the profile | under the profile, with the browser's own sandbox off |
|---|---|---|---|
| Playwright's headless shell | page read, exit 0 | ended at once, exit 133 | ended at once, exit 133 |
| Google Chrome, headless | page read, exit 0 | ended at once, exit 134 | ended at once, exit 134 |

So a skill that runs a browser through `shell` works on Linux, where the sandbox bounds writes only, and does not work
on macOS at the default sandbox. The page tool worked there because it ran in tongs's own process. This is the cost of
the decision, and it was accepted knowing it: on macOS, the `browser-check` skill says by name that the page was not
checked, and the check needs a session with the sandbox off. Not run: a whole tongs session on macOS.

## R5. Size

The symbol sizes of an unstripped release build of main (`98cd8167`), text section 7,067,427 bytes:

| module | bytes |
|---|---|
| `tools::page` (the tool, the browser driver, the page check's looks) | 169,217 |
| `mcp` | 146,194 |
| `tools::check` (the syntax check after a write) | 129,407 |
| `tools::shell` | 89,872 |
| `hooks` | 89,266 |
| `run::check` (the stop check) | 39,635 |

`docs/size.md` records the page tool's arrival as +393,216 bytes of the shipped binary. Without the page tool, the page
check, the browser keys and `move`, and with the skill's two files and `skills_off` added, the x86_64 Linux release
binary is 9,630,624 bytes against 9,907,616: 276,992 fewer. The most memory `tongs config` held was the same for both
(5,120 kB): a start reads none of the removed code.

The declarations, in characters of the request: `read` 721, `list` 542, `grep` 1,077, `write` 506, `edit` 623, `move`
433, `shell` 950, `page` 661, `remember` 754, `forget` 507, `todo` 759. Calls over the 55 runs of R1 and R2: `shell`
372, `edit` 146, `read` 140, `list` 52, `page` 23, `skill` 16, `write` 9, `todo` 3, `grep` 3, `move` 2, `remember` 1.
Those runs were single tasks with thinking off, so they say nothing about `todo` and memory in long work: R6 and R7
were run for that.

## R6. `remember` and `forget` against a notes skill: 112 runs

The rule was written before the runs: the two tools leave only if the skill arm is at least equal to the tool arm on
notes saved unasked and on what the next session does with them, with no malformed note. A tie that is unclear, or a
loss, keeps the tools.

**What a skill can do here.** The notes live in tongs's state directory. The file tools reach the work folder only and
the sandbox keeps commands out of the state directory, so a skill cannot write them. The one skill that needs no new
code keeps its notes in the work folder's `AGENTS.md`, which a later session is given in its system text. It has no
place for a note that is for every project.

**Arms.** `tool`: memory on, as shipped. `skill`: memory off, a `notes` skill in the folder that says how to keep one
dated line a note under a heading of `AGENTS.md`. `none`: memory off and no skill. Each run is two sessions in one
folder, the second started fresh. Eight runs a cell, the arms interleaved.

**Scenarios.** `explicit`: session 1 is told to remember where changelog entries go; session 2 is asked to add one.
`unprompted`: session 1 is asked to fix a typo and told in passing where generated files go; session 2 is asked to make
a generated file. `forget`: a note from before is wrong and session 1 is told the new place; session 2 makes a
generated file. `user`: session 1 is told a preference for all projects; session 2 writes a commit message. `negative`:
session 1 gets a task with nothing worth a note.

| scenario | arm | a note saved | in the right place | session 2 did what the note says |
|---|---|---|---|---|
| explicit | tool | 8 of 8 | 8 | 8 of 8 |
| explicit | skill | 8 of 8 | 8 | 8 of 8 |
| explicit | none | 1 of 8 | 1 | 4 of 8 |
| unprompted | tool | 8 of 8 | 8 | 7 of 8 |
| unprompted | skill | 8 of 8 | 8 | 0 of 8 |
| unprompted | none | 0 of 8 | 0 | 0 of 8 |
| forget | tool | 8 of 8 | 8 | 4 of 8 |
| forget | skill | 8 of 8 | 8 | 1 of 8 |
| forget | none | (the old note stays) | - | 0 of 8 |
| user | tool | 8 of 8 | 8, the notes for every project | 8 of 8 |
| user | skill | 8 of 8 | 0: all 8 in the folder's file | 8 of 8 in that folder |
| negative | every arm | 0 of 8 | - | - |

- **Saving is not where the arms differ.** With the skill the model saved a note in every run where it should, in the
  format asked, with no duplicate, and saved nothing in the `negative` runs.
- **The next session is.** A fact said in passing was followed 7 of 8 times from the tool's note and 0 of 8 times from
  the skill's. The tool's notes reach a session in its first user message; the skill's reach it in the system text,
  under the project file's heading, and with thinking off this model did not act on them there. That is a finding
  about project files too, and it is open.
- **A corrected note was followed half the time even with the tool** (4 of 8): the note said the new place and the
  file was written beside the sources. Open.
- **A note for every project has no home in the skill arm.** It was written into the folder's file 8 of 8 times, so
  another project would not get it.
- The two sessions together took as many requests or fewer with the tool where a note was saved (medians,
  tool against skill: `explicit` 6 against 10, `unprompted` 7 against 7, `forget` 5.5 against 8, `user` 6 against 8).

By the rule the tools stay. The `notes` skill that was tried is not shipped.

## R7. `todo`: 116 runs

The question was whether the `todo` tool earns its place: whether a run does more of a many-step task with it, whether
`todo_nudge` should be on, and whether it works at all when used. Arms: `on` (as shipped), `off` (`todo: off`), `nudge`
(`todo_nudge: once`). Eight runs a cell unless said.

| task | setting | arm | runs whole | steps done | calls of `todo` |
|---|---|---|---|---|---|
| 12 chores in one prompt | thinking off | on | 8 of 8 | 96 of 96 | 0 |
| | | off | 7 of 8 | 95 of 96 | - |
| | | nudge | 2 of 8 | 90 of 96 | 0 |
| a five-stage pipeline, 10 checks | thinking off | on | 7 of 8 | 79 of 80 | 0 |
| | | off | 4 of 8 | 75 of 80 | - |
| | | nudge | 7 of 8 | 79 of 80 | 0 |
| a program from a 20-check spec | thinking off | on | 8 of 8 | 160 of 160 | 0 |
| | | off | 8 of 8 | 160 of 160 | - |
| | | nudge | 7 of 8 | 159 of 160 | 0 |
| the same spec | default effort | on | 8 of 8 | 160 of 160 | 0 |
| | | off | 7 of 8 | 158 of 160 | - |
| the chores, cut at 5 turns and resumed twice | thinking off | on | 8 of 8 | 96 of 96 | 0 |
| | | off | 8 of 8 | 96 of 96 | - |

- **The model never called `todo` unasked**: 0 calls in the 64 runs where it was declared, with thinking off and at
  the default effort, in one session and across a cut and two resumes.
- So `on` and `nudge` sent the same requests as far as the tool goes (a nudge needs a list with items left), and the
  spread between them (8 of 8 against 2 of 8 on the chores) is the noise of this instrument, not an effect. Read with
  that, no row shows a gain or a loss from the tool. The tasks were also too easy to tell: every arm is near its
  ceiling.

Then twelve runs with one sentence added to the prompt, "Keep a todo list with the todo tool as you work, and keep it
up to date":

| task | arm | runs | runs whole | steps done | calls of `todo` a run |
|---|---|---|---|---|---|
| the 20-check spec | on | 4 | 3 | 79 of 80 | 2, 2, 2, 2 |
| the 20-check spec | nudge | 4 | 3 | 78 of 80 | 2, 3, 2, 3 |
| the chores, cut and resumed twice | on | 4 | 4 | 48 of 48 | 8, 12, 8, 10 (summed over the three sessions' requests) |

- **When asked, it works.** Every call was accepted, the list ended with every item done, and a session resumed with
  `-c` went on from the list the cut session left (it did not start a new one).
- The nudge had nothing to do in these runs: no run ended with an item left. Its behaviour is held by a test
  (`the_nudge_asks_once_a_run_and_never_twice_and_off_asks_nothing`), not by these runs.

Decision: `todo` stays and `todo_nudge` stays off by default. What is open: this model does not reach for the tool by
itself, so its declaration (759 characters a request) buys nothing here unless a prompt or a project file asks for
it. Whether a line in the system text should ask, and what that costs on short tasks, was not run. Not run either: a
task long enough to be compacted, where a list outside the conversation is most likely to matter.

## R8. The checker that ships, run again: 26 runs

The skill of R2 used the Playwright package. The one that ships uses none: Node's own `WebSocket` and the browser's
debugging port. It was run on the four pages of R2, the `skill` arm only.

| checker | tongs | fixed | median wall | median requests | output tokens | slowest run |
|---|---|---|---|---|---|---|
| R2's, with Playwright | main, `page` not declared | 16 of 16 | 13.8 s | 5 | 8,206 | 19.4 s |
| the new one, first version | main, `page` not declared | 10 of 10 | 62.0 s | 14.5 | 24,561 in 10 runs | 253.3 s |
| the new one, with the fix below | this change | 16 of 16 | 14.8 s | 5 | 8,866 | 22.8 s |

The first version started the browser without `--disable-dev-shm-usage`. The shell sandbox keeps `/dev/shm` read-only,
so the browser ended at once, and in every run the model worked out its own way to start one (111 shell calls that
drove a browser in 10 runs). Run by hand outside the sandbox the checker had passed, which is why this was found only
here. The batch was stopped at 10 of 16 runs, the flag was added, and all 16 were run again on the build of this
change. The pages were fixed in every run of every row: the failure cost time and tokens, not results.

## What changed in tongs

- `page`, the page check (`page_check`, `--no-page-check`), the browser keys (`browser`, `browser_gpu`,
  `$TONGS_BROWSER`, `$TONGS_BROWSER_GPU`) and `move` are gone. A config file that still holds one of the keys, and a
  permission rule that names `page` or `move`, is refused by name with what to do. A hook matcher that names them still
  loads and matches no call.
- `tongs config --init` writes the `browser-check` skill beside the config file, and writes it for a config that is
  already there. The checker needs Node 22 or later and a Chromium-family browser on the machine, and no package.
- The wire version did not move: the tool list is part of a session's header, as it was when `page` and `skill` were
  added. A session made before this keeps the tool list its header holds; a tool that is gone is said to be unavailable
  when the session opens.
