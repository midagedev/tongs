# Changelog

The changes of each release of tongs, newest first. A release's section is also the text of its draft on GitHub
(`tools/release/changelog-section.sh`).

Versions follow [semantic versioning](https://semver.org/) with the usual reading of 0.x: before 1.0 a minor version may
change the public API of `tongs-core`, the journal format and the bytes a request sends.

- **Journal.** A journal line carries its format `v`. This build reads v1 and refuses any other by name
  (`unknown_version`), so a journal written by a newer tongs is never read wrong.
- **Requests.** A change to a byte the wire function writes bumps the wire version and moves the cache prefix: a session
  made by an earlier release re-reads its history once on a server that cached it. Each such change is a `PREFIX_MOVES`
  entry in `crates/tongs-core/src/wire.rs`. One that moves only messages a server may refuse as they were keeps the version and
  is named in its entry.

## 0.1.17 — 2027-01-02

- **The screen says things in plainer words.** What the engine holds is `cached` or `not cached`, and what it must read again is `reload` (they were
  `warm`, `cold` and `re-read`): `99% cached`, `not cached · ~7 s to reload up to 18k`. The approval card asks a question (`Run this command?`) and says in the choice what "always" covers. The
  status line says `waiting for your answer`. An MCP call reads `files · search` and its arguments, in `tongs run` too; the card shows the arguments as they were sent, and `v` shows all of them where they do not fit.
- **"Always" is offered only for what the card shows whole.** A card that had to cut the command, the path, a warning or the words of the "always" still took `a`. Now all of them must be on the
  screen uncut; only the lines of a change and the arguments of an MCP call may be cut. Otherwise the card offers `y`, `n` and `v`, in the whole view and on the one-row card alike. A long path takes more rows
  and is not cut. A hook's reason and what a `shell` call does to jobs stand above the command, and a card that cuts one says so. A change with no preview names its file. In `tongs-tui`, `ANY_CALL` is new.
- **A command and a path are shown with every space.** The approval card, its whole view and the `!` line drew `rm -rf "Client  A"` as `"Client A"`, which is another folder. Spaces are kept now.
  A tab is drawn as `␉`, and a space that the end of a row or of a line would hide as `␠`. The rows of a call, `/inspect`, `/jobs` and the hooks listed by `/hooks` do the same. A no-break space, a zero-width space and any other
  blank or letter that no one sees are written by their number, `Client\u{a0}A`. A hook's reason, a thought and a command's output wrap as plain text.
- **A very long word no longer ends the chat.** A command, an argument, a hook's reason, a title or an answer with a word of some 65,000 characters or more (`echo <base64> | base64 -d > f`) stopped
  `tongs chat` with a panic. The time to wrap such a word grows with its length now and not with its square.
- **What `/server` answers is drawn when it comes.** In an idle chat, an answer that came after the command's row was drawn stayed off the screen until the next key or event. So did what `/jobs N` says of a
  job that has ended and what `/jobs kill all` says with nothing running.
- **A row shows its outcome at a glance.** The time is always dim and only a failure is red, and the error's name is said once. A stop check that passed has a green `✓` row, one that failed a red `✗` row.
- **`/mode`, `/model` and `/help` are easier to read.** `/mode` and `/model` mark the row `in use`, `/model` lists each engine's model and host, and `/help` groups the commands with one short row each and its shortcut at the right.
  `/` lists `/new` before `/sessions` now. In `tongs-tui`, `Engine` has `model` and `host`.
- **A failed command shows its last lines.** The row under it has up to five lines of output, where it had one; the model reads what it read before. A reopened session shows the same rows, also where the call stopped jobs first; where a command ended and left a job running, only the open chat has a row that names the job: reopened, a failed command shows the job's line among its last lines and one that succeeded has no row.
  In `tongs-core`, the line of `Said` may hold several, `said_of` reads it from a result's text, and `JobStarted` has no `row`. The lines are read after the hooks, so a word a hook took out is not in the row either.
- **A diff reads as code.** It has the language's colours on a terminal with true colour, one line number a row, and a `⋮` where lines are left out, in place of the `@@` row.
- **A change of blanks shows in a diff.** A tab made four spaces (a Makefile that stops working) gave two rows that looked the same. Where a diff holds both tabs and runs of spaces its tabs are drawn as `␉`; blanks at the end of an added line are `␠` and `␉`, mixed line endings show as `␍`, and a no-break space or a letter that draws nothing is written by its number in a changed row.
- **The start is quieter.** The thinking budget the open session sends, or that it sends none, is the last line of `/config`, and the note that tells the model its folder, system and date is in `/inspect`. What a server refused is still said at the start, and an
  unknown context size says what to set. In `tongs-tui`, `UiEvent::Told` is new.
- **The opening is larger and says more.** Beside a bigger Gleed stand the version and four rows: the model and its context window, the server and its address, the folder with its branch and project file, and the
  mode with where the model's `shell` may write. A terminal under 64 columns or 24 rows keeps the small drawing. In `tongs-tui`, `UiEvent::StartsWith`, `StartFacts` and `CommandWrites` are new.
- **A change that is one line too long for its place is shown whole**, where a row said `… 1 more line not shown`.
- **The session list keeps the model and the time.** On a narrow terminal the price of a session that is not cached replaced them. Now that price gets shorter first, then the folder goes, and a long model name is cut with a mark.
- **The bottom rows say less.** At rest the keys are `/ commands  ? keys`, and `?` on an empty line lists the rest. The mode is beside the model, `mode all` in the warning colour; a short or narrow terminal
  keeps it on the rule. The path through the conversation shows once it has branches. The wait for the first token is in `/stats`, and on the line where `show.speed` names it.
- **Keys have one form**, `ctrl+e`, `shift+tab`, `enter`, `esc`, on the screen, in `--help` and in the docs. A narrow list leaves out whole hints, never part of a key's name.
- **A message stopped while its hook runs is said to be lost.** With Esc or Ctrl-C while a `user_prompt` or `session_start` hook ran, the message
  stayed on the screen of the chat, was not in the session, and the model never read it. The chat now says so, and that Up goes back to it;
  `tongs run` says it on stderr, unless a second signal ends it at once. A `session_start` hook that was stopped runs again with the next message. In `tongs-core`, `RunEnd::lost` says it, and `Session::end_session` returns whether its hooks were cut (`SessionEndVerdict`, an enum now).
- **The chat says when it ends a `session_end` hook.** It waits 5 s for them at a quit, at `/new` and at a change of session, whatever
  their timeout, and ended one that took longer without a word.
- **`/hooks trust` with a wrong hash** no longer calls hooks untrusted that are trusted and running, nor lists them twice.
- **The end of a chat says what was not sent.** A message that waited for the turn, a text in the composer, and a message sent while a `!` line was being
  stopped left without a word; what was typed while `/new` ran was gone when a signal ended the chat.
- **A message sent just as a run ends is shown as running.** Where that run returned with an error, the chat looked idle and Esc
  did not stop the new turn. A message or `!` line stopped in that moment is said not to be sent.
- **A draft under a recalled prompt is kept.** With a message waiting for the turn, a draft in the composer and Up pressed, Esc gave back the waiting message and lost the draft.
- **A draft is kept when an earlier message is chosen for an edit.** It was replaced without a word. It now comes back when the edit is sent or given up.
- **An edited message whose branch is refused** is said not to be sent, and what was typed while a move in the tree was out is a draft again when the chat ends.
- **A long answer is drawn while it comes as it is drawn at once.** A list with every item written `1.` started again at 1 where its rows had become final
  (`1. 1. 1. 2. 3.`). A paragraph that ends in blanks or a closing mark, with code, a table or a title on the next line, had an empty row or a lone `_` after it. The line under an underlined title stayed as a row. Code with CRLF
  line ends had an empty row in it.
- **Two tongs processes that change the config file at the same time no longer undo each other.** `tongs config set` beside another one, or beside a chat that kept a trust decision, could say that its change was written and lose the other's.
- **A stop check that still fails at the end of a turn is told to the model as it is.** After such a check has sent the model back twice, the turn ends and you are shown the findings, but with your next message the model read
  that it should fix them and that tongs would hand them back.
- **A draft is kept when a recalled prompt is changed or sent.** With a draft in the composer, Up and then Enter, or any key that changed the recalled
  prompt, lost the draft without a word. It now comes back once that prompt is sent or cleared, and is named at the end of the chat.
- **Ctrl-R finds Korean typed on a terminal that sends its letters apart.**
- **A table too wide for the screen keeps its words.** Where its cells stand one under another, a long one was cut at the edge; it wraps now.
- **A paste on a card or a list rings the bell.** It was dropped without a sign, and still is not taken.
- **A session whose file is gone says so.** Where the journal of the open session was deleted or moved, the error named only a session that is not in the store.

## 0.1.16 — 2027-01-01

- **A hook's verdict stands when the hook leaves a process behind.** A hook that had ended, but had started a process that
  still held its output open, was waited for until its timeout and then counted as failed (`hook_timeout`), so a command that
  a `pre_tool` hook had denied ran. A hook that has printed something, or failed, has now answered when its program ends;
  what it left is ended 500 ms later. One that ends in silence is waited for as before.
- **Ctrl-C and SIGTERM end a `session_end` or `notify` hook of `tongs run`.** They were not heard until the hook ended by
  itself or by its timeout. The run has ended by then, so its result and its exit status stay as they are; the hooks that are
  left do not run, and a row on stderr says so.

## 0.1.15 — 2027-01-01

- **A session goes on after the disk was full.** A start asks a server once whether it takes a thinking budget and keeps the
  answer. When the answer could not be written, or its file was removed, `tongs run -c` and `tongs chat -c` refused the
  session from then on (`session_effort_not_taken`), also with room on the disk again. Now the server is asked again. When it
  settles nothing, the start ends as `effort_unsettled` and says why.
- **The chat says what the model does not read.** When a message, an answer or a call's result could not be recorded, the
  text stayed on the screen and the chat named the failed write only. It now says which of them is not in the session, and
  what to do. In `tongs-core`, a journal entry that could not be written is `JournalError::NotWritten`, no longer `Store`, and
  `RunError::lost` says what it was.

## 0.1.14 — 2027-01-01

- **A session stopped while its history was being summarized can go on.** When a run was stopped then (Ctrl-C, Esc in the
  chat, `--timeout`) with the context full, the next message ended as `context_full`, every time when the session held that one task, and `/compact`
  said that there was nothing to compact or kept the whole tool loop. The loop's rounds before the last one are now
  summarized, and the last round, whose results no answer has read, is kept with the new message.
- **A run whose request comes close to the window's end can go on.** When a request left less than some 700 tokens of the
  window, its history was not summarized (`summary_no_room`) and the run ended as `context_full` soon after. The history is
  now summarized up to an earlier step, whose request leaves the summary room, and the steps after it are kept, where they
  fit. The same holds for `/compact`, and for a summary that would have had under 1,024 tokens. A window that two or three
  steps fill can still end a run. In `tongs-core`, `compaction::Line::room` is gone.

## 0.1.13 — 2026-12-31

- **A run on a server that names no cached count compacts before its window is full.** Such a server's `usage` has
  `prompt_tokens` and no `cached_tokens`, and tongs dropped both, so it did not see the window fill: it summarized only once
  the server had refused a request as too long, when there may be no room left for a summary, and the run ended as
  `context_full`. The prompt's size is now kept, in the journal as `usage.prompt` with no `cached`. A tongs up to 0.1.12 cannot
  open a session that holds one and calls its journal damaged; it is not: open it with this release.
- **A call that was cut off no longer ends the session on a server that parses past calls.** Its arguments went back as they
  came, `{"command":"cd /`, and such a server answers 400 to that request and to every later one. They are now sent closed
  where they were cut, or without the part that cannot be read. The journal keeps them as they came. Request bytes change only
  for a session that holds such a call, and the wire version stays 1.
- **An answer whose connection is cut is asked for again.** It ended the run at once, though a stream that went silent was
  asked for again. The request is now sent again as it was, up to five times after 1, 2, 4, 8 and 16 s, the half answer is
  dropped, and no call of it runs. When the retries run out the run ends `engine_unavailable`, exit 75 as before, with the last
  half answer in the journal. `tongs run --script` and `-p` measure a server, so there a cut still ends the run.
- **The chat keeps a broken-off answer apart from the one that follows.** When a stream failed half way and was asked for
  again, the new answer went on in the same paragraph as the old half, and a copy of the answer held both.

## 0.1.12 — 2026-12-30

- **Chat: an answer with an image in it can no longer hang the chat.** Where `![a chart](p.png)` followed a word with no blank
  between and the word filled a row to its last cell, a long answer that was still streaming made the chat add rows to the
  scrollback without end. The code that did this is in every release before this one.
- **`shell` finds the packages of a toolchain that is not in its default place.** A command got seven variables and no
  `GOPATH`, so in an image with `GOPATH=/go` a `go build` saw an empty module folder and tried the network; `CARGO_HOME`
  and `JAVA_HOME` were missing the same way. Ten variables that say where a toolchain and its packages are now reach
  the model's commands, the hooks and the MCP servers where they are set (`SECURITY.md` lists them). `GOPROXY`, a token,
  `PYTHONPATH`, `VIRTUAL_ENV` and every other variable is still passed only if you name it with `--shell-env`. No request
  byte changes; the `policy` entry of a session's journal lists the new names, so a session that is taken up again with
  other names than it had gets one more such entry.

- **Chat: more of what names a place can be clicked.** The file on the row of a `read`, `list`, `write` or `edit` is a
  link to it, also where several calls share one row and only the end of the path is shown. A web address written in an
  answer as plain text or in backticks is a link on every row it wraps to. One that may not be whole gets none, since it
  could lead to another place: cut short (`…`, `/.../`), with a blank to fill (`{id}`, `$ID`, `/:id`), with letters outside
  ASCII in its path, or drawn without a marker it was written with (`/__init__.py`). The rows of one link carry the
  same OSC 8 `id`, so a terminal can underline them together.
- **Chat: three links to files that had none or a wrong one.** `[x](docs/a.md (a title))` took the title for a part of the
  path; `[conf](www.conf)` was taken for a web host; a `file:` address with a blank in it had no link.
- **Chat: the approval card no longer says that a job is stopped when it is not.** A call with `stop` leaves a job started with
  `keep` and a job of your own running, and does nothing for one that has ended; the card said `stops job 3 first` for them
  too, and now says that it stops nothing, and why.
- **Chat: an escaped character no longer goes missing from a long answer as it streams.** Where the first part of a word
  filled a row to its last cell and an escape such as `\_` or `&amp;` followed, the row was committed as if it held that
  character too, and it was on no row. The journal and the final text always had it.

## 0.1.11 — 2026-12-29

- **Chat: a link to a file can be clicked, and an image shows its path.** `[the plan](docs/a.md:12)` had no OSC 8 link,
  only web and `file:` addresses had one. A path is now a `file:///` link, read from the work folder where it is
  relative, with its line as `#L12`; the path after the label is part of the link, so a long one that wraps can be
  clicked on every row. `![a chart](p.png)` showed `[image: a chart]` alone and now shows `(p.png)` after it, linked the
  same way, and one in a table stays in its cell. A path with a blank in it, `[song](my song.mp3)`, is
  no longer cut at the blank. Bytes outside ASCII are written `%XX`, as the sequence asks. The address after a web link's
  label is part of the link too. No link: a path that starts with `~` or `//`, a bare `#anchor`, `www.example.com`,
  `localhost:3000` and `Makefile:12`, which look alike, a scheme such as `javascript:`, and more than 2,048 bytes. An
  anchor that is no line is left out: `a.md#usage` opens `a.md`. `tongs-tui`: `Ui::work_folder` and
  `Presenter::work_folder` are new, and a relative path has no link without them; `Span::href` of a line that `commit`
  returns can be `file:docs/a.md`, which only `Presenter` completes.
- **`tongs run` keeps its answer when it is told of a job it left running.** A run that answered while its own jobs still
  ran is told so once and asked again, and only that second answer was the final text: "all lab processes are stopped"
  in place of the report. In 11 of 124 runs of one benchmark of questions on code the final text had lost the answer
  this way, one of them empty at `slip_limit` [m: the runs' events, 2026-12-29]. Stdout and `result.text` now hold the
  answer it had given, a blank line, and what it said about the jobs. `--output-schema` still checks the last turn
  alone. No byte of a request changes. A summary made after the run whose request is sent again no longer empties the
  final text.
- **A `shell` call may stop jobs and run a command.** `stop` with a `command` was `bad_arguments`, and two refusals in a
  row end an unattended run at `slip_limit`: of 2,072 Terminal-Bench runs 5 sent that shape (four with a filler command,
  `true` or `echo ok`), and 3 of them ended there with 14 to 24 minutes of their time left, one while restarting the
  server its task is graded on [m: the runs' journals, 2026-12-28]. The jobs are now stopped first and the command runs
  as any does; the result is the stop's line and the command's own. A call the work folder or the sandbox refuses stops
  no job, `stop: "all"` with a `run_in_background` command makes room for the job it starts, and the chat's approval
  card names the stop. A launch that fails after the stop answers with that error alone; the stop is told at the next
  request, as any job's end is. In `plan` mode the whole call is refused and nothing is stopped, where a stop alone has
  nothing to approve.
- **The nudge no longer asks for a `shell` call the tool refuses.** A run told that a job of its own still runs was
  offered "start it again with keep", and `keep` without `run_in_background` is `bad_arguments`: 2 of 87
  Terminal-Bench runs followed the line and lost a turn [m: the runs' journals, 2026-12-28]. The nudge now says "start
  it again with run_in_background and keep", and the refusal says what to send. Only a job started fresh can outlive
  tongs: a group a foreground call hands over writes into tongs's pipe and its group is killed at the exit.
- The `shell` schema's `stop` says it (20 bytes; the first request of `tests/golden/tools` is 9,094 bytes, 9,114 after
  [m: `wc -c`, 2026-12-28]). `tongs-core`: `ShellReport` has a `stopped`.

## 0.1.10 — 2026-12-27

- **`write` and `edit` reach the temp folder.** Models put a scratch script in `/tmp`, and `write` refused it: in 20 of 87
  Terminal-Bench runs with Qwen4-35B-A3B, each a turn lost, the script then sent again or left in the work folder. In
  the sandbox the two tools can now write in the session's own temp folder, `$TMPDIR`, as commands do, and a refusal of
  any other place names it. With no sandbox they can write below the machine's temp folder (`$TMPDIR`, else `/tmp`):
  `--mode all` runs it, `ask` and `edits` ask, and an allow rule for `write` does not grant it. Everything else outside
  the work folder is refused as before. `tongs-core`: `Toolset::shared_temp` is new and off by default,
  `WorkFolder::with_ephemeral_read_only` is `with_session_temp`, `WorkFolder::with_shared_temp` is new, `WorkPath::{is_temp, is_shared_temp}` are new, and `WorkFolderError::Outside` has a `temp`.
- **A thought that fills the context window no longer ends the run.** When the server cut an answer that was one thought
  up to the end of the window, the run sent the whole thought back, was refused as too long, had nothing to compact and
  ended with `context_full`: 2 of 87 Terminal-Bench runs with Qwen4-35B-A3B in a 262,144-token window. Such a thought is
  now left out of the next request, a note asks for a brief one, and the run goes on; a second in a row ends it as
  `length`.
- **One failed summary no longer leaves a run to fill its context and die there.** When the model answered the summary
  request with a tool call, or the summary was cut, empty or not given, the run stopped compacting for good and ended at
  the window with `context_full`, its work uncommitted: 2 of 30 DeepSWE runs with Qwen4-35B-A3B in a 131,072-token window. The
  summary is now asked for again each time the context has grown by a quarter of the way from the line to the window.
  `tongs-core`: `Line::again_after` is new.
- **A run no longer ends at one `520` of a hosted service.** `520` to `524` and `530` are what a Cloudflare proxy answers
  when the service behind it failed. They are now waited for and asked again as `502` to `504` are: up to five times,
  after 1, 2, 4, 8 and 16 seconds, each wait a `retry` event. Before, a single one ended an unattended run, exit 75, with
  its work half done: 3 of 59 runs in one evening of measurements.
- **A `todo` item without a `state` is `pending`, not a refused call.** DeepSeek V4.1 Flash often sends a first plan as
  texts alone: in 75 runs of DeepSWE tasks it was refused for that 18 times in 73 calls, and each time spent a turn on
  sending the list again. The tool's schema now requires only `text`, so the definition in the
  request of a new session differs; an older session keeps the definitions it was made with, so nothing is re-read.
- **A `todo` list with items that are too long is refused once, not once for each.** The refusal names every text over 120
  characters, and the tool's description, which a new session sends, now states that bound. Before, it named the first alone: one run of
  Qwen4-35B-A3B was refused 14 times before its lists were taken, and 8 of its 18 runs met this refusal.
  `tongs-core`: `TodoError::TextTooLong` holds `items`, a list of the new `LongText`, in place of `item` and `chars`.

## 0.1.9 — 2026-12-25

- **The 21st image of a request is no longer refused: the oldest ones are let go.** A request carries at most 20 images.
  When one more would take it over, the oldest go until ten are left, and a note stands in the place of each. The model can
  read the file again; the files stay with the session. An image the model has not answered to yet is never let go: more
  than 20 of those at once are `too_many_images`, whose next step is now one that the model can take itself. The prefix
  moves from the first image let go on, each time with an `images_let_go { count, carried }` event, a row in the chat and
  a line on stderr of `tongs run`. No request of an earlier session changes, as none carries more than 20.
  `tongs-core`: `Event::ImagesLetGo`, `image::{IMAGES_KEPT, images_carried}` and `events::let_go_text` are new.
- **The binary for x86_64 Linux is about 400 KB smaller.** `tongs-tui` is now built for size. A usual frame of the chat
  takes 11 µs in place of 10 (`docs/size.md`).

## 0.1.8 — 2026-12-25

- **The `shell` description says where temporary files go: `${TMPDIR:-/tmp}`, since `/tmp` itself may be read-only.** In one
  run the model wrote a 6 KB script to `/tmp` twice, was refused by the sandbox each time and wrote it again under
  `$TMPDIR` (#35). The tool definitions of a new session change by 70 bytes (`tests/golden/tools/01.request.json`
  re-recorded, the one difference); a session made earlier keeps the definitions in its header, so its prefix does not
  move. The wire function writes nothing new, so there is no `PREFIX_MOVES` entry.
- **The sandbox hint, which names `$TMPDIR`, is also added when the command exited with 0** if a line of its output is a
  denial that names a path under `/tmp`. Before, a script that went on after the refused write got no hint.

- **`read` of a file outside the work folder is judged like a command that reads it, no longer always refused (#35).** It
  asks in `ask` and `edits`, runs in `all`, and is refused in `plan` and, as `needs_approval`, in a `tongs run PROMPT`
  that has nobody to ask. Before, the model read the same file with `cat`. A deny rule for `read`, `shell` or
  `shell(cat *)` refuses it; an allow rule for `read` does not grant it. The other file tools, folders, `/proc` and `/dev`
  stay `outside_work_folder`. In `--events` and `--json` such an effect is `{"kind":"read","outside":true}` with its path.
  `tongs-core`: `Effect::ReadOutside`, `KeyPart::ReadOutside`, `OutsideReads` and `Toolset::outside_reads` are new, and a
  host that does not set it refuses as before.

- **The reuse meter no longer fills up after every answer.** Its bar took a second to fill after each turn, and said what
  the status line already says (`99% warm`). The animation is gone, and the row is drawn only when reuse fell below the
  floor the engine promised. `show.meter` `true` draws it after every turn as before, at its final value at once.
  `tongs-tui`: `SETTLE_MS` is gone, `LONGEST_MOTION_MS` is new, and `Show::default()` hides `ShowKey::Meter`.

- **The chat reports its state to the terminal (#90).** `tongs chat` writes OSC 7501, the Program Status Protocol, when
  its state changes: `working`, `blocked` with `kind=permission` while an approval waits, `done`, `error`, `idle`, and
  `clear` where the terminal is given back. A runtime that hosts the chat can wait for a turn to end without reading the
  screen, and a run too short for a frame of its own is reported too. `blocked` names the tool that asks in `msg`, and
  nothing else of the call. A background job has no report of its own yet. No byte of a request changes.
- **The chat tells the terminal how to open it again.** Where the terminal sets `OSC7577_TOKEN`, `tongs chat` writes
  OSC 7577, the Program Resume protocol: the command that opens the open session, at the start and after `/new`,
  `/sessions` and `/model`, and its withdrawal when you quit. The command repeats what chose the server and what held the
  chat back, and none of the flags that give it more (`docs/chat.md`). No byte of a request changes.
- **Inside battle, letters from the other sessions arrive in the chat.** `tongs chat` recognises a session of battle, the
  terminal app, by itself: a letter starts a turn, or reaches the model after the tool calls of an answer, instead of being pasted
  into the composer. `--no-hooks` turns it off, and the default sandbox still refuses the model's answers (`docs/chat.md`).
  Requests change only there: a note at the start of the session, and the letters.
- **`OSC7577_TOKEN` reaches no program tongs starts**, a `!` line and `$EDITOR` included, and `--shell-env` and `shell_env`
  refuse the name: a program with the token could replace the command the terminal runs again.
- **`tongs-tui`: the module `program_status`, `State::program_status`, `State::takes_letters`, `Ui::take_worked`,
  `UiEvent::Letter` and `UiEvent::UpkeepStarted` are new, and `base64` is public.** The last event starts the run of a
  compaction nobody asked for, whose end leaves the status of the turn before it.
- **The install script names a release that is not there again.** With curl 8.14.1, which macOS 27 has, `--version` with a
  version that does not exist ended in an `awk` error, exit 2, in place of `no_release`, exit 70. Nothing was installed
  then either. The script is read from `main`, so the fix needs no new `tongs`.

## 0.1.7 — 2026-12-21

### Retries

- **A start with an effort does not end because the server was busy for a moment.** Where nothing says whether a server
  takes a thinking budget, a start asks it with one small request. A `429` to that request settled nothing, and with an
  `--effort`, or an `effort` in the engine's entry, the start ended as `bad_value`, exit 64, or for the entry's `effort`
  as `config_bad_value`, exit 78, its work never tried: 6 of 157 unattended runs on a hosted service `[r: a hosted
  benchmark batch]`. Such a start now asks again by the rule a run's requests have (429, 502, 503, 504, 529 or a lost
  connection; after 1, 2, 4, 8 and 16 s and for a `429` once more after 30 s, or after the server's `Retry-After`), the
  last time within 75 s, and each is given 10 s. `tongs run` shows each wait on standard error, not with `--json` or
  `--quiet`, and `tongs chat` before it opens. That this is long enough for such a service is not measured `[u]`. A
  start that goes on without an answer, a `/model` move and `tongs doctor` ask once and wait at most 10 s, as before.
- **An effort the server could not settle is `effort_unsettled`, not a usage error.** When the server is still busy
  after that, or answers 408 or 500, stays silent or cuts its answer, the start ends with exit 75 and says what it
  answered; exit 69 when it is gone or the quota is spent. The effort is never dropped. A 400 or 422 is kept as a
  refusal and ends as before, and so does a 401, 403 or 404: exit 64, or 78 (`config_bad_value`) for the entry's
  `effort`.
- **With such an effort, `--timeout` counts the question.** A wait that the time left cannot hold is not begun
  (`effort_unsettled`), and a server still silent when the time is up ends the start with exit 81. Without one the limit
  begins after the question, as before.
- **A signal ends the question.** Ctrl-C or SIGTERM while a start waits for the answer ends a run or a chat at once, where
  it was heard only after the answer.
- **`tongs-core`: `probe::ask_budget_while_busy` is new,** with its `BusyQuestion` and `AskAgain`, and `probe::NoAnswer` has
  `QuotaSpent`. `probe::ask_budget` is as it was.
- **More z.ai 429 codes end at once.** z.ai's error-code page (https://docs.z.ai/api-reference/api-code, read
  2026-12-19) lists ten more codes with HTTP 429 that waiting 331 s cannot get past. `1113` (balance spent) and `1314`
  (enterprise package expired) now end `quota_spent` (exit 69) and say to renew or top up, as `1309` does. `1308`,
  `1310` and `1316` to `1321` (a usage limit of 5 hours, 7 days, a week or a month, reset at a time the message names)
  also end `quota_spent` at once, and the line, which quotes the server's message with its reset time, says to run
  again after that time. Each burned 331 s before and ended `rate_limited`, exit 75, with "wait a while". The reset time
  is not read and no wait is planned from it: no body with one was observed, and the page does not give its format
  `[u]`. This holds in a turn and in a compaction. The effort question at a start ends at once too, but its line says
  only that the quota or balance is spent, with neither the reset time nor the step. `1302` (request rate) and `1305`
  (overload) are retried as before.

### Tools

- **Output a `shell` result cut is kept, and the result says where.** Past the 30,000-byte cap a result keeps the head
  and the tail, and the bytes between were lost. Once a call's output passes the cap, tongs now writes all of it, and
  then the rest as it arrives, to `<state>/sessions/<id>/logs/shell-N.log`, and the cut result's marker names that file
  by the path the file tools take: `[... 41233 of 71233 output bytes not shown; all of it is in PATH]`. Output that fits
  writes nothing to disk. `read`, `grep` and `list` open that folder of the session's own though it is outside the work
  folder, read-only, and nothing else of the state directory; a command, sandboxed or not, can read it too. A call its
  limit or a cancel stopped keeps what it printed; a file holds at most 64 MiB, and the marker says when it holds only
  the first part. N counts on across a reopen and a branch, and a number a result named is never given again. A folder
  or disk that cannot take the file leaves the call as it was, with the old marker; so does a host whose store has no
  folder. Only the marker's text changes: the description and the schema do not, so the cache prefix does not move.
  `SECURITY.md` says what is now on disk, and that the marker gives the model the state directory's path.
- **What a `shell` call leaves running is kept as a job, and `run_in_background` starts one.** In 21 of 157
  Terminal-Bench runs of 0.1.6 (14 tasks) a server or a long job the model started with `&` or `nohup` died when its
  call ended, and the model then copied the `perl … setsid` line a result gave, 45 times, each with calls and idle
  waits after it; one run hung on a daemon that held the output pipe `[m: trial journals, tongs 0.1.6, Terminal-Bench
  2.1, 157 runs]`. Now a call in a session that ends with processes still running in its group (after a 50 ms second
  look, so a pipeline member the closed pipe is ending is not taken) returns its output and `[3] still running in the
  background: pid PGID, log PATH.`, and the group's output goes on into the session's `logs/shell-3.log`.
  `run_in_background: true` starts a job at once (`keep: true` with it leaves the job running after tongs exits, out
  of its reach). When a job ends, the next request carries one note, `[3] exited C after T: COMMAND (log: PATH, L
  lines)` and its last 3 lines (20 on failure); a chat whose turn has ended starts a turn for it once the composer is
  empty, and in a chat the model's job line says so: `You are told when it ends, in a new turn if yours has ended, so
  do not sleep or poll for it.` Without it the model polled the job or ran `sleep` instead of ending its turn in 2 of 3
  takes of one task, and with such a line in the prompt it ended its turn `[r: #94]`; that the job line does as much
  is not measured `[u]`. `tongs run` never adds it, so a run's results and requests are as measured.
  `stop: "3"`, `"%3"` or `"all"` stops the model's own jobs, with no approval: `SIGTERM` to the group, `SIGKILL` after the grace, from tongs, so the
  macOS sandbox no longer refuses it. At most 8 at once. The end of the session stops them, and `tongs run` lists them
  in its result as `jobs`; a run that answers while its jobs still run is told so once and goes on. A call with no
  session (a stop check, a hook) still stops what it left. A reopened session knows an earlier process's jobs only by
  the results in its history.
- **Chat: `/jobs`, `!cmd &`, end rows and a quit that names running jobs.** `/jobs` with no job says so (with jobs it
  opens the list below); `/jobs 3` shows the end of its log; `/jobs kill 3`, `%3` or `all` stops jobs, during a turn
  too. A `!` line that leaves a process running (`!npm run dev &`) keeps it as a job that never wakes the model. A job's
  end is a transcript row, between turns too: `[3] done · exit 0 after 2m 3s` (`40s` under a minute); a failure is in
  the warning tone and keeps its name, `[4] failed · exit 1 after 4s (job_ended)`; `[3] ended …` is one kept from what a
  line left running, whose exit is not its own. The note the model is told is a dim row under it, `· note: told the
  model [3] exited 0 after 2m 3s: npm test (log: logs/shell-3.log, 40 lines)`, a row for each job one note names, the
  log named by its folder and file as on the start row, so the row fits; the journal keeps the whole note. The first
  quit with jobs running names them (`there are running jobs: [3] npm run dev — quit again to stop them and leave
  (jobs_running)`), kept ones as staying, and so does the first `/new` or opening of another session; a signal is never
  held. The approval card says when a call runs on as a job.
- **Chat: running jobs are on the screen.** The status rule counts them (`2 jobs`, only while one runs), and rows above
  the rule, at most three, name each with its time and its log's last line (`● [3] npm run dev · 1m12s · Listening on
  :3000`), a new last line as it is printed, at most four times a second (`LAST_EVERY`, the last of a burst at the end
  of its quarter second), the third `… N more · /jobs` when more run; a narrow screen drops the last line and then the
  command, and a screen of 6 rows or fewer draws none. The mark is still `●` between turns, so an idle chat redraws once
  a second for the time only. `show.jobs: false` hides the rows; the count stays. `/jobs` opens a list (`↑↓ move  ⏎
  follow  x stop  esc close`, on the row under the title where the keys do not fit beside it, as at 40 columns): Enter
  follows a job's log, its last 16 KiB read again once a second by the chat's own timer (`esc back`, kept where a long
  command is cut to make room, dropped where even 12 columns of title would not fit beside it), `x` asks `x again to
  stop [3]` and a second `x` within a second stops it, as Ctrl-C's quit does, and an unanswered `x` lapses after that
  second (#93). `/jobs 3` and `/jobs kill 3` work as before. A job's start is a dim row: under the call's card (`[3]
  running · pid 4242 · logs/shell-3.log`), and for a `!` line in the transcript. `tongs-tui`: `Ui::due`, what an open
  view owes by the clock, is new; `tongs-core`: `Jobs::changed` also wakes on a job's new last line, at most four times
  a second a job and by one timer for the last of a burst, and `Session::wakes_on_jobs` and `Jobs::wakes` are new.
- **Chat: the jobs count outlasts the rest of the status rule.** On a narrow screen the right part of the rule (path,
  mode) is cut with `…` to keep `2 jobs`; the count is dropped only when it does not fit even alone.
- **Chat: Ctrl-B moves the model's running `shell` call to the background.** The hint row says `esc stop  ctrl-b
  background` while one runs; the call returns at once with only `[N] still running in the background: pid PGID, log
  PATH.` (a command that left a process also returns its output), and the command runs on as job [N] with what it
  printed so far at the head of its log and its own exit as the job's end. The timeout no longer applies to it. A `!` line is not
  moved. A move that cannot be made says why on a dim row: `no room for another job: at most 8 run at once
  (too_many_jobs)`, its slots taken under the table's lock so two moves never pass the most, or `no call to move: a
  job needs this session's logs folder for its log (no_job_log)`. Under tmux, whose prefix is Ctrl-B, press it twice.
  `tongs-core`: `Jobs::move_running`, returning `Result<usize, MoveRefused>`, is new.
- **The tool definitions of a new session change: the `shell` description's sentence on longer jobs is rewritten and
  its schema gains `run_in_background`, `keep` and `stop`, with `command` no longer required** (391 bytes;
  `tests/golden/tools/01.request.json` re-recorded, the one difference). A session made earlier keeps the definitions
  in its header, so its prefix does not move; what its calls leave running is kept all the same. The wire function
  writes nothing new, so there is no `PREFIX_MOVES` entry, as for the change to `grep`'s description in
  362e08d0.
- **A pipeline's exited member is not a process left running (Linux).** `tar xzvf f | head` was told as having left a
  process running (3 calls of the same runs): the closed pipe ends gzip after tar, and under a PID 1 that never reaps
  it stays a zombie in the group. A member that has exited no longer counts.
- **A `pkill -f` of a call's own words no longer ends the call:** a command with a list, a pipeline, a `&`, a
  subshell or a substitution in its text (`pkill -f server.py; python3 server.py &`) reaches sh through a variable sh
  drops before the text runs, not in its argv, where pkill found it and ended the call with exit 143 before the rest
  ran (3 calls in 157 Terminal-Bench runs of 0.1.6). A lone command is handed to `sh -c` as before, so its exit, a
  signal that kills it and sh's own lines are as they were; under a dash `/bin/sh` (Debian, Ubuntu), which does not
  run a lone command in its own place, a lone `pkill -f` of its own words still ends its call. For the others, dash's
  error lines begin with `eval: `, and bash-as-sh exits 1, not 2, on a syntax error.
- **`tongs-core`: `Session::end_session` returns `(JobsLeft, Result<(), SessionError>)`,** with `tools::Jobs`,
  `JobView`, `JobEnd`, `Which`, `JobsLeft` and `KeptJob` new, and `Session::jobs`, `wake` and `nudge_jobs`; `ToolError`
  has `TooManyJobs`, `NoJobLog` and `JobOutsideRun`, `NoteKind` has `Job`, `ShellReport` has `job` (a `JobStarted`:
  the model's `line` and the screen's `row`), `Said` has `Job`, `Executor` has the provided `spawn_kept` and
  `RunningCommand` the provided `group` and `keep_left`.
- **`tongs-core`: `Effect::Process` and `KeyPart::Process` carry `runs`, a `Runs`** (`Foreground`, `Background`,
  `Kept`): an "always" for a command in the foreground (`process:CMD`, the key it always had) does not cover it as a
  job (`background:CMD`) or kept past tongs (`kept:CMD`), and an `allow` rule never covers a kept job; mode `all` asks
  nothing, as before. A struct literal or a pattern without `..` needs the field.
- **`tongs-core`: `Store::logs` is new,** a provided method (`DirStore` names `<session>/logs`, other stores `None`), and so
  are `WorkFolder::with_logs`/`logs` and `ShellReport::log` (a `KeptLog`). A struct literal of `ShellReport` needs the
  new field.
- **A command gets no descriptor tongs was started with (#45).** A `shell` command, an MCP server and a hook inherited
  every descriptor tongs was started with that lacked close-on-exec: a `--config <(...)`, or one the program that
  started tongs left open. `tongs` now marks them close-on-exec as it starts, keeps reading its own, and no child gets
  them. On macOS a pipe or socket opened on another thread in the instant a command starts can still reach it.
- **`tongs-core`: `inherit::mark_inherited_descriptors` is new** (Unix). A program that links `tongs-core` calls it once
  at its start, before it builds a `Toolset`, so its commands, hooks and MCP servers get none of its inherited
  descriptors; `tongs-core` changes no descriptor of a host's by itself.
- **A `shell` or `read` result is cut at the smaller of 30,000 bytes and an eighth of the context window.** The cap did
  not look at the window, so on a server whose `/props` reports `n_ctx` 16,384 one cut result (about 7,500 tokens)
  took almost half of it, and a turn ended `context_full`. Where the engine names its window, a result is now kept to
  window / 8 tokens at 4 bytes a token: 16,384 tokens give 8,192 bytes, 32,768 give 16,384, and 61,440 and above keep
  30,000. A window the server does not name keeps 30,000, so a run on a large window sends the same bytes as before. A
  `shell` result's full output still goes to `logs/shell-N.log`, and the marker names it with the new byte counts. A cap
  the host set below that share stays.

### Cache release

- **A server that declares `cache_release` is told which requests are one session's, and when it is done with.** Where
  `/props` carries `"cache_release": 1` or later (`bloomery-serve` from 0.4.12), every chat request of a session carries
  `"cache_key"`, 32 lowercase hex digits the same for the whole session, after a reopen and on every branch, and not the
  session id; it is derived from the session's random ids (its id and its first entry's), so the journal is unchanged
  and a session made before has one. It is written after the other fields and before `stream`, in no digest and not to
  the count route; a server that does not declare `cache_release` gets the same bytes as before, so the wire version is
  unchanged and there is no `PREFIX_MOVES` entry. The route is never tried to find out
  ([servers.md](docs/servers.md#cache-release)).
- **`tongs run` asks such a server to drop the session's cache at its end**, after its jobs are stopped: on an answer,
  an error, `--timeout`, Ctrl-C or SIGTERM, and on any failure once the session is open. One `POST /cache/release`,
  waited on at most 2 s and never again; a failure changes neither the result nor the exit code. `--json` gives the
  answer's counts as `released`, `null` when nothing was asked or the request failed; when the server let something
  go, the totals on standard error say what before `session ID`: `released 3 states (179 MiB), 1 slot` (`states`
  with `host_bytes`, `slots`, and `pending` as `N busy slots when its request ends`), and an answer of zeros says
  nothing.
- **`tongs chat` does so only when the engine's entry says `cache_release = "end"`** (off by default, so `tongs chat -c`
  finds the cache warm): on quit, `/new` and opening another session, never during a turn. A release that let
  something go is one dim row, `released this session's cache on the server: 3 states (179 MiB), 1 slot`, and so is a
  failure.
- **`tongs-core`: new** `ids::CacheKey` (with `CacheKey::of`), `engine::{Released, ReleaseError}`, the defaulted
  `Engine::releases_cache` and `Engine::release_cache`, `run::Session::release_cache`,
  `wire::ChatRequest::{with_cache_key, cache_key, body_without_cache_key}`, `Declaration::cache_release` with
  `Declaration::releases_cache`, and `Route::CacheRelease` (`Route::ALL` has 13 routes).
- **Size:** +33,104 bytes of the file (one more 16 KiB page), +18,655 bytes of sections on `aarch64-apple-darwin`; the
  x86_64 Linux file was not built.

### Cache reuse

- **A broken prefix cache now names where it broke.** When a turn falls below its reuse floor (`missed`, `displaced` or
  `unknown`), or has no reuse floor (`no_floor`) because the prefix moved or the engine declares no reuse model and
  cached tokens fell below the previous prompt (with one-token slack for a top-level field change), tongs diffs the
  request shape against the previous request on the same engine (header, top-level fields and per-message prefix marks)
  and reports whether the client moved the prefix (`header_changed`, `top_field_changed`, `item_diverged` with
  `compaction`, `branched` or `reasoning_rule` when known, or `shortened`) or the client sent the same prefix and the
  server dropped cached tokens (`template_reasoning_strip` when the engine's `PastReasoning::Dropped` fact explains the
  drop past a new user boundary, `cache_refused` when the server named an eviction or refusal, or `unexplained`). Turns
  that meet their reuse floor (`met`, even if the prefix or a field moved), first turns and turns without reported usage
  emit nothing. `tongs run` (both prompt and `--script`, outside `--json` and `--events`) prints one `prefix_break:`
  line on standard error without changing standard output; `tongs chat` shows it as a dim row under the turn's meter;
  `--json` and `--events` add a `cache_break` object to `turn_ended` only when a break occurs. Reopened sessions (`-c`)
  rebuild the previous request shape from the journal, so neither the journal format nor the request wire bytes change.
- **`tongs-core` and `tongs-tui`:** `outcome::{CacheBreak, PrefixDiff, HeaderPart, FieldDiff, LocalWhy, ServerCause,
  ItemRole, ItemMark}` and `UiEvent::CacheBreak` are new, and `Event::TurnEnded` gains `cache_break:
  Option<Box<CacheBreak>>` (a struct-variant literal or pattern without `..` needs the field).

### Chat and sandbox

- **A long message in the composer is drawn whole.** Each wrapped row lost its last character on the screen, so at
  100 columns `… Then end` stood over `our turn` and `… report its re` over `ult`; the message sent was always whole.
  The `[N/M]` that says which row the caret is on, when the input is taller than the rows it has, was never drawn for
  the same reason (a limit given as a room, not a column); it is now.
- **`tongs chat` ends when its terminal goes away (#83).** A closed stdin or a PTY hangup was read as "no input yet",
  so the chat spun one core and never exited. It now ends as on SIGHUP (exit 129), keeps what it was saving, and a
  write error on the dead terminal during a signal shutdown no longer replaces the signal's exit code (143 or 129)
  with 74.
- **On Linux the shell sandbox lets a command open the GPU (#82).** Under Landlock, `/dev/nvidia*` and
  `/dev/dri/renderD*` character devices may be opened for writing, each node alone and `/dev` not widened, so GPU
  tools and headless Chromium no longer fall back to software. `tongs config` prints `sandbox_devices` (the nodes, or
  `-`).

### Binary size

- **The engine is built once (−183,152 bytes of the file, −182,726 bytes of sections on `aarch64-apple-darwin`; the
  x86_64 Linux file was not built; no output change, the streamed reply no slower):** the `tongs` crate awaited
  `tongs-core`'s connect, status, sample and shell futures and so built them, and the hyper client under them, a second
  time at `opt-level = "z"`; they are now boxed and built once. `system/core.md` is embedded once, and character cuts,
  first lines and the `tongs` crate's capped file reads, written many times, are one helper each `[m: docs/size.md]`.
- **`tongs-core`: `Transport::status`, `OpenAi::connect` and `OpenAi::sample` return a `BoxFuture`** where they were
  `async fn`s; a caller that awaits them is unchanged. `OpenAi::connect_ready` takes its notice as
  `&mut dyn FnMut(Loading)`, so its future is not `Send`, even for a `Send` closure. New: `text::{cut_chars, fit_chars,
  first_line}` and `BudgetField::name_or_default`.
- **The blocking helpers wait in one function each (−82,720 bytes of the file, −70,752 bytes of sections on
  `aarch64-apple-darwin`; the x86_64 Linux file was not built; no output change, the store and tool paths timed and
  not seen slower):** `DirStore::blocking` and `tools::support::blocking` were generic over their result, so the wait for
  the blocking pool was compiled once per store operation and per tool call site; the result is now handed back boxed and
  the wait is one non-generic function `[m: docs/size.md, "The blocking helpers' result type erased"]`.
- **The job rows, `/jobs`, the chat's job line, the release rows and the composer's last column as fixed in this
  build: +32 bytes of the file, +5,024 bytes of sections on `aarch64-apple-darwin`** (7,799,712 to 7,799,744 bytes;
  sections 7,665,741 to 7,670,765); the x86_64 Linux file was not built.

## 0.1.6 — 2026-12-17

This release comes from reading where tongs failed. It was run on Terminal-Bench 2.1, the 87 tasks of the public Harness
Leaderboard three times each with Qwen4-35B-A3B, and what its failed runs showed was fixed where the harness could help:
installing what a check needs, the time left, a container's limits, a process killed for memory, a thought cut short, a
server that says to wait, and a shorter system text.

A build from the middle of that work (`4174c548`) passed 182 of 260 scored attempts: 70.0 %, 95 % interval 61.7-78.1 %
`[m: 87 tasks x 3, hosted Qwen4, effort high, 2026-12-17]`. The leaderboard's 21 harnesses read 44.0 % to 69.0 % that day
with the same model; most of them are inside that interval, so the run does not say that tongs is better than those near
the top. It also does not show which change did what: the first full batch read 65.5 % under other conditions. 25 of
the 87 tasks were used again and again while the changes were made, and 7 of the 11 passes gained are on those 25; on the
other 62 it passed 71.9 %, where the leaderboard's highest row has 70.7 %, so the level does not rest on them. Five
changes came after that build, and what they do to the pass rate is not measured yet `[u]`: a container's limits in the
place note, the line on a process killed for memory, the way to leave a long job running, a `429` asked again under a
time limit, and a cut thought sent back. Conditions, and two passes counted as failures because the model had found the
answers online:
[`docs/benchmarks.md`](https://github.com/midagedev/tongs/blob/main/docs/benchmarks.md).

### Model context

- **Break: the system text of a new session changes (its "Care" section); a session made earlier keeps the text in its
  header.** "Install software" leaves the list of what is never done unasked, and one line is added: `If the task, or
  checking it, needs a program or a package that is missing, install it, and say in the last message what you
  installed. What you deliver must work without what you installed, unless the task asks for it.` Why: the old rule
  collided with "Only running the real thing is a check" and won. In the failed trials of one run the model cited it
  and did not install the interpreter or library its own work needed, in images that had none: 8 of 23 short failed
  trials were files never run once for want of an interpreter
  `[m: trial journals, tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 87 tasks x 3, 2026-12-16]`. Measured with
  the first sentence alone, before and after: runs whose thinking cites the rule against installing 22 of 75, then 0
  of 74; runs with an install command 26 of 75, then 39 of 74; runs that never executed the code they wrote 6 of 75,
  then 1 of 74. The second sentence is for what that broke: one task went from 2 of 3 passed to 0 of 3, each run
  having installed a Python package and delivered a script that imports it, which the checker's interpreter lacks;
  over three batches the runs that installed it passed 0 of 4 and the runs that did not 5 of 5
  `[m: journals, 25 tasks x 3, hosted Qwen4, effort high, tongs fb595149 and c12a370b, 2026-12-17]`. The text with
  both sentences was measured with the next entry's. What keeps an unwanted install from running is the approval layer, as
  before: the default mode asks for the command, and `all` is the person's own choice. The built-in text grows from
  2,986 to 3,189 bytes as sent; its ceiling goes from 3,000 to 3,200 bytes, and the ceiling of the text with the
  outbox paragraph from 3,400 to 3,600 (that text is 3,515 bytes). No wire version moves (the text is the header's,
  not the wire function's), and `tests/golden/tools/01.request.json` is re-recorded.
- **Break: the system text of a new session is rewritten, shorter and in order of weight; a session made earlier keeps
  the text in its header.** 3,189 bytes as sent become 2,449, and the ceiling comes down from 3,200 to 2,500, so from
  here a rule is added by shortening or cutting another. The text is now a compression of a list, `docs/system-rules.md`:
  one entry a rule, in full, with its evidence, what else enforces it and whether it is in the text, carried elsewhere (a
  note, a tool's description) or left out and why; a test ties the two, so a sentence with no entry and an entry whose
  quoted phrase is not in the text both fail. Nothing was appended: each rule was read against the
  journals of 451 runs of one model for whether the model cites it, follows it or is hurt by it
  `[m: tongs.jsonl, 25 tasks x 3 on tongs fb595149, c12a370b and e63a4aa5 (41 of 75 finished), 87 tasks x 3 on
  fb595149, hosted Qwen4, Terminal-Bench 2.1, 2026-12-17]`. What changed in meaning:
  - **The check is the task's own.** `After a change, check it once, in the cheapest way that can fail` is now `Check
    with what the task states or implies: its tests, its real command, each case it names. A check of your own proves
    only what it covers.`, and `When the work is done and checked` is `Done means that check passed.` Why: of 23 short
    failed trials 14 ended on a check the model made up and that could not see the fault (one task of three where the
    task names the queued case; a sample page of its own) `[m: the readers' notes on the 87 x 3 batch, 2026-12-16]`. No
    run quotes "once" or "cheapest", so that the old words caused it is not shown `[u]`. The line against checking
    again stays, shorter (`do not repeat a passed check or polish`): it is there because an earlier model, its work
    written, never ended a run in 3 of 3 attempts, looking for a way to verify that it did not have `[r: the run-bounds
    study of 2026-12-11]`.
  - **After the same failure twice** the model changes the approach, or stops and says what it tried; it was told only
    to stop.
  - **"# Care" comes first**, and the sentence that a tool's result is information is in it, with the `Context from tongs` note
    and the `note: check` block as tongs reporting. It does not name the `[tongs:` line that ends a tool result under
    a time limit: a build whose text does not name it showed the line's words nowhere but as the time left in 0 of 99
    runs `[m: journals, 25 tasks x 3 and 8 long tasks x 3, hosted Qwen4, effort high, tongs 2f4f2ba3, 2026-12-17]`,
    and the run's start note says whose line it is.
  - **Gone:** `for a page, the page tool` and `opens changed pages when you stop` (the tool and that check left the
    program on 2026-12-16); `same findings remain since N edits means your last edits missed that defect` (the phrase
    is in none of the 883 `note: check` blocks of the 410 runs of the three finished batches; the block prints the
    phrase and nothing now says what it means); `If one part is
    blocked, finish the parts that are not` (quoted in 1 of 451 runs; `all of it` and the last message's `left undone`
    hold it); `Calls that do not depend on each other go in the same turn` (181 of 261 runs do it in some turn, the
    median run in 5 % of its turns; run without the line, more runs did it, 58 of 75 against 48, as measured below); `a relative path is inside it`
    (the tools' descriptions and their refusal say it); `how the user can check it`, `no repeating the question` and
    `Keep it short` (once, in the second paragraph, is enough). Each has its entry in the list, with the reason.
  - **Narrowed, with no measured reason either way `[u]`:** the opening no longer says `on code, files and commands,
    and on questions about them` (the list's `S-identity`, and `S-question-only` for a request that is only a
    question, which `Done means that check passed` has no check for); `Find out with a tool what a tool can find out;
    do not ask the user for it` is now a clause of the question rule, `never for what a tool can find out`, so the
    text says not to ask and no longer says to find out (`S-tool-not-user`); `Fix first the place a note: check block
    names` is `fix the place the block names` (`S-check-note`); and of `tongs checks syntax as you write …; fix what
    it hands back or say why it stays` the fix stays in that same clause, while `or say why it stays` is said of a
    syntax finding nowhere (`S-stop-check`).
  Measured, a 2,400-byte draft of the text (it lacked two clauses since restored) against the text before it, 75 runs
  each: passed 51 and 51; of the failed runs that ended themselves, those under 30 % of their time 17 of 24 and 16 of 23 (24 failed in each;
  one of the draft's was cut by the limit); failed runs
  that skipped a check the task states 0 and 0; runs with several calls in a turn 48 and 58; runs with a path refused
  as outside the work folder 13 and 5; median turns 16 and 15
  `[m: journals, 25 tasks x 3, hosted Qwen4, effort high, tongs e63a4aa5 and ab93ceca, 2026-12-17]`. So nothing moved
  either way: the cut lines were not missed, and the new check rule is not shown to reduce early stopping `[u]`. The
  same batches measured the install rule's second sentence, which is not shown to work as worded (the list's
  `S-install-deliver`). No wire version moves, and
  `tests/golden/tools/01.request.json` is re-recorded; its diff is the system message alone.

### Run

- **A run with a time limit tells the model the time left on its tool results, and its `deadline` notes changed: this
  changes what a request sends.** `tongs run PROMPT --timeout N` (or the file's `timeout`) used to tell the model the
  limit at the start and once more when a quarter of it was left. Now:
  - the last tool result of each turn's calls ends with one more line, `[tongs: 51 minutes left of this run's 60
    minutes]` (seconds under two minutes). It is added to the result's text when the result is written: to an output,
    a named error or a rejection's reason (the calls after a rejection are not run, so it is that turn's last result
    with text), after anything the tool itself cut, one a turn. It is part of the result from then on: the
    journal, `tongs sessions export` and an ATIF trajectory show it, and a reopened session sends it as written. A
    `post_tool` hook reads the result without it.
  - the start note gives the end as a clock time and points at that line: `this run has {total}, and ends at
    {HH:MM:SS} UTC. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess.
    Have a usable result in place before the end.`
  - the note at a quarter is reworded: `a quarter of this run's time is left: {left} of its {total}. Start nothing that
    cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is
    not.` A turn boundary gets one note at most.
  - a run whose first note is written with a quarter of the limit or less left (a library host that sets the limit and
    prompts later) gets one start note that says both: `this run has {left} left of its {total}, and ends at … UTC: a
    quarter of its time or less. …`. A later prompt on the same session handle under the same limit is not told the
    start again and is told the quarter note when its time comes.

  Why: with the limit told once the model had no clock and made up the time used, too high, in 13 of 25 long runs:
  "About 55 minutes have elapsed; wrap it up" at 815 s of a 2,380 s limit, after which it stopped unsolved. And the
  quarter note's "Finish with what works now" stopped a run with 13 minutes left that had worked out itself that 8
  would do `[m: trial journals, tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16]`. A trial build, never released,
  that gave the end time, the command that reads the clock and a note at half did not help: more runs read the clock
  (2 of 75 → 35 of 74) and no fewer stated a time wrong by more than twice (4 of 75 → 8 of 74), a model reading the
  clock once and making up the time after, and 2 of 9 long runs stopped unsolved right after the note at half `[m: journals of 3 batch pairs, tongs fb595149 against ca39ef30, 2026-12-17]`. So the time left
  is where the model reads next. A run without a limit sends what it did, byte for byte; the wire function writes no
  byte differently, so no wire version moves, and a session's earlier notes stay in its journal as they were written.
  The notes and the line are appended, never edited into an earlier message.
- **Under a cgroup limit, the place note says the CPUs and the memory the run may use. This changes what a request
  sends, only for a session with tools started on Linux in a container with a limit.** The note's system clause goes on: `the system
  is linux x86_64, and a cgroup limits tongs and its commands to 2 CPUs and 4 GB of memory, whatever \`nproc\` or
  \`free\` say`; with one limit it says only that one. A limit is said only when it is under what the machine itself
  shows (the CPUs of `/proc/self/status`, the memory of `/proc/meminfo`). tongs reads the limits once, with the note,
  at the top of `/sys/fs/cgroup`: cgroup v2's `cpu.max` and `memory.max`, and where one is absent cgroup v1's quota,
  period and `memory.limit_in_bytes`. In a container that is the container's own limit. A limit set further down the
  tree, as a systemd slice on a host or a container in the host's cgroup namespace has, is not seen, and the note then
  says nothing of it. A file that is missing, says there is no limit or does not parse adds no word, so on macOS, on
  Windows and on a Linux system with no limit the note is byte for byte what it was, and no golden moves. A session
  made before keeps the note it has; the wire function writes nothing new, so there is no `PREFIX_MOVES` entry. Why: in
  a container allowed 1 to 4 CPUs and 2 to 8 GB on a host of 64 cores and 222 GB, `nproc` and `free -m` show the
  host's figures, and the model sized its work for the host: one run started 64 threads and its first command met the
  shell's time limit after 590 s, another was killed for memory three times and never found why
  `[m: trial journals, tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16]`.
- **`tongs run` takes 500 model turns by default; it was 100.** `--max-turns` and the config file's `max_turns` work
  as before, and so does the last request at the limit (`turn_limit`, exit 79). The default is the harness's own
  (`Limits::default()` of `tongs-core`), so a host that sets no limit and a line of `tongs run --script` get 500 too;
  the chat still has none. Why: on the public Harness Leaderboard's Terminal-Bench 2.1 rows for Qwen4-35B-A3B (21
  harnesses, 5,481 scored attempts), 221 attempts (4.0 %) made more than 100 model calls and 127 of those passed; 11
  (0.2 %) made more than 200 and 6 passed; 4 made more than 300 and 3 passed; 3 made more than 500; the most was 604
  `[r: Harness Leaderboard, harness-hub/traj-analyser, 2026-12-16: its scored view, column n_calls]`. In a run of ours 2
  of 66 trials stopped at the bound of 100 with 42 % and 72 % of the task's time limit left `[m: our run, 2026-12-16]`,
  and Harbor 0.28.0's adapters leave the turn bound of nearly every agent unset `[r: its src/harbor/agents/installed, read 2026-12-16]`. So 100 cut work that other harnesses finish;
  500 still stops a runaway loop and cuts about 0.05 % of such attempts `[d]`. No byte of a request changes. A run's
  `result` reports the bound it ran with, so `bounds.max_turns` reads 500 where it read 100, and `tongs config` prints
  `max_turns 500` when nothing sets it.

- **A long thought that ended with nothing is sent back when the run asks again: this changes what a request sends.** An
  answer with finish `stop`, no text and no call used to be left out of every request, and the run asked once more with
  a note alone. When it holds 16 KiB of reasoning or more it is now an `assistant` entry on the path, so the re-ask is
  the request as it was, the thought in `reasoning_content` and the same note, and later requests and a resumed session
  carry it. Such answers are asked on from up to 2 times in a row, where the run ended at the second. Why: a hosted
  endpoint ended thoughts in mid-sentence, 15 times in 9 of 261 runs; the model began each thought anew, was cut again,
  and 5 runs ended `incomplete` `[m: journals, 87 tasks x 3, hosted Qwen4, effort high, tongs 4174c548, 2026-12-17]`, at
  6-13 % of their time limit `[r: the reading of that batch's failures, 2026-12-17]`. Replayed, the re-ask was readable
  7 of 16 times with the note alone (median 28,491 tokens, 190 s), 12 of 15 with the whole thought inside the note, and
  18 of 19 with the thought sent back (168 tokens, 3 s; one of the 19 under the key `reasoning`) `[m: 8 cut turns of 4
  tasks, one model, one provider, 2026-12-17]`; the last way was run more in the second round because it won the first.
  That more runs pass is not measured `[u]`. An empty answer with a shorter thought, a session that sends no reasoning
  back (`reasoning: drop`) and a thought that would not fit the known window behave as before; the window counts with
  `compact_at: off` too, and a library host gives it with `Session::set_window`. `TurnEnd::Empty` has a new field,
  `kept`, and `/stats` counts a kept thought in a live chat as in a reopened one. No wire version and no journal format
  moves. The exit 79 line and the chat's row now say that the model was asked once more and again gave nothing, which
  is true however many times it was asked.

### Tools

- **A `shell` result says when the kernel killed a process for memory. This changes what a request sends, only for a
  command on Linux during which the cgroup's count of such kills rose.** The result gets one line after the output:
  `note: the kernel killed a process for memory while this command ran: one of this command's, or another in the same
  cgroup. That cgroup's memory limit is 8 GB, whatever `free` says.` The count is read before and after the command, at
  the top of `/sys/fs/cgroup`: the `oom_kill` line of cgroup v2's `memory.events`, or of cgroup v1's
  `memory/memory.oom_control`. It is the whole container's, so the line does not say whose process was killed: another
  command running at the same time may have the same line, and the command itself may have exited 0. The limit
  (`memory.max`, or `memory.limit_in_bytes`) is said only when it is under the `MemTotal` of `/proc/meminfo`; otherwise
  the line ends at `cgroup.`. With no such file, as on macOS and at the root of a Linux host's own cgroup v2 tree, or
  with one that does not parse, nothing is said and the result is what it was, byte for byte. A
  person's `!` line and a stop check are not told. `ShellReport` has a new field, `memory_kill` (a `MemoryKill`, new).
  Also new in `tongs-core`: `tools::MEMORY_KILL_NOTICE`, the words the line starts with; `units::Bytes::memory_words` and
  `units::one_decimal`, how an amount of memory is said; and the module `cgroup` (`ROOT`, `MEMINFO`, `memory_limit`,
  `machine_memory`, `under_the_machine`), the one reader of a memory limit, which the place note uses too.
  The wire function writes nothing new, so there is no `PREFIX_MOVES` entry. Why: in 6 of 261 runs the kernel killed a
  command's process for memory under the container's limit, and all 6 failed, while none of the 184 that passed had such
  a kill. A model saw `Killed` or a bare exit code, read `free -m` (the host's 257 GB), in one run `memory.max` too, and
  ruled memory out in writing `[m: trial journals and the container's oom_kill count, tongs 4174c548, Qwen4-35B-A3B,
  Terminal-Bench 2.1, 87 tasks x 3, 2026-12-17]`. What the line does to a run is not measured yet `[u]`.
- **A command ended at the longest limit is told how to leave a job running. This changes what a request sends, only in
  that result.** Its last line said `600 s is the longest a command may run. Split the job into steps that each finish
  in time.`; it now goes on: `…, or start it in a session of its own and look at its log in later calls: perl -e '…' JOB
  > job.log 2>&1`, the command line that a result gives after a background job was stopped. It is the same text from one
  constant, and no result has both lines. A command ended by the default or by a smaller `timeout_s` of its own is told to ask
  for more, as before, and the tool's description is unchanged, so no prefix moves. Why: it saves a model
  one round trip at most. In 10 of the 261 attempts of the full batch 11 commands were ended at that limit, and 8 of the
  10 had not been shown the command line before; a model mostly finds the way by itself after the kill, and the ten
  minutes before it are lost either way `[m: trial journals, tongs 4174c548, Qwen4-35B-A3B, Terminal-Bench 2.1, 87 tasks
  x 3, 2026-12-17]`. No effect on how many attempts pass is claimed or measured `[u]`.

### Sessions

- **`tongs sessions export ID --format atif` writes the session as an ATIF trajectory.** The path of a head is written
  as one `ATIF-v1.8` document (the Agent Trajectory Interchange Format of Harbor, the JSON its agents leave as
  `agent/trajectory.json`): the system prompt, the user's words and each answer as a numbered step, an answer's tool
  calls with each result paired to its call in the same step, and the prompt, cached and completion tokens the server
  reported as the step's metrics with their sums. It is built from the journal alone, and no server is asked.
  `docs/sessions.md` says where each kind of entry goes and what is left out.

### Engines

- **An engine's entry can add request fields of its own: `extra_body`.** `engines.NAME.extra_body` is an object of
  fields the server reads and tongs has no key for; each is added as it stands to the top level of every chat request
  sent to that engine: a session's turns, a compaction's summary, the one request a start may make about a thinking
  budget, and the requests of `tongs doctor`, which names the fields under its header and has them in `--json`. A router
  that picks a provider for each request can so be pinned to one (`{"provider":{"only":["NAME"],"allow_fallbacks":false}}`),
  which is what keeps its prompt cache within reach: on one such route an exact repeat of a prompt of about 10,800
  tokens reported 0 cached tokens unpinned and 10,752 of 10,801 pinned [r: the operator's requests, 2026-12-16]. The
  fields are written after the ones tongs writes and before `stream`, in the order of their names, the same bytes in
  every request; an entry without the key sends the bytes it sent before, so no wire version moves
  (`tests/golden/extra_body` is `tests/golden/m0` with one field added). A name tongs writes itself (`model`,
  `messages`, `tools`, `stream`, `stream_options`, `max_tokens`, `temperature`, `tool_choice`, `parallel_tool_calls`,
  `reasoning_effort`, `thinking`, `reasoning_budget`, `chat_template_kwargs`), or the one the entry's `budget_field` is
  written in, is refused by name when the file is read, and so is an object over 4096 bytes. A folder's
  `.tongs/config.json` names no engine, so it sets none, trusted or not. The journal records the fields with each
  request, `tongs sessions export --format json` and `--format atif` show them with each answer, and a reopened session
  sends the fields of the entry as it is now. `tongs config set engines.NAME.extra_body '{…}'` writes it.
- **`budget_field` may be a path into an object.** `"budget_field": "reasoning.max_tokens"` sends the thinking budget
  as `"reasoning":{"max_tokens":N}`, the form OpenRouter reads, one object a `.`; a plain name writes the bytes it wrote
  before. `docs/servers.md` has an OpenRouter entry with both keys.
- **Journal format note: a session that ran with a dotted `budget_field` is not read by an earlier tongs.** The journal
  records the field's name with each request (`budget_field` in the entry's fields), and a build from before this
  change takes no `.` in that name, so it reports the line as `malformed` and does not open the session. The journal's
  `v` stays 1: no line an earlier build wrote changes, this build reads every journal it read before, and a session
  whose entry names a plain field writes what it wrote.

### Thinking budget

- **A thought the budget cut is finished once, not sliced over filler calls.** On an engine that takes a budget in
  tokens, when a reply ends in a tool call and its thought reached the budget (to within a sixteenth under it), the next
  request goes out with no cap (`-1`) and the one after it has the budget again; an `--effort` still sets the budget of
  every other request, and an engine that takes a named level (`reasoning_effort`) is sent the same as before. Without it
  a model not done planning made a small call only to get another thought: 10 of 26 requests in one run, and `shell
  {"command":"true"}` four times in another, which ended it at `repeat_limit` (#37). No server tongs reads says how long a
  thought was, so tongs counts it as the reply's completion tokens in the share the reasoning's bytes are of the reply's
  bytes; a server that reports no completion tokens keeps the cap. `tongs run --json` has a `budget_lifted` event (`turn`,
  `cap`, `thought`) for the uncapped request, and the journal records `reasoning_budget` -1 on it.
- **A call that does nothing and repeats is told what to do instead.** For a `shell` call whose command is `true`, `:` or
  empty, the `repeat_blocked` text the model gets says to act on the plan it already has instead of calling again. When
  the limit trips is unchanged.

### Retries

- **A request-rate 429 waits longer; a spent quota ends at once.** A request-rate 429 (not a spent quota or balance) is
  retried after 1, 2, 4, 8 and 16 s and then every 30 s for ten more retries, 331 s in all. `Retry-After` still wins up
  to 60 s, except that past the fifth retry one shorter than 30 s waits the 30 s, so ten retries always cover 300 s. The
  compaction summary request keeps the five retries. A 429 that names a spent quota or balance (z.ai code `1309`,
  OpenAI `insufficient_quota`) is not retried, in a turn or in a compaction: the run ends `quota_spent` (exit 69) and
  says to renew or top up. The chat row and the `waiting` event count the retries as before (`retry 1 of 15` for a
  request-rate 429, `of 5` for the rest).
- **Under a time limit a request-rate 429 is asked again until the limit is near.** In a run with a `--timeout` (or the
  file's `timeout`) the 30 s step goes on past the 15th retry while the wait and 30 s more fit in the time left; then the
  run ends `rate_limited`, exit 75, as it did after the 15th. Why: one request met 16 refusals over 324 s and its
  unattended run ended with 697 s of its limit left and nothing delivered `[m: run events of one attempt, tongs 4174c548,
  hosted Qwen4-35B-A3B, Terminal-Bench, 2026-12-17]`; that more waiting would have got through is not shown `[u]`. The
  30 s kept back is for the answer: from the request to its first tool call or the next request took 30 s or less in
  96.5 % of 6,738 `[m: run events of that batch, 87 tasks x 3]`. The fit is judged by the wall clock, so a laptop's sleep
  can end these retries early. A 429 that names a spent quota in words tongs does not know counts as a request-rate one:
  under a limit it now costs one request every 30 s until the limit is near, where it cost 16 in all. Past the 15th, `of`
  in the `waiting` event and the stderr row is the retries made and the steps that still fit. Every earlier wait, the
  60 s cap on `Retry-After`, the other errors, a compaction's summary, a chat and a run with no limit are as before, and
  no byte of a request changes.

### Chat

- **The tree opens with every branch in it.** After a branch or a compaction the chat keeps only the active path in
  memory, and `Ctrl-T` drew that path as the tree until the other branches were read from the journal: `Up` and
  `Enter` pressed in that moment went to the turn before the branch and not to the other branch. The tree now opens when
  the read ends, and keys pressed before that act on the whole tree. If the read fails, its reason is said, no tree is
  open, and those keys move and send nothing. A tree opened while a turn runs still lists the active path alone; the other branches
  are read when the turn ends, keys pressed meanwhile wait for them, and a turn chosen before stays chosen.
- **The way out is on the screen.** The idle hint row opens on `/ commands  ^D quit`, then lists the other keys as the
  width allows; the session's title is no longer on it (the tab and `/sessions` carry it). The `/` list puts `/help` and
  `/quit` first and shows eight rows from a 24-row terminal (five below). `exit`, `quit` and `:q` typed alone leave like
  `/quit`, `help` typed alone shows `/help`, and `?` on an empty composer opens a short card of the keys (`/`, `^D`,
  `⏎`, the new-line key, `^T`, `^O`, `^C`, `Esc`, Shift-Tab, `^E`, `^Y`), not the command card. On an idle chat with an
  empty composer the first Ctrl-C says `Ctrl-C again to quit` on the hint row and a second press within a second quits
  (any other key, or a paste, takes the question back); with text in the composer it clears the text, and in a menu or a
  view it closes only that. Ctrl-D still quits at once. `Esc` closes the `/` list while the chat is idle (it comes back
  with the next character; beside a running turn Esc is still the stop key and the row says `esc stop`), a
  `/mode`, `/model` or `/theme` menu closed with it leaves nothing in the transcript, the approval card's hint row names
  `esc reject`, and every menu's hint row says `esc close`. `/mode` lists `all` only when the chat was started with
  `--allow-all`.
- **Commands answer under what you typed.** A command that answers in the transcript is echoed above its card as typed,
  dim (`› /stats`); a command that opens a menu is not, and `/new` says `new session · the old one stays in
  /sessions` once the new session is made (a session that cannot be made says why and leaves no such row). The answers of `/help`, `/stats`, `/mcp`, `/memory`, `/config`, `/skills` and `/hooks` start with a head
  row in the command's own words: under the echo the words alone (`speed of the last run and of this session`), and
  where a turn wrote rows between the command and its answer, `/stats · speed of the last run and of this session`, so
  the answer is still tied to its command. `/stats` says each count in words (`request 1: took 55s · read 4.3k new, 0
  reused · wrote 37 tokens · 47.2 tok/s · pp 2.1k tok/s · first token 0.4s`, and `total 55s · …` for the session); a
  row that does not fit breaks between figures, never inside one. Ctrl-Y says what it did in a dim row (`asked the
  terminal to copy the answer · 17 characters`, or `nothing to copy yet: no answer has been written`).
- **The live thought has no box.** One head row, `· thinking 12s · ~340 tokens  ^E all`, over rows that grow with the
  text; a thought longer than its room shows the row being written, `^E all` opens the rest, and when the thought ends
  it folds to the one summary row `line` mode writes.
- **A price the engine did not state is not said.** The session list (`Ctrl-O`), the tree (`Ctrl-T`), the switch row,
  the edit rule and the card of a resumed session no longer print `? price unknown`, `re-read ?`, `price ?` or `engine
  state unknown` when tongs has no reuse rule to price by (the default); a count it does not know (`12 turns · ?`) is
  left out, not drawn as a question mark. A price that is known reads as before.
- **A shorter first screen.** The start rows are what a person must know now. Skipped skills are one count in the
  skills row (`skills: 18 (3 skipped: /skills)`) instead of a row each; the window row appears only when the server and
  the config file disagree or no window is known; the place note replays as one sentence; a session reopened in a mode
  it was left in says so, not as a refusal. The quit line is two rows, `resume this session with:` and the command alone
  with the session id first, cut only between arguments and continued with `\` (`` ` `` in PowerShell); a value that
  holds a space is never cut inside its quotes. Ctrl-D while the server loads its model quits (exit 0; Ctrl-C exits
  130), except on Windows, where the row says `(^C quits)`; a line typed ahead there is kept for the composer. When the
  server's 503 body names a step or counts bytes (`bloomery-serve` does), the row adds them (`· 48 s · load 12.5 of 31.4
  GB`), written out and measured in cells, with a count past its total shown as the total.
- **A row says what happened in words and ends with its name.** `/compact` on a chat with nothing to compact reads
  "nothing to compact yet: this chat has fewer than two turns … (nothing_to_compact)", where it read `refused:
  nothing_to_compact: session <32 hex digits> sends …`; `Ctrl-G` with no editor reads "no editor to open: neither
  VISUAL nor EDITOR is set … (no_editor)"; `/mode all` without `--allow-all` is "refused: mode all is not allowed in
  this chat — start the chat with --allow-all to choose it". The same holds for the notes and the start rows (an empty
  answer, a prompt the history did not take, a picture the engine cannot see, a hook or sandbox start row, an editor
  that did not open) and for a move or a compaction that did not start. `refused:` opens a row only where something was
  refused. `--json`, the journal and the lines of `tongs run` keep their ids and codes as they were.
- **A long path keeps its tail, and a skill command is named as typed.** In the approval card the folder and the `a
  always allows …` row cut a path at a folder and keep its end (`in …/parser/work`), not inside a name, and say `in …`
  where not even the last folder fits; `v` shows it whole. A session started with a skill command (`/rex look at src`)
  is named `/rex look at src` in the tab title, the session list and the tree, and in `tongs sessions` and `tongs
  sessions tree`, as it was typed, not by the sentence the model was sent (`Use the skill rex. …`), which those two
  printed before.

## 0.1.5 — 2026-12-16

### Config

- **A folder can hold a config file: `.tongs/config.json` in the work folder.** It is over your config file and under
  a flag, and what it may set comes in two kinds.
  - **At once:** `effort`, `idle_timeout`, `language`, `max_turns`, `overview`, `skills_off`, `timeout`, `todo`,
    `todo_nudge`, and `permissions.deny` and `permissions.frozen`, which add to yours. None of them runs a command or
    widens what a session may touch. A bound your file sets is a ceiling the folder's file can only tighten;
    `skills_off`, deny rules and frozen globs add up; a `!` glob, which would thaw a path you froze, is left out and
    named.
  - **Once trusted:** `checks`, `stop_checks`, `mcpServers`, `permissions.allow`, `add_dirs`, `shell_env` and
    `sandbox`, which run a command or widen a session, apply only while the file's exact SHA-256 is trusted.
    `tongs config trust`, run in the folder, prints the file and then records the digest under
    `trusted_folder_configs` in your file; `tongs config untrust` declines it; `--trust-folder-config SHA256` trusts it
    for one chat or run. A change to the file needs trust again.
  - Nothing in it stops a session: a key it may not set, keys waiting for trust, a name that clashes with one of yours
    and a file that cannot be read are each one row at the start. `tongs config` prints `folder_config` and
    `folder_trust`, and the source of a value the file set reads `.tongs/config.json:KEY`. Engines, the look,
    notifications, memory and the trust records stay in your own file; hooks stay in `.tongs/hooks.json`.
    `docs/config.md` "A folder's config file".

### Tools

- **`page`, the page check and `move` are gone; a skill opens a page.** The model no longer has a `page` tool, tongs no
  longer opens the pages a session changed before a turn ends, and there is no `move` tool (the model moves a file
  with `mv` through `shell`). `tongs config --init` writes a `browser-check` skill beside the config file, and writes
  it for a config that is already there: its checker opens a page in a headless Chromium-family browser through
  `shell` and reports errors, failed requests, each canvas and what a click does. It needs Node 22 or later and no
  package. Why, with the runs: `docs/records/2026-12-16-tools-and-skills.md`. In 48 runs on four seeded page defects
  every arm fixed every page; the skill arm took a median 13.8 s and 8,206 output tokens against 20.8 s and 19,824 with
  the `page` tool. The x86_64 Linux release binary went from 9,907,616 to 9,630,624 bytes.
  - **On macOS a browser does not start inside the shell sandbox**, so there the skill says the page was not checked
    and a check needs a session with the sandbox off. The `page` tool ran in tongs's own process and did not have this
    limit.
  - **What to change:** remove `page_check`, `browser` and `browser_gpu` from a config file (each is refused by name
    with this advice), `--no-page-check` from a command line, and a permission rule that names `page` or `move`
    (`rule_gone_tool`). `$TONGS_BROWSER` and `$TONGS_BROWSER_GPU` are read no more. A hook matcher that names `page`
    or `move` still loads and matches no call. `changed.moved` left the result of `tongs run --json`, and the `browser*`
    lines left `tongs config`.
  - A session made before this keeps the tool list in its header; a tool that is gone is said to be unavailable when
    it opens.
- **`remember`, `forget` and `todo` stay tools.** A notes skill was tried in their place: it saved a note as often as
  the tool (8 of 8) and the next session followed it in 0 of 8 runs where the fact had been said in passing, against 7
  of 8 with the tool (the same record).
- **`skills_off`: one skill turned off by name.** A config key, a list of skill names: a named skill is in no `# Skills`
  block and the `skill` tool does not load it, whichever folder holds it; `/skills` lists it as off, `tongs config`
  prints the list, and `tongs config --init` does not write a starter skill named there.

### Context window

- **A request counted over the window is not sent.** Where the server's count says the next request is at or over the
  window, the run compacts once more where a cut exists and asks again; where nothing is left to compact, the turn ends
  as `context_not_sent` (both numbers on screen, one `context_overflow` event with cause `counted`) instead of sending
  the request for the engine to refuse. A compaction after which the next request is still at the line
  (`compaction_short`) no longer switches the run's compaction off for the rest of the turn: the next request is still
  counted, and a refusal as too long keeps its one compaction (#36). An open round that ends in a note (after an
  unreadable call) is cut like any other.
- **The summary request thinks less.** Where a reasoning budget is set, a summary request sends at most 1024 tokens of
  it; its effort level (which a chat template can write into the prompt's head, where a change would make the engine
  read the whole conversation again) and its own `max_tokens` stay as they were. One sent with the session's budget ran
  12 minutes to its length limit before its retry (#36).

## 0.1.4 — 2026-12-14

### Added

- **`tongs server` and `/server` in the chat:** a read-only view of what the server reports now, with no model request: `/health`, `/props`, `/slots`, `/metrics` (the series llama-server's README names; every other series is counted and in the JSON; a number is read without the standard library's float parser, to within one unit in the last place, and a value whose power of ten passes 22 either way is shown as the server wrote it), bloomery-serve's `/cache` and `/cache/files`, and Ollama's `/api/version` and `/api/ps` when `/props` did not answer. The routes are asked at the same time under one 10 s bound, and a route that answered 404 or 501 is not asked again. Each section says `not offered`, `refused (401)`, `loading`, `unreachable` or `unreadable`, and a field the server did not send is `—`; every string the server sent is written out safely and cut to 80 columns. `--json` prints one object, `--watch SECONDS` reprints until interrupted, and exit codes follow `tongs doctor` (69 nothing reachable, 77 a refused key, 75 refused with a retryable status or still loading). `/server` reads the engine the chat is on after `/model`, and after a missed reuse adds what the server shows about the slot (`docs/servers.md`, "Seeing the server").

### Context window

- **The window the server loaded is read and planned against.** On connect tongs reads it from `/props`, then
  Ollama's `/api/ps` and `/api/show`, then LM Studio's `/api/v1/models`. A configured `context` above the loaded one
  is one warning at the start of a chat and of `tongs run`, with both numbers and, for Ollama, the setting to change on
  the server, and tongs plans against the loaded number. A model Ollama lists without a window is asked at `/api/show`,
  whose `serving_context_length` is a window the server declares for a model it has not loaded, and the warning, the
  `window` row and `window.declared` in `--json` say so. A model named without a tag is `latest` in Ollama's list, and
  no other tag. A server that names none is said unknown once, and the configured number stands (`docs/servers.md`).
- **A request near the compaction line is counted first.** Where the server offers
  `POST /v1/chat/completions/input_tokens`, a request is counted when the last prompt is within 8192 tokens of the line
  (at most one count before each turn, 2 s each; an ask again inside the turn after a compaction is not counted again),
  and compacted before it is sent when the count is over. Whether an engine counts is that engine's own fact: after
  `/model` the engine moved to is asked on its own route, and the one moved away from keeps what was found. A count route
  that answers `404`, `405` or `501`, or `200` with a body that is not JSON, with no number, or with `input_tokens: 0`,
  is no count route: that is named once (one row in the chat, one line on the standard error of `tongs run`, a
  `context_counted` event in `--json`), the engine is asked no more, and the last prompt's count is the estimate on that
  engine until tongs exits. A count that times out, cannot connect, is cut mid-body or answers another status is the
  estimate for that turn only, named each time, and the next request near the line is counted again.
- **A refusal as too long is named, and tried once more.** A `400` of type `exceed_context_size_error` (with
  `n_prompt_tokens` and `n_ctx` where the server sends them), or an empty answer cut at `length` near the window, is a
  row with both numbers; the run compacts once and asks again inside the same turn (`--max-turns 1` still sends it; the
  empty cut is no turn of its own and does not count as a cut), and a second one ends the turn with `context_full`.
  `--json` has `context_overflow` and `context_counted` events.
- **`tongs doctor` has a `window` row and a `count` row:** the loaded window and where it was read, the configured one,
  the verdict (`match`, `smaller`, `larger`, `loaded`, `unknown`), and whether the count route answers, at the path it
  asked for the endpoint given (`docs/doctor.md`).

### Start

- **The pages a connect reads are asked at the same time.** `/v1/models` and `/props` go out together, then the window
  pages, through one reader that every server page now goes through (`tongs server` and `doctor` included). With a fake
  server that waits 20 ms before each answer, `tongs run` reached its first request in 50.2 ms instead of 71.6 ms on a
  llama-server and in 74.5 ms instead of 90.4 ms on an Ollama (median of 10, `aarch64-unknown-linux-gnu`). An Ollama is
  no longer also asked LM Studio's `/api/v1/models`. An unreachable `/props` still fails the connect as before.

### Chat

- **`tongs chat --mode ask|edits|plan|all` starts a chat in that mode.** `--mode all` also needs `--allow-all` on the
  same command line, or the command is refused with exit 64 naming it. The status line shows the mode from the first
  frame, and on `-c` or `--session` the given mode replaces the saved one.
- **A refusal outside the work folder or on a read-only folder says how to allow it.** The row names `--add-dir PATH`
  (with `:ro`) and the config key `add_dirs`, in a live chat, a reopened one and on the standard error of `tongs run`.
- **The thinking row says how long and about how many tokens:** while the model reasons, the live row reads
  `· thinking… (12s) · ~340 tokens` (the clock once a second has passed; the figure is an estimate from the text that has
  arrived, at four bytes a token, so it carries `~`), and the finished row keeps the figure (`· thought for 12s · ~340
  tokens`) in every form, in a reopened session too. On a narrow terminal the token figure gives way before the clock
  (`docs/chat.md`).
- **A command of several lines is shown as lines (`tongs chat`):** a heredoc or a script used to print as one row, each
  line break drawn as `␊` and the rest cut with `…`. The tool row now holds the tool, the command's first line and the
  time; the later lines stand under it with their own indent, at most eight lines of the command in all, then a dim
  `… +N more lines · ctrl-x shows the call`, and a line wider than the screen is cut with `…`. `Ctrl-X` shows the whole
  command with every line's indent (it dropped the indent before). The approval card shows each line on its own row,
  a long line wrapping under its own indent, and its `v` view wraps the command within the screen's width. A reopened
  session and the scrollback hold the same rows; `tongs run` keeps its one plain line per call.
- **A running step counts its seconds in the place the finished row puts its time (`tongs chat`):** the row of a
  running tool (every tool, MCP included), a `!` line and a model switch read `● shell cargo test  42s` from the first
  second on (a call that ends sooner shows no number), where the row used to count in parentheses from zero and draw a
  multi-line command as one `␊`-joined text (now its first line and `…`, in the row and in the title of its `Ctrl-X`
  entry). The stop on its way counts too (`stopping… (42s)`, it said no number), and a message queued behind a turn
  says how long it has waited (`queued 12s, sends when this turn ends`). Reduced motion keeps all of them: a counter
  turns on the second.

### Binary size

- **Duplicated code removed (−131,072 bytes of the file, −114,372 bytes of allocated sections on `aarch64-unknown-linux-gnu`, no speed or output change):** the page tool's future was built twice, once in `tongs-core` and once in the `tongs` crate that reaches it through the stop check; `tools::page::open` now returns a boxed future that is built once (−79,396 allocated bytes). Eight code paths that are not timed (the shell environment, the check table, the chat's engine table, the engine and MCP server lists of the config file, the two maps of the `--json` result, the editor's leftover sweep) build their `BTreeMap` or `BTreeSet` by insertion (`crate::sort::sorted_map`, `sorted_set`) and no longer instantiate a sort for each key type (−34,976 allocated bytes). Journal and request bytes are the same; the budget tests are unchanged (`docs/size.md`, "The duplicate budget").
- **A budget for duplicated code:** `tools/release/size-dups.sh` builds the release profile unstripped with v0 symbol names, adds up the bytes of the tongs functions that exist in more than three copies, and holds the sum to a pin per target (`tools/check-size.sh --dups`); a change that raises it fails by name and lists the functions that grew. It is a step of the release checklist (`docs/releasing.md`), since it is a second build.

### Fixes

- **A reopened session keeps the server's cached prefix.** `-c` and `--session` no longer send the thinking-budget probe
  before the resumed request, so a single-slot server does not lose its cache to it. A turn cancelled with a partial
  answer is closed before a `session_start` hook adds its text, so the next request starts with the same bytes as the
  last one. Both are held by a test that compares the request prefixes across reasoning, tools, hooks, images and
  reopening.
- **CLI Tokio blocking pool bounded so idle threads return between turns (#31):**
  - Shared `app::build_runtime()` caps the Tokio `spawn_blocking` pool at `4` workers (derived from the four concurrent
    blocking lanes in a CLI process: active turn/tool/journal/DNS, history append, UI refresh/branch/mention/list, and
    inbox/overlap; zero nested blocking waits) with a `1 s` keep-alive (`max_blocking_threads(4)`,
    `thread_keep_alive(1 s)`), preventing idle blocking workers from ratcheting up under Linux futex FIFO wakeups.
  - Measured on x86_64 Linux with `tools/bench/soak.py` against release builds (`9,840,448 B -> 9,840,384 B`, `-64 B`):
    - Inter-turn pause run (arms B and D, 54 s, `/new` every 2 turns, 2.5 s pause between turns, 1 s sampling, 1 ms
      server delay): chat `/new` arm B median threads `4 -> 2` (returning to the 2 permanent threads between turns; RSS
      median `12.02 -> 11.86 MiB`, anon median `2.72 -> 2.69 MiB`); headless `--inbox` arm D median threads `2 -> 2`
      (main + active inbox poll; RSS median `11.90 -> 11.80 MiB`).
    - Rapid 3-minute soak (arms A, B, and D, 0.05 h, `/new` every 5 turns, 0.3 s pause, 2 s sampling, 1 ms server
      delay, 90 samples): arm A (91 turns) threads min `4 -> 2` / p50 `4 -> 4` / max `4 -> 4`, RSS p50
      `12.96 -> 13.04 MiB`, anon last `4.12 -> 3.94 MiB`; arm B (76 turns, 16 sessions) threads min `2 -> 2` / p50
      `4 -> 4` / max `4 -> 4`, RSS max `14.84 -> 14.68 MiB`, anon last `4.35 -> 4.11 MiB`; arm D (351–354 turns)
      threads `1..3 -> 1..3`, RSS p50 `12.29 -> 12.38 MiB`.
- **Frozen paths (`--freeze`, `permissions.frozen`) enforced against `shell`, MCP tools, and stop checks on every OS (#33):**
  - On macOS under Seatbelt confinement, frozen globs (with `!` carve-outs, ancestor-directory unlink denials, and
    Scheme-quoted POSIX ERE regexes for wildcards such as `*.lock`) are denied before `.git` and tongs config/state
    denials so shell commands cannot modify or create frozen files up front.
  - On every OS (Linux always, macOS as a second line, `--sandbox off`, MCP tools, and stop checks), tongs captures a
    bounded baseline at run start through `beneath::Dir` (default 10,000 files / 64 MiB; measured at 35.90 ms capture
    and 6.88 ms median per-call check over 10,000 frozen files on x86_64 Linux), refuses over-bound sets by name
    (`frozen_too_large`, exit 78) unless `--freeze-detect-only` opts into hash-only detection, verifies by `stat` first
    and SHA-256 on mismatch after every call, atomically puts modified/deleted frozen files back and removes newly
    created frozen files, replaces offending tool results with `frozen: the command changed <path>; it was put back`
    (counted under `refusals.frozen` in `tongs run` and shown in plain words under the `⊘ … frozen` row in `tongs chat`),
    updates the baseline when a person approves a frozen `write`/`edit`/`move` one-shot in `tongs chat`, and halts the
    run loudly with `frozen_restore_failed` and exit 82 (`frozen_restore`) if a frozen path cannot be put back.

### Chat display (issue #32)

- **Expanded thought stays open and short thoughts do not flash:** `Ctrl-E` expanded reasoning now stays expanded when committed instead of collapsing back to 10 rows, and short thoughts (`<= 2` rows under `500 ms`) wait before opening the live thinking section so brief thoughts do not flicker.
- **One-row thinking-budget start note:** shortened the default budget notice to fit one row at 66 columns (`budget 4096 (medium, unconfirmed; --effort max lifts it)`).
- **Plain-English `todo` failures:** replaced internal `todo_*` error identifiers on screen with plain words (such as `item too long` and `the todo item was too long, the model was told to shorten it`).
- **Typed `/skill` echo:** typing `/explain` now echoes `› /explain` in live and reopened transcripts while keeping the wire prompt unchanged.
- **Shortened tool-row paths:** `edit`, `write`, `grep`, `list`, `move`, and `read` rows all shorten work-folder absolute paths identically live and reopened.
- **Word and path-segment truncation:** terminal/session titles, status-rule breadcrumbs, and `· note:` rows cut at word or path-segment boundaries with an ellipsis instead of mid-word.

## 0.1.3 — 2026-12-14

### Hooks

- **Plain non-JSON stdout on `session_start` and `user_prompt`:** exit 0 UTF-8 stdout whose first non-whitespace
  character is not `{` is now accepted as added context (bounded to the 4 KiB UTF-8 head, journaled as a `hook` entry,
  and cleaned identically to `{"context": "..."}`), matching existing `SessionStart` and `UserPromptSubmit` hook
  scripts. Text starting with `{` still parses strictly as a JSON object (broken JSON never falls back silently), and
  all other hook events stay strict JSON-only (`docs/hooks.md`).

### Fixes

- **Frozen paths (`--freeze`, `permissions.frozen`) enforced in every mode, including `all`:** 0.1.2 let mode `all`
  write frozen paths without asking. Frozen paths now ask one-shot (no `always`) in `tongs chat` across every mode
  including `all`, and in unattended `tongs run` (every mode, including `--mode edits` and `--mode all`) return a named
  read-only tool refusal (`frozen: <path> is read-only in this run`) while letting the run continue; the summary line
  and `--json` result count them under `refusals` (`frozen N`) without changing the run's own exit code.

### Binary size

- **Trimmed unused `regex` Unicode tables (−161 KB on `x86_64-unknown-linux-gnu`, 0 % speed cost):** `grep` keeps
  `unicode-case`, `unicode-gencat`, `unicode-perl`, and `unicode-script` (`\w`, `\d`, `\s`, `\b`, `(?i)`, `\p{L}`,
  `\p{Hangul}`) alongside `perf-dfa` and `perf-inline`, and drops only `unicode-age`, `unicode-bool`, and
  `unicode-segment` (patterns using `\p{Age:…}`, `\p{Emoji}`, or `\p{Grapheme_Cluster_Break:…}` fail explicitly
  as `bad_pattern`; `docs/size.md`).

## 0.1.2 — 2026-12-14

Lifecycle hooks; read-only paths (`--freeze`, `permissions.frozen`) and schema-checked answers
(`tongs run --output-schema FILE`); lower memory in long sessions; a smaller, faster binary. The x86_64 Linux release
binary is 9,821,496 bytes, 178,504 under the 10,000,000-byte release gate that 0.1.1 was over, with `panic = "unwind"`
kept for RAII cleanup. Paired speedups across `grep` (2.84× wall), `edit8` (2.64× CPU), `view_session` (−17.1 %),
`switch` (−21.7 %) and `Session::prices` (6.26×) (`docs/size.md`); hosted cache probing
(`tongs doctor --hosted-cache`), session export (`tongs sessions export`), shell completions (`tongs completions`) and
`.tongsignore`.

Session files: a session that used hooks holds entries 0.1.1 cannot read (it says to upgrade); a session that used
none is written as before. With no hooks configured, every request matches `tests/golden/` byte for byte. Live runs on
`bloomery-serve` 0.4.7 (`docs/records/2026-12-14-local-bloomery.md`) and hosted `glm-5.4`
(`docs/records/2026-12-14-hosted-glm54.md`) were made before hooks, `--freeze` and `--output-schema` landed.

### Lifecycle hooks

- Added lifecycle hooks at eight session boundaries (`session_start`, `user_prompt`, `pre_tool`, `post_tool`, `stop`,
  `pre_compact`, `session_end`, and detached `notify`) configured in your user config file under `hooks`, with
  `"hooks": "off"` and `--no-hooks` on `tongs chat` and `tongs run` (`docs/hooks.md`, `docs/config.md`).
- **Project hooks behind per-folder SHA-256 trust:** repositories may supply `.tongs/hooks.json` or read-only
  `.claude/settings.local.json` / `.claude/settings.json` (never following symlinks, max 256 KiB). Repository hooks never
  run before explicit trust (including `session_start`): `tongs chat` prompts once showing each hook's event, matcher,
  and full command and saves the decision under `trusted_project_hooks` keyed by canonical work folder and exact file
  SHA-256 (any file edit asks again). Untrusted repositories draw `hooks: N in this repository, not trusted (/hooks trust)`,
  `/hooks trust` and `/hooks untrust` toggle live, headless `tongs run` skips untrusted files with a stderr notice unless
  `--trust-project-hooks=<sha256>` matches the exact digest, and trusted repository hooks carry `project` / `(project)`
  markers under the same limits as user hooks. Unsupported repository hook paths emit a visible `project_hooks_ignored`
  notice.
- **Process isolation & monotonic tightening:** hooks run direct argv without a shell, inherit only tongs's allow-listed
  environment plus per-hook `env` (printed by variable name only in `tongs config`), and are ended by Unix process group
  on timeout or cancellation. `pre_tool` hooks have no `allow` verdict (any `"allow"` string maps to `pass`) and cannot
  override `permissions.deny`, `plan` mode, protected paths, the sandbox, or the work-folder limit; a hook-forced ask
  offers no "always" grant. `pre_tool` and `post_tool` share the exact rule/matcher parser with `permissions`.
- **`post_tool` result filters:** `post_tool` hooks may replace tool output (`replace` / `updatedMCPToolOutput`) only
  with text shorter than or equal in UTF-8 bytes; longer replacements fail by name (`hook_filter_too_long`) leaving the
  original intact. The journal keeps both the filtered text and the original (`tool_filtered`) for byte-equal replay,
  tool rows show `· filtered by <name>`, and `/inspect` shows `filtered by hook <name>: <before> → <after> bytes`.
- **`pre_tool` argument rewrite:** `pre_tool` hooks may supply replacement arguments (`arguments` / `updatedInput` /
  `hookSpecificOutput.updatedInput`, at most one rewrite per call). `tongs` re-plans the call from the rewritten
  arguments and runs the rewritten plan through the normal permission path, journaling both original and rewritten
  arguments (`tool_rewritten`) and marking both the approval card and tool row with `rewritten by hook <name>` and the
  rewritten target. Invalid schema or work-folder escape fails as `hook_bad_rewrite` and denies the call.
- **Detached `notify` event:** observation-only `notify` hooks (`Notification`) fire detached when `tongs` waits for the
  person (`approval`, `question`, unfocused `turn_ended`, or headless `run_ended`) with a 5 s default timeout and ignored
  stdout so they never delay turns; timeouts and non-zero exits are reported visibly.
- **Protocol, replay & visibility:** strict JSON stdin/stdout/exit-code protocol compatible with existing hook scripts;
  failed hook output never reaches the model; replay never re-runs hooks; zero cost and byte-identical requests when
  unused. Hook-added entries (`hook`) and filter/rewrite side records (`hook_effect`) use their own journal kinds, so a
  session that used hooks does not open in 0.1.1 or earlier builds (older builds fail by name with `unknown_kind` and
  prompt to upgrade `tongs`). Plain-English transcript rows (no snake_case event names, error-kind identifiers, or raw
  milliseconds on screen), single-row `⊘ <tool> <target> · denied by hook <name>: <reason>` denials, single-row prompt
  blocks, normal-weight sent-back stop rows (keeping `(1 of 2)` across reopen), dim context rows obeying `show.notes`,
  `hook <name> asks: <reason>` approval cards, `/hooks` in chat with `failed last run` marks, `hooked` JSONL events and
  `refusals.denied_by_hook` in `tongs run --json`, and an injectable `tongs_core::hooks::Hooks` trait for in-process
  hosts alongside `CommandHooks`.

### Binary size (−782 KB on x86_64 Linux)

- Release profile: kept `panic = "unwind"` so dropped guards end running `shell`, `page` and MCP process groups and
  remove sandbox temp folders and editor locks on panic (`docs/mcp.md`, `docs/size.md`), with `opt-level = "s"` on cold
  dependencies, `opt-level = 3` on `tongs-core`, `tongs-tui`, `memchr` and `serde_json`, and `opt-level = "z"` (with
  `strip = "symbols"`) on `tongs-cli`.
- Replaced `pulldown-cmark` in `tongs-tui` with a compact internal CommonMark + GFM parser (removing its 68 KB HTML5
  entity table and ~102 KB of PIE relocations).
- Replaced `ignore` (and transitive `globset`, `aho-corasick`, `walkdir`, `crossbeam-*`, `bstr`, `same-file`, `log`) in
  `tongs-core` with a compact internal `.gitignore` + glob matcher (`tools/glob.rs`), shrinking `THIRD-PARTY-LICENSES`
  to 121 crates.
- De-monomorphized tokio task spawns and blocking helpers across `tongs-core` and `tongs-cli`, and replaced production
  `slice::sort*` instantiations with a safe type-erased `heapsort_steps` helper.
- Restored `tools/check-size.sh` `LIMIT=10000000` (was provisionally 10,250,000 for 0.1.1).

### Session memory

- Measured on a development build of this release (before hooks landed), one chat session held open for 97 minutes
  and 1,728 turns against a fake server on x86_64 Linux: 9.0 MiB of anonymous memory, where 0.1.0 held 71.1 MiB at the
  same point, and CPU per turn stayed flat. Memory still rises slowly with history (2.9 MiB per hour in that run), so a
  session is not bounded; the thread count also creeps up across `/new`. Both are open as issues #30 and #31.

- Long sessions no longer keep every historical entry body in memory. After a compaction, a head move (`branch` /
  `switch`), an open or a settle, the in-memory `Tree` sheds entry bodies outside the active path's live projection
  window (entries before the last compaction's turn opening and `tail_start`, other branches and old side/off-path
  entries) while keeping an 80-byte zero-padding slot (niche-packed `Body`, id, timestamp, parent link, turn, packed
  `Tally`, waiting count, kind, flags and 32-byte `EntryLocation` with a 128-bit SHA-256 line hash) and trimming
  `Projection`'s retained path to the same live window. Session-wide facts (root folder, title, approval mode, `engine`
  entry, inbox ledger, last request fields, last verdict), todo state, stop-check records and `PolicyEvent::GrantDir`
  grants stay accurate across shedding.
- Shed entry bodies reload on demand from the journal file via sought, 4 KiB-coalesced byte-range reads
  (`Store::read_ranges`) with reused `FieldBuf` parsing for `/tree`, `/inspect` and transcript replay on reopen (`-c` /
  session switch), `branch`, `switch`, `price`, `prices` and `use_engine` policy grants. A missing, truncated, edited,
  malformed or mismatched journal line fails by name (`entry_unavailable: …`, `JournalError::EntryUnavailable`) rather
  than returning an empty body. Detached read-only views (`Journal::view` / `Journal::peek`) skip per-line SHA-256
  hashing.
- chat: while `/tree` is closed on a shed session, turn-end refreshes build a bounded live-window snapshot in memory
  instead of hydrating the full tree every turn; opening `/tree` (`Ctrl-T` or `/tree`) loads the full tree on demand
  and closes the overlay with the named refusal if reload fails.
- Measured on x86_64 Linux (`memory_bound`, `docs/size.md`), 2,000-turn bench with a compaction every 20 turns
  (10,101 entries, 12.71 MiB / 13,322,790 B journal on disk, byte-identical): 6 entries resident (10,095 shed),
  80 B/slot, tree entries heap 0.04 MiB, total accounted heap 1.21 MiB (0.62 KiB/turn).

### Performance

- `grep`: parent-dir descriptor opens, `Walker::without_sizes()`, SIMD `memchr(0)` binary check, reusable worker
  scratch buffers, batched parallel directory scan, and automatic SIMD `memchr::memmem` fast path for literal patterns
  (plus `regex` `perf-dfa` + `perf-inline` for general regexes). Paired on x86_64 Linux against `770d4c4`
  (`tools/bench/ab.py`, `docs/size.md`): wall 859.62 to 302.57 ms (2.84× faster), CPU 768.94 to 493.75 ms (1.56× less
  CPU).
- `Session::prices`: replaced O(N²) per-node pricing with an O(N) held-chain prefix index (`HeldIndex` + incremental
  `Track`, backed directly by `Last::chain`). Paired on the 10,031-entry session with 6,011 branch points
  (`tree_overhead`, `docs/size.md`): 67.644 to 10.812 ms (6.26× faster).
- `edit` and `read`: trimmed unchanged prefix/suffix lines before unified diffing (`AppliedChange::of`), avoided double
  file opens and full-line `Vec<&str>` allocation in `read::render`, and used SIMD `memchr`/`memmem` in `edit`.
  Paired on an 8 MB file (`ab.py`, `docs/size.md`): `edit8` CPU 58.98 to 22.37 ms (2.64× faster), wall 183.00 to
  145.25 ms; `read8` CPU 16.44 to 15.01 ms.
- Journal replay and serialization: borrowed JSON keys, reused `FieldBuf` in `Journal::replay` and reload verification,
  replaced `#[serde(flatten)]` with direct `write_entry_json`, and hydrated owned `Snapshot` trees in place. Paired on
  the 10k-entry `MemStore` fixture (`tree_overhead`, `docs/size.md`): `view_session` 19.492 to 16.152 ms (−17.1 %),
  `switch` 9.476 to 7.423 ms (−21.7 %).

### CLI & diagnostics

- `tongs doctor --hosted-cache` (`tongs_core::probe::probe_granular`): calibrates and saves hosted `granular:MIN:STEP`
  prefix-cache rules (`docs/records/2026-12-14-hosted-glm54.md`), plus config-aware `tongs doctor` reporting for
  configured `context`, non-budget `effort_field`, and short-prompt `no_reuse` guidance.
- `tongs sessions export` (`md` / `json`), `tongs completions` (`bash` / `zsh` / `fish`), `.tongsignore` ignore rules
  in `list`/`grep`, and `tools/bench/discover.py` (`docs/discover.md`).

### Fixes

- Windows `~` home resolution: `chat::home_for` falls back to `USERPROFILE` on Windows when `HOME` is unset or empty
  (fixing `no_home` refusals for `~` paths in `tongs chat`, `tongs run PROMPT`, and `tongs sessions`).
- Reopened session replay: a failed tool call now replays its failure reason row (and a failed `shell` call its last
  non-empty output line), and `check` notes replay as wrapped `UiEvent::Checked` rows rather than a single truncated
  note row.
- `!… &` background-process notice (#19): `Session::run_command_outcome` reports whether a `!` command left a
  background process in its group that was stopped on exit, and `tongs chat` draws `STOPPED_BACKGROUND_NOTICE` before
  the run ends.

### tongs-core & Testing

- Entry shedding and on-demand reload API: `Store::read_ranges`, `ByteRange` and `StoreError::RangeOutOfBounds`;
  `Journal::shed_inactive`, `Journal::reload_entry`, `Journal::hydrate_tree`, `JournalError::EntryUnavailable` and
  `ReloadCause`; `Tree::slot`, `Tree::slots`, `Tree::meta`, `Tree::resident_entries`, `Tree::entries_all`,
  `Tree::resident_len`, `Tree::shed_len`, `Tree::is_hydrated`, `Tree::slot_size`, `Tree::shed_for_active`,
  `TreeError::EntryShed`, `EntryMeta` and `EntryRef`; `TreeView::new` returns `Result<TreeView, TreeError>`;
  `Session::tree`, `Session::price`, `Session::prices` and `Snapshot::hydrate`, `Snapshot::tree`, `Snapshot::price`,
  `Snapshot::prices` are `async` (with `Snapshot::live_tree`, `Snapshot::card`, `Snapshot::is_hydrated` and
  `HydratedSnapshot`).
- Added `TONGS_TEST_BIN` support across CLI integration test suites, `crates/tongs-cli/tests/diet_contracts.rs`,
  `crates/tongs-core/tests/memory_bound.rs`, and `tools/bench/diet-gate.py`.

## 0.1.1 — 2026-12-13

Agent Skills (`SKILL.md` folders, the same format other agents read), a todo list the model keeps and you can see,
thinking you can read as it streams, lookups folded into one row with the lines each read covered, the applied diff
of each edit left in the transcript, and the terminal's title naming the chat. Fixes: the chat had a hidden 100-turn
limit; `tongs doctor` failed reuse on servers that do not report cached tokens; a thinking budget read as applied when
the server gave no sign it was; `config set` refused engine keys. The x86_64 Linux binary is 10.1 MB, over the 10 MB
rule for this release only; 0.1.2 brings it back under ([`docs/roadmap.md`](docs/roadmap.md)).

### Thinking budget honesty and configurable field

- budget: every place that reports a thinking budget (chat opening and `/model` rows, `tongs run` opening notes and
  `tongs doctor`) now states only what tongs did
  (`asked for a budget of 4096 via reasoning_budget (effort medium; the server's answer gives no sign it was read); --effort max lifts it`,
  naming the configured field when set) instead of saying `thinking capped` or that a budget was sent as if it applied.
  In `tongs doctor`, a 2xx to the budget probe is marked `– unconfirmed` (never `✓`) and `--json` reports
  `"status": "unconfirmed"` with `"field"` (#22).
- config: an engine entry now takes `budget_field` (default `reasoning_budget`) to change only the JSON request field
  name carrying the thinking budget on the wire (for example `"budget_field": "reasoning_budget_tokens"` for Strata,
  documented in `docs/servers.md`), accepted with `effort_field` `reasoning_budget` or omitted and refused when
  `effort_field` names another mechanism. Default request bytes and journal lines are unchanged; `tongs config` shows
  `budget_field` (#22).

### Doctor reuse and tool checks

- `tongs doctor`: the `reuse` row now reads `whole` when the exact repeat re-read all tokens (because it lacked the
  first answer, as on hybrid recurrent or whole-sequence slots) while the extension reused the held sequence, and
  updates the `cached` row to the extension's count; it also checks warm answers when a server omits
  `prompt_tokens_details` on cold requests. Servers that report no cached tokens now show `not reported` on the
  `cached`, `speed` and `reuse` rows rather than failing `reuse`, and `docs/doctor.md` explains each `not reported` row.
  The `tools` probe now asks for an immediate call with up to 2048 tokens (was 512) so thinking models do not get cut
  mid-thought, and a cut answer reports `cut at the length limit (2048 tokens), retry with …` rather than failing tool
  calls (#23).

### Lookups fold, read ranges show, and edits leave their change

- chat: a `read` row now shows which part of the file was read. A ranged `read` (`start_line`/`end_line`) shows its
  1-based inclusive range with an en dash (`✓ read grep.rs:120–180`); an open `read` shows the path plus the line count
  reported by the tool in dim tone (`✓ read grep.rs  412 lines`), never a guessed number; a `read` cut short by tool
  limits shows the range actually returned (`✓ read big.rs:1–2000`); and folded `read` rows carry ranges per target
  (`✓ read ×2  files.rs:1–80 · cx.rs`) while disambiguating colliding paths on the path part alone. Live mapping and
  reopened sessions (`restore::Shows::Read`) share one target formatter and header parser (`UiEvent::ToolFinished.read`
  defaults to `None` so older logs replay unchanged).
- chat: consecutive successful calls of `read`, `list`, or `grep` fold into one row (`✓ read ×3  tools/files.rs · cx.rs ·
  tools_suite/files.rs`), drawn at the top of the live region while the run is open and committed once when another tool,
  a failure, a thought, prose, an approval card, a notice, or the turn's end closes it. A single call commits today's row
  unchanged; path targets use the shortest unique `/`-delimited suffix; repeated targets are listed once while `×N`
  counts calls; total time shows from 1 s; narrow screens drop trailing targets behind ` +K` while keeping the glyph,
  name, `×N`, and at least one target. `Ctrl-X` inspect keeps one entry per call, and `tongs run` keeps one line per
  call.
- chat: a successful `write` or `edit` commits its row with its `+a −r` size (in dim tone) and its applied unified diff
  underneath in every permission mode (`ask`, `edits`, `all`), indented without the approval card's bracket, with one
  context line around each hunk, capped at 8 diff rows per call plus one dim cut row (`… N more lines · ctrl-x shows the
  call`) when more lines changed. Failed, rejected, or interrupted writes keep their row and reason row with no diff.
  `tongs-core` computes the bounded diff (`AppliedChange`) inside the `write` and `edit` tools from the before/after
  bytes they already hold and attaches it to `Event::CallFinished.change` (never model-visible, never journaled);
  `UiEvent::ToolFinished.change` uses serde default so earlier logs replay unchanged. No journal format or wire change:
  a resumed session shows the edit row as before, with no size and no diff.

### The chat has no turn limit

- chat: a run in the chat no longer stops by itself after 100 model turns (`cut short … turn limit, 101 model turns`).
  The harness's limit of 100 applied to every client, while `max_turns` and docs/config.md said the chat had none; a
  long task in the chat stopped in the middle. The person stops a chat's run with Esc. `tongs run` keeps its bound
  (`--max-turns`, `max_turns`, 100 by default).

### The todo list

- todo: the model keeps a short checklist with one tool. A call sends the whole list (at most 20 items of at most 120
  characters, each `pending`, `doing` or `done`, at most one `doing`) and gets back one line of counts, `unchanged: …`
  when it sent the list as it was. A call over a bound is a named error that states the limit; nothing is cut. The call
  changes nothing outside the session, so it asks in no mode, `plan` included. Its definition is 723 bytes in the
  header's tool list (about 181 tokens), after `tell` and before the servers' tools.
- chat: while a run is going and the model has written or confirmed the list in it, the checklist stands above the
  status line, at most five rows (the done items in one row, the item being worked on as the one bright row, the pending
  items, `… N more`). It gives way first: only the doing row on 12 rows or fewer, nothing on 6 or fewer, and it never
  takes the streaming answer's last row. When the run ends, for any reason, the checklist leaves in the same frame and at
  most one row stays: `✓ todo  4/4 done`, `todo: 2 left`, or `todo: stopped at "…" · 2 left` when the run was cut off. A
  list from an earlier run is never drawn as live: one dim row, `todo from before: 2 left · /todo shows · /todo clear
  drops`, until the model sends the list again.
- `/todo` lists the list with its numbers; `/todo add TEXT`, `/todo done N`, `/todo drop N` and `/todo clear` change it
  between runs, each a `todo` entry in the journal and one dim row. The model is told at the end of your next message.
- The model sees the list, beside its own calls, only at the tail of a request and once for each change: after your
  edit, at the first message of a run that carries a list with items left, and after a summary, where the summary's text
  is assembled.
- Config: `todo` (`on`, the default; `off` leaves every request as it was, byte for byte), `todo_nudge` (`off`, the
  default; `once` asks the model once more when it ends a run with items left, never twice: not measured yet) and
  `show.todo`.
- Journal: a new side kind, `todo` (your edit and the whole list after it), and three note kinds, `todo_carried`,
  `todo_edited` and `todo_nudge`. A build before this one refuses a journal that holds a `todo` entry by name
  (`unknown_kind`), as it does any entry it does not know. No wire version moves.
- `tongs run`: a `todo` call is a tool call like any other in each output format; there is no checklist.
### Thinking you can read, tool rows without noise

- chat: the model's reasoning is drawn whole by default (`show.thinking` `full`): while it thinks, its text streams in
  place, dim and italic two cells in under a head row `· thinking…`, wrapped at words, in a section of ten rows the newest
  text scrolls up through; when the thought ends, its last ten rows stay in the scrollback under `· thought for 3s`
  (`(+K earlier lines)` when rows were left out), between the tool rows with no blank row around it. `line` is the one
  row a thought there was before, now its first line once the thought has ended (what it set out to do, and the title of
  its entry in `/inspect`); `off` draws nothing; `true` and `false` in an older file are `line` and `off`. On a short
  screen the thinking rows give up their rows first: at most four rows at 24 rows or fewer, two at 12 or fewer, the head
  row alone at 6 or fewer, before an approval card, the input line, the status rule and the tool rows.
- chat: `Ctrl-E` with nothing typed opens a thought cut by the screen's height in place, every row the screen has
  (`^E all` on the hint row), and folds it on the next press; with no live thought it opens `/inspect` on the newest
  thought.
- chat: `/thinking` moves `show.thinking` to its next value (`line → full → off → line`) for this chat only, as
  `/set thinking VALUE` does; the config file is not written.

### Agent Skills

- Agent Skills (`SKILL.md` with YAML front matter) are discovered from project roots (`.tongs/skills`, `.agents/skills`,
  `.claude/skills`) and user roots (`$XDG_CONFIG_HOME/tongs/skills`, `~/.agents/skills`, `~/.claude/skills`), first
  found winning on a clash. Malformed skills are skipped and named once at start (`skill_skipped: …`), never crashing
  the session.
- A new session with tools and at least one skill appends a sorted `# Skills` block (descriptions cut at 240 chars,
  capped at 64 skills) after the project file in its header and registers the `skill` tool; with no skills discovered,
  requests send zero extra bytes and no `skill` tool is listed. Reopening a session (`-c` / `--session`) keeps its
  header's exact system text and tool list so the cached prefix holds.
- Calling the `skill` tool loads the `SKILL.md` body (front matter stripped), lists companion files, and grants
  read-only access to the skill's folder (persisted via a `grant_dir` policy entry in the journal so reopened sessions
  keep it; `read`/`list`/`grep` work and `write`/`edit`/`move` are refused `read_only`), with no approval in any mode.
- chat: the opening screen shows `skills: N (P project, U yours)` when skills are loaded, `/skills` lists loaded,
  unlisted, skipped and shadowed skills, and `/<name> [text]` invokes a loaded skill (built-in commands always win on a
  name clash).
- `--no-skills` and the config key `skills` (`on` or `off`, default `on`) turn skills off; `--no-project-file` drops
  project skills along with `AGENTS.md` and `CLAUDE.md` while keeping user skills.

### Summaries that are no summary

- A compaction whose summary request comes back as a tool call now asks again without tools. The second ask (still once,
  and its answer still final) sends `tool_choice: "none"` where the session lists tools, after the line it already
  appended; the messages before the instruction and every other field are the first ask's, so the server's cache of the
  first holds. Measured on one local model, 2026-12-13, at the cut that had failed: the first request was a tool call
  6 of 10 times and the second ask 0 of 6, with a median 0.996 of the prompt reused. A cut summary is asked again as
  before, with no `tool_choice`. Ordinary requests and the first summary request send the bytes they did.
- A tool call the model writes as text is no longer stored as the summary. After blocks of tool-call markup
  (`<tool_call>…</tool_call>`, `<function=NAME>…</function>`, `<|tool_call|>…<|/tool_call|>`, `[TOOL_CALL]…[/TOOL_CALL]`; an
  unclosed block runs to the end) are removed, an answer with fewer than 40 characters other than white space left, or
  one that opens with such a block, is asked again like a call; so is a text with no markup and fewer than 40 such
  characters. In the same measurement, `tool_choice` `none` on the first request gave markup as text in 2 of 10
  answers; the rule rejects those 2 of its 36 text answers and no other. A text that only names a tool is a summary.
- A second answer that is still no summary ends the compaction by name and writes nothing, as before: `summary_called`
  (also for a call written as text), or the new `summary_short` with how many characters other than white space the
  answer held. When a summary was asked again the chat draws one dim row (`the summary was asked again without tools: …`,
  or after a cut summary `the summary hit the length limit before it ended: …`) and `--events` has `summary_again` with
  `why` `called`, `cut`, `marked` or `short`. A written compaction keeps the instruction as asked, so the journal says
  which ask gave the summary; its format is the same.

### The terminal's title

- chat: the chat sets the terminal's window or tab title: `tongs · <folder>` before a first prompt, `tongs · <session
  name>` after it (the name `/sessions` lists, at most 48 columns, no control character in it), with `● ` in front
  while a run works and `? ` while an approval waits. It is written when the state or the name changes, not per token,
  and the terminal's own title is put back at exit. `show.title false` writes nothing; `tongs run` writes none.

### Narrow screens

- chat: the reason row under a failed call takes the first of its forms that fits the width, and where none does it cuts
  the shortest with `…`. The sandbox's hint is the one that has two, both worded by the core: whole with `$TMPDIR` from
  65 columns, `sandbox: commands can write only in the work folder` from 53, and cut below that. Until now the row was
  the longer form alone, cut from 64 columns down (`…and $TMPD…`). The call's entry (`Ctrl-X`) still shows the longer
  one.
- chat: a narrow table cell wraps at its spaces; a word is cut by cells only when the word alone is wider than the cell,
  and a two-column character is never split. Until now a cell was cut at the column's width wherever the width fell
  (`never dr` / `ew it yo` / `urself` for `never drew it yourself` in a column of 8).

### Shell and grep

- `shell`: a command that ended on its own with a process it started still in its process group (a job put in the
  background with `… &`) has its result end with one line that says so, with no pid in it: `note: a background process
  was still running when the command ended and was stopped. Run the job in the foreground with a timeout_s that covers
  it, or, to leave it running past the call, start it in a session of its own and end the command only then: …`, then a
  one-line recipe for that. Until now the result was `exit_code: 0` and the output, so a model took the exit for the job
  having started while the job had been killed with the command (issue #19; `ssh … 'long job' &`, whose remote job never
  started). What ends the job is unchanged and was kept: the group is killed at the command's exit, so nothing a command
  starts outlives the call unless it leaves the group first. A plain `setsid … &` or `nohup … &` is ended too, since the
  job is still in the group when `sh` exits; the recipe's launcher is the command's own main process and ends only once
  the job is in a session of its own, so it works on Linux and on macOS, which has no `setsid` program. The executor
  takes one look at the group at the reap, before the kill, and its exit says whether anything was there: `Event::Exited`
  has a new field `left` (a `LeftBehind`, new) and `ShellReport` has `left` too. A command the timeout or a cancel ended
  gets no such line, since its first line already says the processes it started were ended; a person's `!` line keeps
  the command's own bytes, as it keeps none of the tool's advice.
- `grep`: a matching line wider than `grep_line_bytes` (300 by default) is cut to a window of at most that many bytes
  around its first match, and each side that was left out is marked with how many characters it held:
  `…[3 chars] aaaaaaaNEEDLEbbbbbbb …[37 chars]`. The cut falls on the start of a character at each end, and a line
  within the limit is the line as it is, byte for byte. Until now a line was its first 300 bytes and `…`, so a match
  past them was not shown at all (issue #20: 60 lines of over 1,000 characters from captured response bodies came back
  as 60 starts of JSON). The tool's description says that long lines are cut and `read` shows them whole: 267 bytes
  before, 348 after, in every request that lists the tools.

### Config

- `tongs config set`, `get` and `unset` now take every documented key of an engine at `engines.NAME.KEY` (`endpoint`,
  `model`, `reuse`, `exclusive`, `key_env`, `context`, `compact_at`, `reasoning`, `effort`, `effort_levels`,
  `effort_field`, `effort_budgets` and `vision`, plus one budget level at `engines.NAME.effort_budgets.LEVEL`), read from
  the file loader's own key table and checked by the file loader before writing. A splice changes only the named engine
  key, leaving every other engine, comment and byte untouched; an unknown key is refused naming the closest valid keys
  (#21).

### tongs-core

- `Said::Sandbox` carries both forms of the sandbox's hint for a screen, a `[&'static str; 2]` with the longer first,
  where it carried the one; `Sandbox::hint_forms` is new and `Sandbox::short_hint` is its longer form. The text the model
  reads and what a request sends do not change.

### Docs

- `README.md` and `docs/servers.md` name the `llama-server` builds the checks ran against, with their dates:
  `b1-59b7165` for the recorded runs of 2026-12-12, `b13129-79fb30779` for the captured answers of 2026-12-09 that the
  adapter is read against, and build `12774` for one measurement of 2026-12-11.

## 0.1.0 — 2026-12-13

The first release. What is in it, from the rows of [`docs/features.md`](docs/features.md) that say `yes` or `partial`:

### Measured, and what is known not to be right

- On one local model (Qwen4-35B-A3B on `bloomery-serve`, one RTX 5090) and ten Terminal-Bench 2.1 development tasks, one
  run each on 2026-12-13, tongs (commit `b6e2796`) passed 7 and pi 1.9.1 passed 6. On the five tasks both passed, run
  three times each, both passed 15 of 15; tongs sent 410 requests and generated 156,599 tokens, pi 366 and 160,176. That
  is parity, not a lead: three runs a task cannot rank two programs, the tasks were used during development, and tongs
  sent more requests. [`docs/benchmarks.md`](docs/benchmarks.md) holds the method and the earlier runs.
- The page-building runs in `docs/benchmarks.md` gave only the tongs arm a browser; a run with the same browser for
  every arm is not done yet. The 8-request median of its budget arm was not reproduced by a later build (28) and is no
  claim about the default.
- Known: under 65 columns the sandbox's reason row is cut in the middle of `$TMPDIR`; a narrow table cell can split a
  word; on Windows a path that starts with `~` is refused as `no_home` unless `HOME` is set; a reopened session shows no
  reason rows and no wrapped check lines, as the journal holds the model's text and not the screen's.
- Not in this release: a task list the model keeps, a graphics card for the page tool's browser by default
  (`browser_gpu: on` asks for it), a Windows build, a musl build.

### Failed tools and narrow screens

- chat: a tool call that fails says why, on the screen: under its row, one dim row indented under the tool's name holds
  the reason, cut to the width with `…`. For `shell` it is the last non-empty line the command wrote (the command's
  output is one stream, so stdout and stderr are not told apart), or, when the sandbox stopped it, the sandbox's short
  hint (`sandbox: commands can write only in the work folder and $TMPDIR`). For another tool it is the tool error's
  first sentence (`no_match: the text to replace is not in src/a.rs`); a deny rule shows the rule. A call that passed has
  no such row. `Ctrl-X` shows the same line in the call's entry. What the model reads and what the journal holds do not
  change. A reopened session shows no reason rows, as its journal holds the model's text, not the screen's.
- chat: below 60 columns the diff card draws no line-number gutter, so a code line keeps 8 more columns; a wrapped line
  continues under the code's first column at every width.
- chat: a code block's language header row is drawn from 13 terminal rows up; below that the block starts with its first
  line of code.
- chat: the stop check's lines (`checked: …`, `failing: …`, `not checked: …`) wrap onto up to three rows under the
  note's first column instead of being cut to one, so the verdict at the end of the line (`no errors, 240 frames in
  4 s`) is read at 40 columns and up; a line that needs more ends in `…`. A reopened session shows the journal's own
  note, cut as before. The text the model reads and the journal do not change.
- chat: the `!` and `/command` marks in the input are no longer drawn on a coloured band.

### Long unattended runs

- chat: on a short terminal (a phone with its keyboard open) `/mode` stays as a menu over the status rule and the rows
  are shared by one priority (input, selected option, rule, other options, hint, title); under three rows only the input
  line is drawn.
- chat: `/mode` and `/model` (with several engines in the config) are menus you choose from: `↑` `↓` move, `⏎` chooses,
  `Esc` closes; the hint row names the keys. An answer taller than the screen (`/help`, `/config`) says how many rows are
  above it (`↑ 44 lines above`) until the next key, and the session list and the tree count what they hide
  (`… 12 more`).
- A new session with tools is told the work folder's top level in its first context note: the lines `list` writes
  (folders marked, files with their size), at most 40 and about 1 KB, then how many more there are. It is written once,
  with the note, so the cached prefix never moves; an empty folder adds nothing, and `"overview": "off"` leaves it out.
- An answer cut at the server's length limit no longer ends a run at once. The run adds a `length` note ("your answer
  was cut at the server's length limit; continue from where it stopped, and prefer smaller steps") and asks again, up to
  two times in a row, each a turn; a third cut in a row ends it as before (`tongs run PROMPT` exit 79). A script and
  `-p` measure the server, so a cut still ends them at once. A cut answer's tool calls
  are never run, whole as their arguments may read: each is answered `cut_call`. A journal with a `length` note is
  refused by name by an older `tongs`.
- A long tool loop no longer marches into the end of the context window. A run compacts its own loop between two rounds
  once the last prompt is at `compact_at` percent of the window (the same line as between turns, 75 by default): the
  rounds between the turn's opening and the one the model has not read yet become a summary, and the next request sends
  the opening (the notes and the prompt as written), the summary and that round. It is the same summary request and
  journal entry as `/compact`; a summary that cannot be had stops the run's compactions with one `compaction_stopped`
  row and the run goes on. `tongs run PROMPT` now also reads the window from the server's `/props` when the config file
  names none, as the chat does.
- A compaction no longer gives up on the first summary that is no summary. An answer that is a tool call with no text,
  or a summary cut at its length limit, is asked once more: the same request with one line after the instruction (the
  server's cache of the first holds), once, and the second answer is final. The call is never run and a cut text is
  never kept; `--events` has `summary_again` with the first request's counts and the chat draws a row. The summary's
  `max_tokens` is now derived from the window and `compact_at` (an eighth of the window, raised toward 4096 where the
  window leaves room: at the default share only a window of 16384 gains, from 2048 to 2367), where a summary of a
  local reasoning model had been cut on windows under 32768.
- Four places where a state was worked out from other values now say it themselves. A restored turn whose edited
  message looks like a command (`/new topic`) keeps its text instead of gaining a second slash. The tree, the switch
  card, the edit's status line and the session list say the same thing (warm or cold) about the same price. `tongs
  sessions` says `(a call is running)` for a session that is open, not that its run ended. A reopened session's rows for
  `remember`, `forget` and a `list` or `grep` with no path show what the live rows showed.
- A `write` or an `edit` that succeeded now reads the file once and tells the model what it is sure is broken: a bracket,
  string or comment left open (a built-in scan with rules for JavaScript, TypeScript, JSON, CSS, C, C++, Java, Go, Rust,
  Python, shell and HTML), and the verdict of a real parser when it is on the machine (`node --check`, a Python `compile`,
  `sh -n`, `bash -n`, the scripts of an HTML page). The block starts `note: check `, shows at most five new findings in
  about 600 bytes, and is absent for a clean file. The config key `checks` adds a command for an extension or takes a
  built-in one away. A parser is only started, never installed, in the shell's sandbox, for two seconds. The check is
  recorded with the call in the journal (the `check` field of a tool line; a build before this one refuses such a line by
  name, `unknown_field`).
- `--shell-env NAME` (repeatable) and the config key `shell_env` give the `shell` tool and the MCP servers named variables
  of tongs's own environment beside the default seven. Only the name is recorded; a name that is not set is skipped and
  said once.
- `--add-dir PATH[:ro]` (repeatable) and the config key `add_dirs` grant the file tools folders beside the work folder;
  `:ro` is read-only (`read_only_folder`), the sandbox is handed the writable ones, and the session's first header records
  them (an optional `added` field after `folder`, written only for a session that has some). A saved session is granted them again;
  `session_other_folders` refuses a start that gives others. `--sandbox off` holds no `:ro` folder against a command. With a
  folder added the model, the `changed` list, the events and an approval show work-folder paths in full, as they always did
  for more than one folder.
- `--effort off|low|medium|high|xhigh|max` and the config keys `effort`, `effort_field`, `effort_levels` and `effort_budgets`
  ask the model to reason less or not at all, the way the engine's entry declares it takes the ask: `reasoning_effort` for a
  level, `thinking` (`{"type":"disabled"}`) or `template_kwargs` (`{"enable_thinking":false}` in the first header's render
  settings) for `off`, or `reasoning_budget`, a cap on the thinking in tokens for each level (low 1024, medium 4096, high 16384, xhigh 32768, max -1, -1 is no cap;
  `effort_budgets` changes any of them, and `off` is the render settings, never a budget of 0). A value the entry does not
  declare is refused by name before the first request. Unset, the request is byte for byte the same, so no `PREFIX_MOVES`
  entry: the request fields are in no digest. The assistant entry's request fields grow the optional `reasoning_effort`,
  `thinking` and `reasoning_budget`. An engine whose entry says `reasoning_budget` is asked for `medium` (4096 tokens) when no
  effort is set anywhere, and tongs says so once (`thinking capped at 4096 tokens (effort medium); --effort max lifts it`); the other three ways
  send nothing unasked. `tongs doctor` has a `budget` row: it passes when `/props` declares `reasoning_budget` as `request` (the
  server takes an integer `reasoning_budget` in each request) and `--save` keeps that as a declared fact, so that an entry that
  declares no `effort_field` takes `reasoning_budget` (the entry's own field wins); with no such declaration the doctor asks the
  server once (the next entry) and the row says what came of it, or says not declared and names the entry line to write
  where it asked nothing, and any other word is shown as written and read as nothing declared. The
  fact file's optional `budget` is a new key of fact file version 1, as `prefill` was.
- A start by `--endpoint` alone, or on an engine whose entry declares no `effort_field`, now asks for the default thinking
  budget (`medium`, 4096 tokens) when something says its server takes one, and finds out when nothing does. In order: a
  fact kept for the engine; the server's own `/props` (`"reasoning_budget": "request"` in it, read at each start, no request of
  its own); else the first `tongs chat` or `tongs run PROMPT` start asks the server once, before its first turn, by one streamed
  request of one answer token (`"max_tokens":1`, the message `Say ok.`, no tools, `"reasoning_budget":4096`; at most 10
  seconds, not journaled). A 2xx is kept as a fact in the state directory, where `tongs doctor --save` keeps its facts, so no
  later start asks, the budget is sent with each request, and the start says so in one row (`thinking_budget_asked: …`); a server
  that accepts the field and ignores it gets the field with no effect, which one request cannot tell from a cap that works,
  and the row says so, where it does not claim `thinking capped`. A 400 or 422 is kept as a new fact word, `refused`
  (`budget` in the fact file), nothing is sent, and one row says so (`thinking_budget_refused: …`); `tongs doctor --save` asks
  again and undoes it. Any other answer (401, 403, 404, 408, 429, a 5xx, no answer, no connection, a cut stream) keeps
  nothing, sends no budget, says `thinking_budget_unknown: …` and is asked again at the next start; it never fails a start.
  `--effort` where no budget is sent is refused naming why and the way out (`tongs doctor`, `effort_field` in the engine's
  entry), where it was refused with "a start by --endpoint alone has none". To turn the one extra request off, set
  `TONGS_ASK_BUDGET=off` (or `0`, `false`, `no`) or `"ask_budget": "off"` in the config file (the variable wins; `tongs config`
  shows both as `ask_budget` and `ask_budget_source`). It is not made where the entry names `effort_field`, for `--effort off`,
  by `tongs run -p`, `--script` or `tongs config`; `tongs doctor` makes the same request and shows it in its `budget` row.
  Before, only the entry's field or a kept fact turned the budget on, so a first run on a server that took it ran without it
  (neither captured server, `bloomery-serve` 0.4.6 and `llama-server`, declares one in its `/props`; a hosted API has no
  `/props`). `-p` and `--script` send what they always sent. A request on a start that has the budget now carries
  `reasoning_budget` where it carried none; any other request is byte for byte what it was, so no `PREFIX_MOVES` entry (the
  field is in no digest).
- The model a response names is on each `turn_ended` event and the journal's `assistant` entry (optional fields), and one
  `model_served_differs` line a session says when it is not the model asked for.
- `--json-deltas off` writes one event a finished text or reasoning block.
- A session's lock is let go where the session is dropped, by name (`flock` is per open file description, so a child that
  inherited the descriptor kept the lock): a drop followed by an immediate reopen in one process no longer finds
  `held_here`.

### Commands

- `tongs chat`: a terminal chat with tools in a work folder, drawn inline so the conversation stays in the terminal's own
  scrollback. Multi-line input, messages typed while a turn runs are queued, the last answer can be copied, and the
  prompt can be written in `$VISUAL` or `$EDITOR` (`Ctrl-G` or `/edit`). `@` completes a path from the work folder (no
  content is attached). Each prompt sent is remembered per folder, in plain text, readable by its owner alone, and Up and
  `Ctrl-R` recall it; `"history": "off"` in the config file keeps none. A bell or an OSC 9 notification tells that a turn
  ended or needs approval while the window is out of focus (`notify` in the config file).
- `tongs run PROMPT`: one task with the chat's tools, config, MCP servers and sessions, and nobody to ask. `--mode`,
  `--max-turns`, `--timeout`, `--json`, `--quiet`, `--sandbox`, `--work`, `-c` and `--session`. Its exit codes are named:
  0 done, 79 `incomplete`, 80 `refused` (a whole answer, but a call was refused), 81 `timed_out`, and 130, 143, 129 or 131
  for a signal that stopped it. A run that does not end whole says on stderr what it changed in the work folder so far
  (`partial_result`), and `--json` carries it as `changed`.
- `tongs run --script FILE` plays a session from a script, one outcome line per model turn, and `tongs run -p TEXT` runs
  one prompt with no tools, with standard input after the `-p` text.
- `tongs doctor`: asks a server what it can do before a first session. It reads what `/props` declares (name and build,
  window, slots, the template's tool and parallel-call support, sight), then sends at most four small streamed requests,
  one after the other, the whole run bound to one minute: whether the stream carries `usage` and the server counts cached
  tokens or sends `timings`, how fast it read the prompt, the reuse rule its counts show, and whether a native tool call
  comes back with arguments that parse (the tool answer may write 512 tokens, and one the limit cut is `not checked`, exit
  79, never a failed call; a plain answer cut before any text is sent back as a session would, and counts that then fit no
  rule are `not checked`; one the model ended with nothing is not sent back, as a session asks again, and the reuse row says so). A first request that read under half as fast as a later one is left out of the rate. Each check
  is passed with its numbers, failed with a named reason, not declared or not checked; the closing lines say what tongs will do about each gap. `--json` prints one object. `--save` writes
  the reuse rule and the prompt rate as the engine's facts, source `probed`, which the reopen card's seconds (an
  estimate: the rate is one short prompt's) and the first-token limit read. For a probed rate the limit is 30 s plus
  four times the read of the request at that rate, so an engine that reads a long prompt slower than the probe saw is
  not cut off. It exits 0 when the engine can run a tool session.
- `tongs sessions` lists the sessions; `tongs config` shows the settings the flags, the environment and the config file
  came to, `--init` writes a starter file and `--system` prints the system text a new session would send.
- `tongs` alone on a terminal is `tongs chat`; piped, it is refused by name (`no_command`, exit 64). `tongs help COMMAND`
  prints that command's help.
- `tongs memory` prints the notes earlier sessions saved (the paths of the two files and their lines), `tongs memory
  --edit [--user]` opens one in `$VISUAL` or `$EDITOR`, and `/memory` in a chat shows them in the transcript.
- `tongs send [--to SESSION | --inbox FILE] [--from NAME] TEXT` appends one message to the inbox of a run or a chat, from
  an argument or from standard input; `--to` finds the file in the session's journal.
- `--inbox FILE` and `--outbox FILE` on `tongs run PROMPT` and `tongs chat`: messages into a session while it works, and
  one tool, `tell`, for the model to send one out to whoever launched it (below, "Messages in and out").
- Named exit codes, listed in every `--help`.

### Chat

- Slash commands from one table: `/help`, `/sessions`, `/tree`, `/new`, `/edit`, `/compact`, `/model`, `/mode`, `/mcp`,
  `/memory`, `/stats`, `/config`, `/set` and `/quit`. A line that is not a command is never run; `//` sends a line that
  starts with one slash.
- `!cmd` runs a shell line in the work folder with no approval and no model turn, in every permission mode; the model
  reads what it printed with your next message.
- `/model NAME` moves the session to another engine of the config file between turns. The journal records the engine, and
  a reopened session goes on at the engine it last ran on.
- Speed, shown. A turn ends with `done in 17s · 142 tok/s · pp 2.1k tok/s · first token 0.4s` (a turn under a second
  says its line when it measured a rate that is no sample, `done in 0.4s · 224 tok/s`): the
  rate the server reported where it did, else tokens over the time between the first and the last piece (at least
  250 ms, marked `~`), the rate the server read the prompt at over the tokens it computed, and the wait for the first
  token. A figure that was not measured is left out, and so is a rate over too few tokens (under 32 completion or 100
  computed prompt tokens: a sample, kept and marked in `/stats` and `--json`; a run's rates are judged on their sums). `/stats` lists each request of the last run and the session's
  totals. `tongs run` adds the same parts to its summary line, `--json` adds a `speed` object to the `result` and to each
  `turn_ended` event, and the journal's `assistant` entry carries the request's own `speed` (an optional field: a
  journal with a `speed` needs this tongs or a newer one, and a tongs that has no `speed` refuses such a line by its name,
  `unknown_field`, as it refuses a line with a picture).
- The status line shows the prompt the engine counted for the last request, and with the window known (`context` in the
  config file, else the server's `/props`) the share of it that is used. Gleed, a small flame in the start header, shows
  what the server still holds of a reopened session, and one sign at the left of the status line shows whose turn it is.
- `NO_COLOR`, `COLORTERM` and `TERM` are read; a `TERM` that is unset, empty or `dumb` is refused by name. Shift-Enter
  adds a line where the terminal speaks the kitty keyboard protocol. `--reduced-motion` and `TONGS_REDUCED_MOTION` stop
  every movement. The terminal is given back at the end, on a signal and on a panic.
- An approval card takes `y`, `a`, `n` and Enter only 400 ms after it showed, so type-ahead never answers a card you had
  not seen.
- The screen, from the merge of the TUI work (2026-12-13). `/theme NAME` switches the palette for this chat (`forge`,
  `tokyo-night`, `catppuccin`, `rose-pine`, `mono`), and a bare `/theme` lists them. Code cards are coloured by language.
  A table is drawn as a table, and as stacked cards where the terminal is too narrow. A diff shows line numbers, and the
  words that changed in a line are marked. `/` filters the tree and the session list. `/inspect`, or Ctrl-X, opens the
  thoughts and tool runs recorded in this session. The composer moves by word (Alt-B, Alt-F, Ctrl or Alt with an arrow),
  deletes a word (Ctrl-W), and undoes and redoes (Ctrl-Z, Alt-Z). On a truecolour terminal a selected row and a block of
  content (the person's message, a code card, a diff row) are painted; with `show.surfaces` off nothing is painted.
- Streaming cost, measured with the frame-time mode of the `tongs-tui` `demo` example on one aarch64 Linux machine at
  100×30, over 100k streamed tokens: taking one streamed text delta into the state went from 7,954 ns to 64 ns, and
  taking it and drawing the frame after it from 20,749 ns to 13,031 ns (1.6 times); `view` at p50 went from 10 to 7 µs
  and a whole frame at p50 from 18 to 10 µs. The mode prints both the apply time and the apply-plus-render time.
- `keyboard_probe` in the config file and `$TONGS_KEYBOARD_PROBE`: how long the chat waits at start for the terminal to
  say whether it speaks the kitty keyboard protocol, in milliseconds from 1 to 10000 (1000 when nothing says), or `off`
  to ask nothing. The terminal's device answer ends the wait at once. Keys typed during the wait are kept, and an answer
  that comes late or in pieces is never typed into the composer. A terminal that answers after the wait is read as one
  without the protocol.
- The git branch on the status line is read again when a turn or a `!` line ends, so a checkout made during the chat
  shows. A head or a project file that cannot be read is said at the start by name (`git_head_unreadable`,
  `project_file_unlooked`) and not shown as no branch.

- Choose what is shown. `show` in the config file switches the figures and rows the chat and `tongs run` draw, one by
  one: `speed` (all, off, or a list of `decode`, `prompt` and `first_token`; on the end-of-turn line and in the summary of
  `tongs run`), `meter`, `thinking`, `notes`, `splash`, `eyes` (Gleed's eyes at the left of the status rule) and `endpoint` (the line that says the engine is not on this machine). Every default is what tongs drew before the key existed.
  `/stats` and `--json` carry every figure whatever is chosen, and a refusal, a note that the sandbox is off and an
  approval card are drawn whatever is chosen. `max_turns` and `timeout` in the file are the bounds `--max-turns` and
  `--timeout` give `tongs run PROMPT` (a flag wins). `tongs config` says where each value came from (`flag`, `$VAR`, the
  key of the file, or `-` when the default holds), `tongs config get KEY`, `set KEY VALUE` and `unset KEY` change one key
  of the file and leave its comments and every other line as they were (a change that would leave a file tongs refuses is
  not written), and `/config` and `/set KEY VALUE` do the same in a chat, `/set` for that chat alone. No key changes a
  byte a request sends. `docs/config.md` lists every key, and a test holds every flag to a key or to a reason it has none.

### Engines

- Any server with an OpenAI-compatible `/v1/chat/completions` endpoint (`--endpoint`, or an engine in the config file),
  local or hosted over `https`. A hosted API's key is the environment variable `--key-env` or `key_env` names; the key is
  never a flag and never in the file.
- When the engine is not on this machine, the chat's opening rows and the standard error of `tongs run PROMPT` say so
  once, naming the host and that it receives the whole conversation and every file the model reads (`SECURITY.md`): an
  address in a private range as another machine on a private network, any other address or name as not this machine,
  with the words that tongs cannot tell from a name whether it is on your network or hosted. `localhost` and loopback
  addresses get no line, no name is looked up, and `--json` never carries it. The line comes again after `/model` moves
  to another engine. `show.endpoint` set to `false` hides it.
- A request that is answered before any output with `429`, `529`, `502`, `503` or `504` is waited out and sent again, up
  to five times after 1, 2, 4, 8 and 16 seconds (each moved up to 20 % either way), or after the server's `Retry-After`
  (seconds or a date) when it is 60 seconds or less. A lost connection is retried the same way once the run has been
  answered; a stream that began is retried only as the next two lines say. The retried request is byte for byte the first, and a
  refused attempt writes nothing to the journal. Each wait is shown (`rate limited · retry 2 of 5 in 4s` in the chat's
  status row, one line on stderr in `tongs run`, a `retry` wait in `--json`, with `retries` and `retry_wait_ms` in its
  `result`); `--timeout` counts the waits, and Esc, Ctrl-C or a signal ends one at once. When the retries run out the
  run ends `rate_limited` or `engine_unavailable` (exit 75) with the server's own message; a `Retry-After` over 60
  seconds is not waited for, and the run says how long the server asked.
- A stream that fails in the middle with an overloaded-service `error` event (code 429, 502, 503, 504, 529 or 1305, type
  `rate_limit_error` or `overloaded_error`) is sent again under the same rule, and a tool never runs twice, since a call runs
  only from an answer the journal holds. The text the failed attempt streamed is dropped. A cut connection and any other
  error in a stream still end the run, and the line for it names what a person types to go on: `tongs run -c PROMPT`,
  `--session ID` or `tongs chat -c`.
- A stream that goes silent after it began is stopped and sent again: `--idle-timeout SECONDS` and the config key
  `idle_timeout` (300 s by default) bound the time between two pieces, the retries gone end the run `engine_unavailable`
  (exit 75), and the journal keeps what arrived as a `partial` that ended `stalled`. `tongs run PROMPT` reads the key;
  the chat, `-p` and `--script` use the default. A server that sends its response head and then nothing is still
  waited for, since it cannot be told from a cold prompt.
- A lost connection after a 503 or an unreadable 500 is waited for like any other, not ended as `connect`: any answer
  of the server, however it ended, shows it was there.
- The refusal line of a failed run prints the server's error text with every terminal control character made visible.
- Where the server declares it (`/props`), the context window is read from it.
- A server that has no model list (a hosted API with no `/v1/models`) is used for the model you name with
  `--model NAME`; with no model named it is refused (`http_404` or `not_openai`) with `--model NAME` as the next step.
  A server that did not answer is refused either way.
- A model that reasons and then ends its turn with `stop`, no text and no tool call is asked once more in the same turn,
  where the run used to end at once (`incomplete_answer`, exit 79, after a long wait for nothing). The empty answer is
  kept in the journal off the path (an `empty` entry that holds what arrived, what it cost and whether the run asked
  again) and in no request; the request that asks again is the path as it was with a context note after it (an `empty`
  note) that says the last answer held neither text nor a tool call. A second empty answer in the turn ends the run,
  and exit 79 says it was asked twice. An answer cut by `length`, or one with another finish reason, is not this case.
  The re-ask counts as a turn toward `--max-turns` and as a request in the speed figures. The chat draws one row, `tongs
  run` ends the outcome line of the empty turn with `empty:asked`, `empty:twice` or `empty:barred`, and `--json` says the
  same on `turn_ended` and adds the `noted` event. A journal that holds an `empty` entry or note is refused by name
  (`unknown_kind`) by an older tongs.
- `--reuse` and `--exclusive` state the server's reuse rule, which backs the floor and the verdict of each request
  (`met`, `missed`, `displaced`, `unknown`, `no_floor`, `not_reported`).
- Images: a `read` of a `png` or `jpeg` file is shown to an engine that takes images (`vision` in the config file, or the
  server's own declaration); for an engine that does not, it is refused by name (`cannot_see`). Other formats and larger
  files are refused by name.
- `reasoning` in an engine's entry says whether the model's reasoning text goes back to the server.
- A server that takes the connection and is still loading its model is named, not mistaken for a dead one: `loading`
  (503 `unavailable_error` "Loading model", which `llama-server` and `bloomery-serve` answer until the model is loaded),
  `busy` (503 `unavailable_error` with `Retry-After`) and `key_refused` (401 or 403) each have their own words and next
  step, in `tongs chat`, `tongs run` and `tongs doctor`. `tongs chat` shows one live line, `ADDRESS is loading the
  model · 48 s`, and opens when the server is ready; `tongs run` says it once on standard error and waits at most as long
  as the transport waits for a silent server, or `--timeout` seconds when that is shorter (exit 81 when it ends the
  wait). A busy or key-refusing server is not waited for. The wait is the start's alone, and none of it counts toward a
  request's first-token time; a 503 that comes back to a request is the retry policy's (five retries with back-off).

### Sessions

- Every session is a journal on disk, and the journal is the truth: any request can be rebuilt from it.
- A session belongs to the folder it was started in. `tongs chat -c` reopens the last one of this folder,
  `--session ID` reopens one in its own folder, and `--here` opens a session of another folder on purpose.
- Start a new session in place (`/new`) and branch from an earlier turn (`Ctrl-T`, `/tree`).
- Compaction: `/compact` summarizes old turns, it runs after `context_full`, and it runs by itself between turns when the
  engine's context window is known (`context` in the config file, else the server's `/props`; `compact_at`, 75 percent
  when the file says nothing). The unfinished last turn is kept whole, a refused tool loop with it, and a refusal names
  `/compact` only where it can succeed.
- `Esc` stops a run and your next message carries the text that had arrived, with a line saying you stopped it.
- A run's limit is 100 turns (`--max-turns`). The turn after the last one is one more request, told that it is the last;
  a tool call in it is refused (`turn_limit`, exit 79), so the run ends with the model's words, not with a cut.
- A new session's system text is a built-in text for the model (one for a session with tools, a shorter one for none),
  then `AGENTS.md` of the work folder, if there is one, under its own heading. Where the folder has no `AGENTS.md`, its
  `CLAUDE.md` is read instead, under a heading that names it, and the first screen of a chat (and of a new session
  `/new` makes) and the standard error of a run say that it is the `CLAUDE.md` that was read; where both are there,
  `AGENTS.md` is read and the screen names the `CLAUDE.md` as not read. A line in a `CLAUDE.md` that imports another
  file (`@path`) is not followed. An `AGENTS.md` that is refused is not answered with the `CLAUDE.md`, and
  `--no-project-file` reads neither. A new session in a folder with an `AGENTS.md` sends the bytes it sent before.
  `--system` or the `system` key of the config file (`default`, `none` or the path of a text file) chooses the text;
  `tongs config --system` prints it.
- `--language NAME` or the `language` key names the language the model answers in (`tongs chat`, `tongs run PROMPT`): one
  line of 1 to 40 characters, a bad one refused by name. A new session's system text says it in place of `Answer in the
  user's language.`, once, in the header; with none set no byte of a request moves.
  A language that is not sent is now said: `tongs run PROMPT` writes `language_ignored: …` once on standard error when the
  config file's `system` is `none` (the row `tongs config` already had) and when `--language` is given with `-c` or
  `--session`, which keeps the language the session was made with; `--quiet` keeps it to itself.
- The model is told, in notes the journal keeps, where the session works (the folder, the system, the shell when the
  session has a tool, the date in UTC, whether the folder is in a git repository), once, and whether a person is there
  to ask, when that changes. A journal that holds a note is not read by a tongs that does not know the `note` kind: it
  refuses it by name (`unknown_kind`) and asks for an upgrade.
- Memory across sessions, in plain text files you own: what a later session in a folder (or in every folder) should
  know, one line a note. A new session is told the lines once, in a `memory` note after the place note and before its
  first message, when a line exists; a note a session saves is seen from the next session on. A line is at most 400 bytes
  and a file 8 KiB, and a save over the bound is refused by name with the three oldest lines, never trimmed. `"memory":
  "off"` in the config file or `--no-memory` turns it off: no note, no tool, no file read or written.

### Messages in and out

- A session started with `--inbox FILE` reads one JSON line `{"from":"NAME","text":"…"}` per message from a plain
  append-only file, at the boundary before a request is built. Each message reaches the model once, as a `message` note
  that names the sender, and the journal records the file's offset, so `-c` and a reopened session neither lose a line
  nor deliver one twice. A run that would end looks once more and goes on when a message waits. A line that is not a
  message is refused by name (`inbox_line_not_a_message`, `inbox_line_too_long`) and skipped. The bounds are 16 KiB a
  line, 16 messages a turn and 64 bytes for the sender. `tongs send` writes a whole line in one `write`, so two senders
  appending at once lose nothing.
- A session started with `--outbox FILE` has the tool `tell`, which appends `{"at","session","turn","text"}` to the
  file: at most 4 KiB a line and 32 a run, no approval. Without the flag the tool, its system sentence and every request
  byte are the same as before. `--json` carries the same line as a `posted` event, and a received message as `received`.
- The journal has one new side entry, `inbox` (the file's path when it is attached, and each refused line), and one new
  note kind, `message`. Journal format v1 and the wire profile are unchanged: a session that uses neither flag writes
  and sends what it always did.

### Tools, approval and the sandbox

- A path whose first component is `~` (`~/www/index.html`) now means the home folder of the person who runs tongs (`$HOME`),
  for every file tool and for `shell`'s `cwd`: it was a folder named `~` inside the work folder, so a write meant for the
  home folder was not refused and made that folder. It is placed under the home folder and judged as any absolute path is
  (outside every granted folder it is `outside_work_folder`; the result and the approval card show the place it leads to).
  `~name` is refused as `other_home` (tongs does not expand another user's home), and a `~` path with no `HOME` set to an
  absolute path is `no_home`. A folder really named `~` is `./~`, and is shown that way. A library host gives the home
  folder with `Toolset::home`.
- A named pipe, socket or device in the work folder no longer stops a file tool: files are opened without waiting and
  checked for what they are. `grep` counts such files in its footer (`N special files`), `list` names the kind, and
  `read`, `edit`, `write` and `@file` refuse one by name (`special_file`).
- `tongs run PROMPT` prints the whole answer when it was cut at the output limit and continued: the pieces joined in
  order, on standard output and in `--json`'s `result`.
- The stream idle limit counts anything the connection sends after the first delta (keep-alive comments, empty deltas,
  usage chunks), and the `--timeout` stop is a monotonic instant, so a laptop's sleep or a clock step does not end a run
  as timed out.
- `grep` says how many files it could not open or read (`N files that could not be read`) in its footer; they used to
  leave the result without a word.
- An inbox file attached again is read on from where the session left it; its lines were delivered a second time.
- A run with a time limit tells the model: `tongs run PROMPT --timeout N` says the limit in the run's first note and,
  once, when a quarter of it is left (a `deadline` note). A run without a limit says nothing.
- The `shell` tool's description states its limits (120 s when no `timeout_s` is given, never more than 600 s), and a
  call the timeout ended says which limit it was and to split the job.
- A model can look at the page it made (experimental in 0.1.0: its default may change): the `page` tool opens a work-folder file or a `localhost` address in a Chrome,
  Chromium, Edge or Brave found on the machine (`browser` in the config file or `$TONGS_BROWSER` names one), headless
  and bounded (30 s for the browser to answer, 20 s for the look after it), and reports uncaught errors and console
  errors with `file:line:column`, failed requests, a blank screen, WebGL drawn in software, the frames drawn in the 4 s
  after load, the title and the length of the visible text, and the screenshot as an image when the engine takes images.
  With no browser it says where it looked. The browser gets a fresh profile each time; on Linux it runs under the
  session's sandbox narrowed to that profile, and a page's `file://` requests outside the work folder are refused
  (`SECURITY.md`).
- tongs checks a page itself before a turn ends (experimental in 0.1.0: its default may change): a page the session wrote or edited since the last look is opened
  before the end is accepted. A clean page gives a `checked:` line; findings go back to the model at most twice in your
  turn, then the turn ends with `failing:` lines; with no browser, the check off (`page_check`, `--no-page-check`) or a
  mode that would ask, it says `not checked:` and why. `--json` and `--events` carry a `checked` event, and the `result`
  a `check` key. After the pages, the check names each file whose last syntax check after a write or edit left
  findings open.
- A page that loaded with no error and whose screenshot did not come in time (a heavy page in a browser that draws in
  software) is no longer called failing. The look reports it as `slow: no frame reached the screen in 8.0 s` beside the
  frames it did see, and the check before a turn ends accepts the turn instead of handing it back for something the model
  cannot fix. An error, a failed request, a page that did not finish loading, a crash or a blank screen still fail it.
- A look costs a half to a third of the CPU time it did (the `page` tool is experimental in 0.1.0). A browser with no GPU draws
  WebGL in software, in its GPU process, with one spinning worker for each CPU it can see, so a look on a 20-CPU
  machine took 50 to 190 CPU-s. On Linux the browser is now started on 4 of the process's fastest cores (one thread of
  each; a hold the system refuses is said in the report as `cpus: not held: …`), the picture is asked for up to 2 s
  before the 4 s window ends, and the title and text are asked for while it is on its way. The window, the findings and
  the 1280×800 viewport are unchanged. Measured on one 20-CPU machine shared with other jobs, software rendering, three
  saved Three.js pages, 3 looks each, the same `tongs run` before → after, the CPU time of the whole browser tree
  (median): 49.6 → 17.6 CPU-s (−65 % [d]) and 6.3 → 4.9 s with 5 → 4 frames; 60.3 → 19.3 CPU-s (−68 % [d]) and 7.8 →
  5.3 s with 3 → 3 frames; 122.1 → 57.7 CPU-s (−53 % [d]) and 13.4 → 12.6 s, on the heaviest page, whose picture is at the
  edge of its 8 s wait and came in 1 look of 3 before and 0 of 3 after. Memory is the browser's own (about 880 MB of
  summed RSS, 360 MB of PSS) and did not change by more than 4 %. No look had a finding, and the verdict line was `clean`
  in every one.
- The `page` tool's browser can draw on the graphics card, as an opt-in (the `page` tool is experimental in 0.1.0). The
  default is unchanged: the browser draws in software, with the 4-core hold above, and is given no device node. The new
  config key `browser_gpu` set to `on` (or `TONGS_BROWSER_GPU=on`; the environment wins; `tongs config` shows it with its
  source) makes the first look of a run, on Linux, ask the browser for the card (`--use-angle=gl-egl`) and, under the
  sandbox, lets it open the graphics device nodes found in `/dev` at that moment (`/dev/dri/*`, `/dev/nvidia*`), each as
  one file for writing and truncating, with no folder and nothing that creates, removes or renames a file (`SECURITY.md`,
  `docs/permissions.md`, "The page tool's browser and the graphics card", say what that opens: the driver's interface to
  page-supplied shaders). The renderer string the look already reads says what drew; where it names a software
  rasteriser, no node was found, or the browser does not answer with the request, crashes with it or has no WebGL with
  it, the look is run in software with the hold, once, and the run does not ask again (the report says `graphics: the
  graphics card was asked for and …`, so it is never silent). The `frames:` line and the one-line summary of a look
  drawn in software now say that the count is this machine's speed, not the page's speed on a person's card. Measured on
  one 20-CPU aarch64 machine with an NVIDIA GPU shared with other jobs, the heaviest of three saved Three.js pages, 12
  looks per arm interleaved, the same `tongs run` with the default sandbox, the CPU time of the whole browser tree
  (median, range), the frames in the 4 s window, and the looks whose picture reached the screen within its 8 s wait:
  before this release's changes (software, no hold) 178.6 CPU-s (170.4 to 193.4), 13.0 s, 1 frame, 4 of 12; `browser_gpu`
  `off` (the default now: software with the hold) 58.0 CPU-s (44.2 to 58.3), 12.6 s, 1 frame, 3 of 12; `on` 3.0 CPU-s
  (2.8 to 3.1), 5.1 s, 242 frames (241 to 242), 12 of 12. Summed RSS 854 → 907 MB (PSS 425 → 474 MB) for `off` →
  `on`. The verdict was `clean` and no look had an error in any arm. `--use-angle=vulkan` drew on the card too and was
  not chosen: Three.js reported `Shader Error 1282 - VALIDATE_STATUS false` on every look with it. Measured on Linux
  only; macOS and Windows are not asked and their look is unchanged.
- The stop check is general (experimental in 0.1.0: its default may change): beside the pages, a check of the config file's new `stop_checks` runs the project's own
  command (a build, a type check, a test) before a turn ends. A row is `{name, command, when, timeout}`: the command runs
  with `sh -c` when a file its `when` glob names was written, edited or moved since the last check, in the sandbox and
  under the permission of a `shell` call (mode `all` or an allow rule; a row no rule allows is not run in `ask` or `edits`
  and is said as `not checked` once), for 120 s by default and 600 s at most. Any exit but 0, a signal or the timeout is a
  finding and goes back to the model with the end of the output (8 KiB); the pages and the checks share the two returns of
  a turn. `tongs config` lists the checks. A check is also due after any `shell` command or MCP call of the model's
  ran, whatever its glob: the person named these commands, so one run a working turn is what they asked for, and after
  a shell call every named check runs.
- `tongs config` says which browser the `page` tool would open pages in: `browser_found` (the program, `-` when none) and
  `browser_found_source` (`$TONGS_BROWSER`, `browser`, the name on `PATH`, the bundle in Applications, or `not found:
  looked for …` with the names tried). It looks at the file system and starts no process.
- A browser's profile is made where its socket fits: in your temp folder, or in `/tmp` where that is too deep (a macOS
  temp folder is), as a fresh folder of mode 0700 with a random name. A browser that ends at start or during a look ends
  the look at once with what it wrote, and one whose own sandbox cannot start on the machine (AppArmor's user namespace
  rule on Ubuntu 23.10 and later) is named, `browser_no_sandbox`, with the fix, whether it ended or was still ending
  when its time ran out; tongs does not turn that sandbox off. A slow start does not shorten the look, and a process the
  browser left behind holding its error pipe does not hold the result.
- The system text says that only running the real thing is a check (a stand-in or a syntax check never reports "no
  errors"), that what cannot run is said not checked, and that a note starting "Context from tongs" is tongs reporting.
  It also says how to read the `note: check` block after a write or edit: the program adds it, the place it names is
  fixed first, `passed` means a parser accepted the file and is not a run, and `same findings remain since N edits`
  means the last edits did not touch that defect. A line that thinking may be cut off without warning was added.

- A command of the model can no longer read tongs's own environment, the `--key-env` key and the variables of your shell
  among it, through the system (`/proc/$PPID/environ`, `ps eww`): tongs starts itself again at once in place with a small
  environment, keeps the rest in memory, and on Linux stops being dumpable. A `!` line and your editor still get your whole
  environment. The environment crosses in an anonymous memory file (Linux) or socket (macOS), whole, never on disk and with no
  size limit a real environment reaches; one the system cannot take is refused by name (`launch_environment_too_large`).
  `SECURITY.md` says what it does not hold.
- A folder of the work folder swapped for a link while a call runs can no longer take a file tool outside it. The path is
  still checked first, as a friendly refusal, but the tools now open it through a descriptor of the granted folder with no
  link followed, `write`, `edit` and `move` create, write, rename and sync through the same descriptors, and a link found
  where the check saw a folder is refused (`path_changed`). A link inside the folder that leads inside it keeps working;
  `--add-dir PATH:ro` keeps its meaning. A `.gitignore` that is a link is no longer read, as `git` does not read it.
  `SECURITY.md` says what this does not hold (a hard link, a mount point, the folder above the work folder).
- What a `tongs run` or `tongs run -p` answer holds is written out when standard output is a terminal: a control character
  the model put in its text (an escape sequence that moves the cursor, sets the title or writes the clipboard) is shown
  as `\u{1b}` and does not act; a pipe or a file gets the bytes as the model wrote them. The lines of `tongs run --json` on
  a terminal write out DEL, the C1 controls and the bidirectional overrides as `\u` escapes, which still parse as the same
  strings. The file an approval card previews is opened through the granted folder like the file tools' own.
- The lines of `tongs run --events` on standard error (`tongs run -p`, `tongs run --script`) write out DEL, the C1 controls
  and the bidirectional overrides as `\u` escapes on every stream, not only on a terminal: a log of them captured to a file
  and shown in a terminal no longer acts on what the model, a tool or the server wrote in an event, and a script that
  parses the lines reads the same text as before.
- The tools `read`, `list`, `grep`, `write`, `edit`, `move` and `shell`, limited to the work folder by a path check.
  `list` and `grep` leave out what a `.gitignore` hides and say how many names they hid. A
  `write` or an `edit` puts the new file in place by renaming a temporary file over the old one and then syncs the
  folder that holds it (and, for a folder the write made, the folder above it), so a power loss does not leave the old
  file or no file where the call said it was done; a folder that cannot be synced is an error naming the step, and the
  file is already replaced. A rename keeps neither a hard link to the old file nor its owner, group, extended
  attributes or ACLs (`docs/design.md`, section 3.3, says what a crash can lose, entry kind by entry kind).
- Four permission modes: `ask` (the default: a write, a move and a command ask before they run; reading inside the work
  folder does not), `edits` (file writes and moves inside the work folder run), `plan` (nothing that changes anything
  runs) and `all` (nothing asks; the chat needs `--allow-all`). Shift-Tab and `/mode` switch it, and the journal records
  it. A write or a move into `.git`, the config file or the state directory asks in every mode but `all`.
- `allow` and `deny` rules in the config file (`permissions`), by tool name, `mcp__SERVER__*` or `shell(program args *)`.
  `docs/permissions.md` has the grammar and the order.
- A command the model runs with `shell` is held by the operating system to writing in the work folder and a temp folder
  (Landlock on Linux, `sandbox-exec` on macOS), in the chat and in `tongs run PROMPT`. `--sandbox` or `sandbox` in the
  config file turns it off, and `work-folder` asked for by name ends a run with exit 78 where this machine cannot
  enforce it. Reads, the network, MCP servers and your own `!` lines are not confined. The macOS sandbox rests on
  `sandbox-exec`, which Apple's manual page marks deprecated: where it is missing, the sandbox is reported as
  unavailable by name and the rule above applies (`docs/permissions.md`).
- MCP servers over stdio, listed under `mcpServers` in the config file and started with the chat or the run, each call
  approved unless a mode or a rule decides it first. Streamable HTTP, OAuth, resources, prompts and sampling are not
  supported (`docs/mcp.md`). A server that does not leave when its input is closed is given two seconds, then its
  process group is ended, and every wait of a shutdown is bounded.
- `remember` and `forget`, when memory is on: the model saves one line a later session will need, or removes one by its
  exact text. Both ask as a file edit does (`edits` and `all` let them through, `plan` refuses them), with no "always".

### Build and release

- `tongs --version` prints `tongs 0.1.0 (<commit> <target>)` for a build that knows its commit, else `tongs 0.1.0`.
- Release archives for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (glibc 2.28 or newer),
  `aarch64-apple-darwin` and `x86_64-apple-darwin`, each with `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES`, and a
  `SHA256SUMS` file; `THIRD-PARTY-LICENSES` is also a file of the release. The `tongs` binary in a macOS archive is
  Developer ID signed with the hardened runtime and notarized before it is archived (the notarization ticket cannot be
  stapled to a bare binary, so it is checked online the first time a downloaded copy is opened); the Linux binaries are
  not signed. Each archive and `SHA256SUMS` carry a signed build-provenance attestation, made over the archives as
  released (`gh attestation verify`, `docs/install.md`). There is no Windows build: the `shell` tool and MCP servers are
  not supported there.
- `install.sh` installs the archive of the machine into one folder (`$TONGS_INSTALL_DIR`, default `~/.local/bin`) after
  checking it against `SHA256SUMS`. It uses no `sudo`, edits no shell startup file, prints how to remove what it
  installed, and refuses musl, a glibc older than 2.28, Windows and other CPUs by name. A Homebrew formula in the tap
  `midagedev/homebrew-tap` installs the same archives (`brew install midagedev/tap/tongs`); `tools/release/formula.sh`
  writes it from a release's `SHA256SUMS`. `docs/install.md` has the four ways to install; `docs/releasing.md` is the
  maintainer's checklist.
- The release profile is fat LTO, one codegen unit, stripped symbols and overflow checks on; a panic still unwinds, so the
  terminal is given back and MCP server process groups are ended. The cold dependencies are built for size (`docs/size.md`).
- The release scripts (`tools/release/plan.sh`, `package.sh`) refuse the version `0.0.0` of an unreleased tree by name,
  so an archive's binary cannot print it; the workspace version in `Cargo.toml` is the one source of what `tongs
  --version` prints.
- The crates are not published to crates.io.

### Files on disk

- A new session directory is readable by its owner alone (mode 0700), and its `journal.jsonl` and lock file are 0600. So
  are the state directory and its `sessions/` directory when tongs makes them. A directory or file that already exists
  keeps its mode: sessions made by a build before this one stay as they were, and `chmod -R go-rwx` on the state
  directory closes them.
- The notes files (`memory/user.md` and `memory/projects/KEY.md` under the state directory) are written under a
  temporary name in the same folder, synced and renamed over the file, so a reader sees the file before or after a save.
  They are readable by their owner alone (directories 0700, files 0600) and are changed by the model's tools and your
  editor (`tongs memory --edit`); a command the model runs cannot write them while the sandbox holds it to the work
  folder and a temp folder.
