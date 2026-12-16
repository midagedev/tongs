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
| `remember`, `forget` | MEMORY_DECISION | MEMORY_WHY |
| `todo` | stays | TODO_WHY |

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

`docs/size.md` records the page tool's arrival as +393,216 bytes of the shipped binary. SIZE_AFTER

The declarations, in characters of the request: `read` 721, `list` 542, `grep` 1,077, `write` 506, `edit` 623, `move`
433, `shell` 950, `page` 661, `remember` 754, `forget` 507, `todo` 759. Calls over the 55 runs of R1 and R2: `shell`
372, `edit` 146, `read` 140, `list` 52, `page` 23, `skill` 16, `write` 9, `todo` 3, `grep` 3, `move` 2, `remember` 1.
Those runs were single tasks with thinking off, so they say nothing about `todo` and memory in long work: R6 and R7
were run for that.

MEMORY_SECTION

TODO_SECTION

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
