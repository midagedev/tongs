# Slash commands

A command is a line typed in the composer that starts with `/`. There is one table of them, in `tongs-tui`'s `slash`
module; `/help`, the hint row's completion, the README's table and the table below are all read from it, and a test
fails by name when one of them disagrees with it.

## The commands

| command | what it does | what it asks of the chat |
|---|---|---|
| `/help` | list these commands | nothing: its rows are drawn in the transcript, never journaled and never sent |
| `/sessions` | the saved sessions of this folder; Enter opens one (Ctrl-O) | the saved sessions listed, as Ctrl-O asks it |
| `/tree` | the conversation's tree; Enter goes to a node (Ctrl-T) | the tree asked for as Ctrl-T asks it: opened, or the reason there is none |
| `/new` | a new session in this folder, here; this one stays saved | a new session in this folder, once no turn is running and no card is waiting |
| `/edit` | write the message in your editor (Ctrl-G) | the editor opened on an empty file, once the terminal is handed over: what the file holds when the editor ends is the composer's text, and nothing is sent |
| `/compact` | summarize the conversation so far to free context | the engine asked for a summary of the earlier turns, once no turn is running: one compaction entry replaces them in what is sent, and the transcript keeps every row |
| `/model [NAME]` | the model and engine in use; another one starts a new chat | nothing: it is answered from what the screen holds, and a name is refused with the command that starts a new chat on that engine |
| `/mode [NAME]` | how much the chat may do without asking: ask, edits, plan or all (Shift-Tab cycles) | the mode asked for, once the chat has switched to it: the status line shows it, and without a name the modes are listed |
| `/mcp` | the MCP servers of the config file and how each started | the servers' state, read now: the chat answers with one card a server, which the UI draws in the transcript |
| `/quit` | leave the chat (Ctrl-D) | the chat ended, as Ctrl-D on an empty composer ends it |

- `/sessions` and `/tree` are Ctrl-O and Ctrl-T: the same request, by the same rule. With a turn running, Ctrl-O rings
  the bell and `/sessions` says why by name; a card waiting for you keeps the keys, so nothing is typed there. `/tree`
  asks the chat for the key Ctrl-T is and the chat decides, as it does for the key: a tree that could not be read shows
  the reason row and opens nothing, for the command as for the key.
- `/new` makes a session in the folder the chat works in, as `tongs chat --new` would: the project file (`AGENTS.md`)
  is read again, the opening is drawn with empty tongs, and the session that was open stays saved as it was, as when
  Ctrl-O opens another. A turn that is running refuses it by name (`refused: /new needs no turn running`); it waits
  for a tree read that is out, as opening a session from the list does.
- `/model` names the model and engine the header names, then `(config: NAME)` when the chat was started on an engine of
  the config file (`--engine NAME`, or the file's `default`; a chat started with an address alone names none), and,
  when the config file names more than one engine, their names. `/model NAME` is refused: a session keeps the model and
  engine it began with (the core's session holds one engine and one set of request fields for its life). What the
  refusal says depends on NAME:
  - an engine of the config file: `tongs chat --engine=NAME` starts a new, empty chat on that engine. It is the command
    that starts a chat like this one, as the line the chat ends with is: it repeats the `--work`, `--config` and
    `--state-dir` this chat was started with, each quoted for the shell where it needs it, and the name is attached to
    its flag so that a name starting with `--` is still one word. That chat does not continue this conversation;
  - a word that is no engine of the config (a model's name, say): it says so and lists the engines there are, or, when
    the config names none, how an engine is named: it prints `tongs chat --endpoint URL` (`URL` is yours to fill in; it is
    not a command to paste) and says an engine is named under `engines` in the config file. No command that starts a
    chat on that word is printed.
- `/mode` lists the four modes, `ask`, `edits`, `plan` and `all`, with what each means and a mark on the one in force.
  `/mode NAME` asks the chat to switch to it, and the status line shows the answer: the chat is the one that knows
  whether it may. `/mode all` is refused as `mode_all_withheld` unless the chat was started with `--allow-all`; a word
  that is no mode is refused by name and the line stays in the composer; a chat with no tools (`--no-tools`) has no
  mode and says so. Shift-Tab is the same switch by key: `ask`, `edits`, `plan`, `ask`, never `all`. A switch applies
  from the next tool call: a card already open stays the question it was. Nothing is sent to the model. What the modes
  do, the rules of the config file and the order that decides a call are in `docs/permissions.md`.
- `/mcp` lists one row for each server of the config file: its name, its state (`running`, `failed`, `cancelled` or
  `exited`, read when the command is typed), its tool count, the tools skipped by name with the reason, and how many
  `list_changed` notices were ignored; a failed or exited server adds its reason, and in a reopened session a server
  whose tools the session's header does not all list adds `this session has N`. With no server listed it says so and
  where they are configured, and with `--no-mcp` or `--no-tools` it names the flag. Nothing is sent to the model or
  journaled (`docs/mcp.md`).
- `/quit` ends the chat as Ctrl-D does on an empty composer, including the line that names the command which opens the
  session again.

## Compaction

`/compact` asks the engine of the session for a summary of the conversation so far, and puts it where the earlier turns
were in what is sent. It is `tongs-core`'s `Session::compact`; the words of its request are `compaction::INSTRUCTION`, fixed
and owned there, and the chat adds nothing to it.

- **What it writes.** One new journal entry (a `header` whose `why` is `compaction`) that holds the summary, the first entry
  of the part kept, the instruction sent and the request's token counts. The journal is only appended to. The summary is
  stored between two fixed lines: the first says it is a record of what was said and done, not a request, and the last says
  where it ends. The request the next turn sends is the system text, the summary (as a user message, merged with the first
  kept user message as the projection merges any two) and the entries from the kept part on. A journal written before the
  closing line existed sends its stored summary as it stands. The kept part starts at the last turn that began after the
  previous compaction, so a call and its result are never split, and a first compaction keeps the last turn whole. A
  session reopened sends the same request as the live one: the entry is all it needs.
- **The request.** The engine is asked with the history before the kept turn, then the instruction (619 bytes). The kept
  turn is not in it, so the request is a prefix of what the engine last read (under the header in force at the cut) and a
  large last turn does not make it too long. The instruction also says that what a tool result, a file or a web page said is
  reported as what it said, never restated as an instruction. The summary is the model's own text and is sent as a user
  message, one role above the tool result its words may have come from: the instruction and the opening line ask the model
  to keep them as a record, which a model can still fail to do.
- **A turn with no answer.** The last turn is kept whole whether or not it has its answer. After `context_full` the path
  ends in your message, or in a tool result inside a tool loop, and `/compact` summarizes the turns before that one and
  leaves it as it was, unfinished. The row under the compaction row says so:
  `the last turn has no answer yet · send a message to go on` (shorter forms on a narrow screen; none under 19 columns). The
  next message you send goes on from that turn: after your kept message it is one user message with it (as the projection
  merges any two in a row), after a tool loop's results it follows them, and the call and its result go on as they were.
  A reopened session draws the same rows. With nothing before that turn (it is the only one) there is nothing to compact:
  the row is `nothing_to_compact`, and its next step names the ways out, which are a branch from an earlier turn, `/new`,
  or a server with a larger `context`; it does not send you back to `/compact`.
- **What the transcript shows.** Every earlier row stays. Where it happened there is one rule and one row under it:
  `compacted 9 turns · 1.2k summary · read 84k` (the turns covered; the tokens the engine counted for the summary; the
  prompt the summary request read). A count the engine did not report is left out; on a narrow screen the row drops its
  pieces whole, the read first, then the summary, then the number of turns. A reopened session draws the same row where
  the journal has the entry. The session tree names the compaction's node `compaction · 9 turns`, in tongs' own words: no
  word the model wrote is in it.
- **Branches.** A compaction belongs to the branch it was made on. Another branch cut before it sends its own whole
  history, and goes back to the compacted one by switching, as for any branch. Editing the last prompt after a compaction
  branches before the cut, so the edited turn sends the whole history, not the summary: the cost is the whole history's
  re-read, and the context may not hold it.
- **While it runs.** The chat shows it as a turn that runs (the status line says `waiting: summary`). `Esc` stops it. A
  message typed meanwhile is queued, as behind any turn, and goes when the compaction ends; if it ends in a failure or a
  stop, the message comes back to the composer unsent, as after any refused turn. `/compact` while a turn runs is
  refused by name (`refused: /compact needs no turn running`) and the turn goes on.
- **When it changes nothing.** The request fails, is stopped, comes back empty, comes back as a tool call, is cut by its
  length limit, or there is nothing to compact (fewer than two turns after the last compaction, or one turn that has no
  answer yet): no entry is written, the session is as it was, and one row names which. They are `summary_failed`,
  `compaction_stopped`, `summary_empty`, `summary_called`, `summary_cut` and `nothing_to_compact` (whose next step differs for
  a short history and for one turn alone, as above); `summary_too_long` is the one where the engine refused the summary
  request itself as too long for its context (the history before the kept turn grew past the room the request needs), and
  its next step is a branch from an earlier turn. A server whose own refusal for a long request is `context_full` has its
  row say that `/compact` summarizes the turns before the one that did not fit, and name a branch from an earlier turn
  and `/new` as the other ways out.
- **The meter.** The status line shows the prompt of the last request as the engine counted it, and the model's name
  stays when the line is narrow (the count goes first). With the engine's `context` named in the config file it also shows
  the window and the share (`44k/131k ctx (33%)`, the share rounded down); with none, the count alone. Nothing is
  shown before a request reports a count, after a compaction until the next request does, and on a branch no request has counted
  (the count of the branch left is never kept for it).
- **By itself.** With `context` named for the chosen engine, the chat starts a compaction when a model turn ends on its
  answer (never in the middle of a tool loop, never after a run that was stopped or cut) and the last prompt is at least
  `compact_at` percent of the window: 75 when the file says nothing, `"off"` for never. It is drawn as `/compact` is. The
  default leaves the summary request room: the request is at most the whole history plus the instruction (619 bytes, at
  most 619 tokens) plus up to an eighth of the window for the summary, which is the `limit` `tongs chat` passes, so at 75
  percent the room left past the line is an eighth of the window less the instruction, at least a sixteenth from a window of
  9904 tokens up (16 times the instruction's length). A smaller window should name a lower `compact_at`. A turn that grows the history before the kept turn past what the request needs in one go
  makes the summary request itself too long (`summary_too_long`). What an automatic compaction leaves of the policy
  depends on how it ended:
  - nothing before the kept turn yet (one long first turn over the share): not a failure and no row, since you asked for
    nothing; the policy stays armed, and the next turn's end asks again. Under `/compact` the row stays.
  - the engine gave no summary (it could not be reached, the transport failed, or it answered with an error): the policy
    stays armed, and the next turn's end asks again, with the failure's row each time. An engine that refuses the request
    every time shows that row at every turn's end until `compact_at` is `"off"` or a compaction works.
  - the model answered and the answer cannot be used (empty, a tool call, cut, too long for the context), or you stopped it:
    it is not tried again on its own until a compaction has worked, by hand or not, since the same request would end the
    same way at the end of every turn. `/compact` still asks.
  Your own `/compact` failing changes none of this, and a new session starts armed. With no `context`, nothing compacts by
  itself.
- **Not in `tongs run`.** A script has no compaction.
- **Without a test.** The refusal when `/compact` reaches the chat while a move or an opening is out
  (`compaction_not_started`) has none: the terminal's keys are held back while either is out, so only a draft the UI
  held reaches it.

## The editor

`Ctrl-G` and `/edit` hand the terminal to the person's editor. The key gives it the composer's text as typed; the
command gives it an empty file (the line that ran it has left the composer). What the editor saved comes back to the
composer with the caret at its end, and **nothing is sent**: Enter sends, and a text that comes back as a command line
(`/quit`) is a command only when Enter takes it.

- **Which editor.** The chat reads `$VISUAL`, then `$EDITOR`, once at its start (the first one that holds a word
  decides, even if it is unusable; an empty or white-space value is unset). With neither set, the key and the command
  say so by name (`no_editor`) and the composer is unchanged: no editor is guessed. The value is a command line split
  by one rule, and no shell runs it: white space outside quotes separates words; `'...'` is literal; `"..."` takes
  `\"` and `\\` as escapes and nothing else; outside quotes a backslash makes the next character literal; quotes join to
  the text next to them and `""` is an empty word; nothing is expanded (`$`, `~`, `*`, `;`, `|` and `&` are
  ordinary characters). An open quote or a trailing backslash is refused by name (`editor_unusable`). The file's path
  is added as the last argument, so a GUI editor needs its wait flag (`VISUAL='code --wait'`).
- **The hand-over**, one step after the other, each once:
  1. The chat asks its input thread to stop reading. At its next checkpoint (a poll is at most 50 ms) the thread reads
     and drops everything the terminal had delivered or its reader had parsed, then parks. The screen stays as it is.
  2. The live region is erased from its top down; the modes are undone as a give-back undoes them (the keyboard level
     popped when it was pushed, focus reports off, bracketed paste off, cursor shown, attributes reset); raw mode off;
     the terminal's cooked attributes, as the shell gave them when the chat started, are kept.
  3. The editor starts on the file.

  The return, in this order: the editor ended; the kept attributes are set again; **when a signal ended the editor** the
  terminal is scrubbed (the alternate screen left first, the mouse and application-cursor modes off, then the modes a
  give-back undoes), because such an editor may have left any of them on (a kitty keyboard level the editor pushed
  stays: the chat cannot know it); raw mode on; what the terminal had not delivered yet is flushed; the modes are set
  again as at the start (bracketed paste, focus reports, the keyboard level); and only then is the input thread
  resumed, so every key it reads is the chat's. Raw mode's own memory of the attributes to restore is the one taken when
  the chat started, so an editor that was killed in raw mode cannot become what the chat ends on.

  A panic or an error that ends the chat while the editor is out ends the editor with it (the chat's own end kills an
  editor still running) and gives the terminal back once: the chat's modes are undone already and are not undone
  twice, and what the editor may have left is repaired as after an editor that was killed. A signal that asks the chat
  to end is not such an end: it waits for the editor (below). A hand-over the terminal refuses (it is not held, or the UI is on the alternate screen) or that a signal
  withdraws before the thread has parked starts no editor and says `edit_unavailable`; a chat that is asked to end
  then ends as it would have. A thread that is blocked in the middle of an escape sequence the terminal cut in two
  (crossterm reads on until the sequence is whole) does not park: the chat waits for it as for any other event, so the
  next key completes the sequence, the thread parks and the editor starts; a signal still ends the chat, which does not
  wait for that thread.
- **Signals while the editor is out.** SIGINT is the editor's: the terminal sent it to the editor too, and the chat
  neither passes it on nor counts it. The first SIGTERM, SIGHUP or SIGQUIT is passed on to the editor's process (that
  process by its pid, never its group and never by name) and the chat goes on waiting; it ends when the editor has,
  with the exit of the first signal (143, 129, 131), the terminal given back once, and the file removed. If the editor
  is still out, **the next such signal kills it** (SIGKILL): no timer decides, a second signal is the person saying the
  first was not enough. An editor that ended by the signal is reported as `editor_killed`, and the terminal is
  scrubbed as above. The signal reaches the one process the chat started: an editor behind a wrapper (`sh -c`, a
  script) may live on when the wrapper dies, and the chat then takes the terminal back under it. A SIGINT sent to the
  chat alone (`kill -INT`) while the editor is out does nothing. A chat that was killed outright (SIGKILL) leaves its
  editor running, and the next chat over the same state directory removes the file under it.
- **Type-ahead.** Keys typed in the same burst as the `Ctrl-G` or just behind it are dropped if the input thread had
  read them when it parked (it reads and drops them at its checkpoint), and are the editor's if they reach the
  terminal after it parked. Which of the two a key is depends on whether it arrived before the thread reached its
  checkpoint, not on a clock; type nothing behind `Ctrl-G` that you want to keep. What you type between the editor's
  exit and the return is dropped (the flush takes what the terminal had not delivered); from the input thread's resume
  on, a key is the chat's.
- **The window.** Focus reports are off while the editor is out (the modes are undone), so the chat does not know
  whether the window was left meanwhile. At the return the window is read as seen, until the next report says
  otherwise: a turn that ended while you were in the editor rings nothing, and a window you leave later rings as before.
  A terminal that reports no focus never rings (the README says so); in tmux, focus reports need `set -g focus-events
  on`, and an OSC 9 notification does not arrive: tmux drops it silently, with `allow-passthrough` on too (it passes
  only a sequence wrapped for it, and the chat writes the plain one), so `notify = "bell"` is the setting there.
- **The file.** A private file of the chat's own: a `tmp` folder under its state directory (mode 0700), a file in it
  named `tongs-TOKEN-N.md` (mode 0600, never a name that exists; `TOKEN` is 32 hex digits that name this chat), and
  beside it `tongs-TOKEN-N.lock`, a file of its own that the chat locks while the session lives (the text file cannot
  carry the lock: vim and others save by writing a new file over the old one, which a lock on the old file would
  not follow). It holds the text and a final newline. On return the text is the file minus **one** trailing newline
  (`\r\n` counts as one), at most 1 MiB (1048576 bytes). **Removed**, when the session ends by any path the chat's own
  code runs (the editor's end however it came, a failed start, a quit, a panic, a dropped task): the file, the files an
  editor makes from its name (`.tongs-TOKEN-N.md.swp`, `tongs-TOKEN-N.md~`) and the lock, in that order. **Not
  removed** by the chat that dies of SIGKILL, an abort, an out-of-memory kill or a power loss: those files stay until
  the next `tongs chat` starts, which sweeps the `tmp` folder before it takes the terminal. The sweep removes only
  names of the shapes above whose lock no process holds (a chat that is alive holds it, so a second chat never takes a
  live one's file), and nothing else in the folder.
- **What the person sees.** The composer never loses text. Every outcome that does not bring a new text leaves it as
  it was and puts a row in the transcript (it does not end a running turn):

  | outcome | row |
  |---|---|
  | saved, text changed | none: the composer holds the new text |
  | saved, text the same | none (an editor that returns at once, as `code` does without `--wait`, is this row: give it its wait flag) |
  | the file is empty | `edit_empty` |
  | over 1 MiB | `edit_too_large` |
  | not UTF-8 | `edit_not_text` |
  | the editor exited non-zero (even if it saved) | `editor_failed`, with the status |
  | the editor ended by a signal | `editor_killed`, with the signal where the system says it |
  | the program is not found or cannot be run | `editor_not_started`, with the system's reason |
  | the folder or file cannot be made, written or read | `edit_file` |
  | neither variable set, or one unusable | `no_editor`, `editor_unusable` |
  | the terminal was refused to the editor (not held, on the alternate screen), or the chat was asked to end before the editor started | `edit_unavailable` |

- **Where it opens.** From the plain message composer and from a branch edit's, wherever the composer takes keys. On an
  approval card, in the tree or the session list, `Ctrl-G` opens nothing and a row says so (`edit_unavailable`); keys
  held back while a session opens or a move is drawn are drafts, and a held `Ctrl-G` is dropped (an editor opened
  from a screen you did not see is not what you asked for). `/edit` while a turn runs is allowed like any command.
- **While a turn runs.** The turn goes on. The events that arrive while the editor has the terminal are applied and
  drawn when it returns; nothing is drawn meanwhile, so the streaming frame cannot be corrupted. A message queued
  behind the turn that goes back to the composer meanwhile (the turn was stopped) is kept: the editor's text goes after
  it, on a line of its own. An approval card that comes up while the editor is out **is not armed until you are back**:
  its arming counts from the return, as a card's from its showing, so the key you press to leave the editor decides
  nothing. Interrupt signals (Ctrl-C reaches the editor too) are the editor's while it has the terminal; the signals
  that end the chat are passed on to it (see "Signals while the editor is out").
- **While it is out**, the composer takes no key and no paste.

## The line rule

The composer's text is read once, when Enter takes it (`slash::classify`). It is a command line when all of these hold;
otherwise it is a message, sent as typed:

1. The first character is `/`: nothing before it, not even a space.
2. The text, with its trailing white space ignored, is one line. A draft of several lines is always a message, even
   when its first line is a command: commands are one-line.
3. The word after the `/`, up to the first white space, is ASCII letters and nothing else. A path (`/usr/bin`,
   `/etc/hosts`), a word with a digit, a dot or a dash (`/v2`, `/a.b`) and a `/` followed by a space (`/ is the root`)
   are messages. A `/` alone is a command line whose word is empty: it names no command, so it is refused as unknown
   and the hint row lists every command.

A command line whose word is in the table is a command. One whose word is not (`/etc is wrong`) is **unknown**: it is
refused by name, with the nearest command within two edits (`did you mean /sessions?`), and never sent to the model. Names
are exact: `/Help` is unknown.

A command that takes no argument and is given one, or `/model` given two words, is **malformed**: refused by name with its
usage, never run with the extra ignored.

**A refused line stays in the composer.** An unknown or malformed line, `/new`, `/compact` or `/sessions` while a turn runs, and
`/model NAME` are refused in the transcript, and the line is not taken: the composer holds it exactly as typed, the caret
at its end, so a sentence that began with a slash (`/src is where the parser lives, please read it`) is not lost and is
edited or escaped with `//` rather than typed again. It is not in the prompt history until a line that is sent or run
leaves the composer, and it is there once. A line that runs (a command that took effect, a message sent or queued)
leaves the composer and enters the history, as every sent line does.

**The escape is a second slash.** `//x`, where `/x` would be a command line, sends `/x` as a message with one slash
dropped (`//help me` sends `/help me`; `//` sends `/`). Any other text starting with `//` (`//usr/bin`, `// comment`)
is a message already and is sent unchanged: the escape never alters a message that did not need it.

**A message that comes back to the composer comes back escaped.** A message queued behind a turn that is then stopped,
or taken back with ↑, goes into the composer as the line that sends it: a queued `/new` was typed `//new`, and returns
as `//new`, so the next Enter sends it again as a message and never runs it. The same holds for the text of an edit that
ends without being sent (a turn began under it), which becomes a plain draft. The one rule is `slash::escaped`: for
every message the composer can send, `classify(escaped(m))` is that message. The texts it cannot write are the single
lines that are `//` and a word of ASCII letters, with or without more text after white space (`//new`, `//help me`), and
a bare `//`: the line rule takes one slash from each of them as typed, and a third slash makes a different message
(`///new` is sent as it is, which is not `//new`), so no composer text sends one of them literally, and the composer
never makes one. Lines recalled with ↑ from the history are the lines as typed, and an edit of an earlier message holds
the message itself, which its Enter always sends as it is.

An edit of an earlier message (the branch's composer) is always a message: its text is what the branch will say.

A command typed while a turn runs is never queued: it answers at once, in the transcript beside the turn, and the turn
goes on. Its rows go in whole between the rows already written; an answer that is mid-block finishes below them.

## Completion

While the composer holds a `/` and ASCII letters and nothing else, the hint row under the composer says what they
offer, in the same row and the same style as the key hints:

- the names that start with the letters (`/` alone: all of them), cut whole from the end with `…` when they do not fit;
- one name, with what it does and `tab complete`: Tab writes the name out, with a space after it when it takes an
  argument;
- no name starts with them but one is within two edits, and three or more letters are typed: `did you mean /sessions`.
  Tab does nothing with it: a suggestion is never written into the composer. One or two letters that start no name
  (`/x`) offer nothing: they are within two edits of most names, so a name offered for them would be a guess. The
  refusal after Enter has the whole word and keeps suggesting.

Several names and a suggestion are never completed by Tab, so what the row shows is what Tab does. The hint row keeps the
status line on its right where both fit. Nothing is offered while an edit's text is in the composer, or for text that is
not a `/` and letters.

## The `@` file mention

Typing `@` at the start of a word offers the files of the work folder in the hint row, in the same row and the same
style as the slash completion. It completes a path and nothing more: **the prompt that is sent is the composer's text,
byte for byte**, and a path is written into it only by Tab, never by Enter. tongs attaches no file content to it; the
model reads the file with its own `read` tool, as it would for a path you typed. How far "what the composer shows is
what is sent" holds is in "What is left out" below.

- **The word.** A mention is the word that ends at the caret: it starts at an `@` that is the first character of the text
  or follows white space, runs to the caret, and the caret is at its end (white space or the end of the text comes
  next). `name@host` and `(@x` are not mentions. What follows the `@` is the query, at most 200 bytes; a longer word
  offers nothing.
- **The match.** A file matches when the query's characters, lower-cased, appear in the path's lower-cased characters in
  order, not necessarily next to each other (a subsequence of the relative path). The empty query matches every file.
  The matches are ordered by the number of characters in the path, fewest first, then by the path's bytes, so the order
  depends on neither the walk nor a hash. The row shows the first match with its place (`1/7`); Ctrl-N and Ctrl-P move
  to the next and the previous and stop at the ends. The matches are computed when the word or the list changes, not at
  each frame. The pick follows the path, not the place: a list that arrives equal to the one on screen changes nothing,
  and a different list keeps the pick on the same path wherever it now stands among the matches, or goes to the first
  match when the path is gone.
- **What is written.** The path as listed, relative to the work folder and `/`-separated, in place of the word (the `@`
  goes with it). A path with white space in it is written in double quotes. Tab writes the match the row shows; the row
  says `tab insert` only when that changes the text. **Enter does not write the path: it sends the text as it stands,
  the word as typed**, with the row open or not, so one Enter never rewrites the draft and a held Enter (a session
  opening) is a new line where text follows it and a bell where none does, as with no row. Esc closes the row and leaves
  what you typed: it opens again at the next change of the word. While a turn runs, Esc is still the stop, and the row
  stays.
- **What is left out.** A name the composer cannot hold as it is (a control character, a bidirectional override, a
  double quote, text that is not in Unicode normal form C) is not offered and is never changed into another name; nor is
  a name that holds a character that draws nothing: a tag character (U+E0000 to U+E007F), a zero-width space or a
  directional mark (U+200B, U+200E, U+200F, U+061C), an invisible operator (U+2060 to U+2064), a byte order mark
  (U+FEFF), a soft hyphen (U+00AD), U+180E, U+034F, or a Hangul filler (U+115F, U+1160, U+3164, U+FFA0). The zero-width
  joiner and non-joiner (U+200D, U+200C) stay allowed, because emoji sequences and several scripts spell words with
  them. Names that are not UTF-8, symbolic links and folders that could not be read are not offered either. The row
  counts them (`3 left out`) and says `list cut` when a bound stopped the walk. So a path Tab writes is one the
  composer can show; the claim goes no further than that list: a character outside it that draws nothing (a variation
  selector, another format character) is not caught, and text you type or paste is the composer's text as you made it.
- **The walk.** The first `@` of a chat asks the chat to walk the folder, once, off the UI's thread; the row says
  `looking at the files…` until the list arrives. Each later new mention walks again and offers the list it has until the
  new one arrives. Only one walk is out at a time. The walk is the one `list` and `grep` share: names in byte order,
  `.git` never entered, `.gitignore` rules honoured (the root's and each folder's own), symbolic links never followed. It
  visits at most 20 000 entries (files and folders) and goes at most 12 folders deep; a folder at the 12th level is not
  entered, and the list is said to be cut. The work is bounded as well as the list: a folder is read only as far as the
  walk can still visit it (the entries left of the 20 000, and one more), so a folder of millions of names is not read
  whole, and the names kept are the first the operating system returned for it, not the first by name; the names that
  `.gitignore` hides or that are not UTF-8 count against a bound of their own, 100 000 for the walk, past which the list
  is cut too; no file's size is read (the entry's own type says file, folder or link); and a stop is looked for at every
  name. The walk goes depth first, so a cut list holds the folders that came first in byte order, not the shallowest
  files. Those numbers are design values, not measured ones. A walk that fails (the folder cannot be read) puts the
  reason in the row (`files: ...`) and the next mention tries again; a failed list never blocks a message. A read that
  never returns does not hold the chat: its end waits at most one second for what the walk still has out.
- **Nothing costs when unused.** A chat in which no `@` is typed never walks.

## The prompt history

Up and Down at the first and last line of the composer recall earlier prompts, as before; they now reach prompts of
earlier chats in the same folder as well. Ctrl-R searches them.

- **What is kept.** Each line that is sent or run (a message, a queued message, a command that ran) is appended to a file
  of the project's folder, once: a line that repeats the one before it, and a line that was refused, are not. **The text
  is stored as typed, in plain text**: anything you send is in the file, a pasted secret included. The file is
  `history/KEY.jsonl` under the `sessions` directory of the state directory, where `KEY` is the SHA-256 of the work
  folder's root in hex; the file holds one JSON string a line, oldest first, and `KEY.jsonl.1` is the file before it
  was moved aside. `history` in the config file turns it off (`"history": "off"`; `"on"` is the default): off reads and
  writes no file, and the history is this chat's alone. `tongs config` prints the value as `history`.
- **The bounds.** A prompt of more than 4096 bytes is sent as ever and not kept (a row says so). A write that finds the file
  at 1 MiB or more moves it to `KEY.jsonl.1` first, so the history of a folder is at most two files of about that size;
  the chat reads the newest 1000 prompts of the two. The bounds are design values, not measured ones.
- **Two chats of one folder.** The file is only appended to, never read, edited and written back. A write is one `write`
  of one whole line, made under an exclusive lock of `KEY.lock` that every chat of the folder takes for that write and
  no longer, so two chats appending at once never interleave a line and never lose one. A write that finds the file not
  ending in a newline (a line a crash or a full disk cut) writes one first, so the new prompt is a line of its own and
  the fragment stays one line that cannot be read. A reader takes the same lock, shared, for the read of the two files,
  so it never reads across a move to `KEY.jsonl.1`; a folder never written has no lock file, and a read makes none. A
  last line with no newline (a write in flight) is not read, and a complete line that is not a JSON string is skipped
  and counted (a row says how many). A prompt reaches the file in the order it was sent; the chat's end waits for the
  write that is out, for at most two seconds. If that wait runs out, or a write failed after the chat's loop had ended,
  one line is written to standard error once the terminal is given back, `history_not_saved: ` and the reason; it never
  changes the exit.
- **Who can read it.** On Unix the `history` folder is made `0700` and the file and its lock `0600`. A folder or a file
  that was already there keeps the mode it has; the chat does not change it. Where the platform has no such mode
  (Windows) none is set, and the files take their folder's access rules.
- **The file is read once**, at the start of the chat, off the UI's thread: the earlier prompts are the oldest entries of
  the composer's history, and a read that lands after you have walked back keeps the walk on the same entry. Each prompt
  read goes through the composer's own normalisation before it can be recalled (a control character is dropped, a tab
  is four spaces, a line break is one new line, a prompt of nothing is not an entry), so Up then Enter cannot send what
  typing could not have put in the composer. A file that cannot be read puts the reason in a row, and this chat's own
  prompts are still recalled.
- **While it is read.** The read is a phase: not asked, being read, read, or failed. Up (or Ctrl-R) pressed while it is
  being read finds no prompt yet and the hint row says `reading earlier prompts…` (`reading…` where the row is narrow),
  instead of nothing. **The key is not applied when the read lands**: nothing moves under you; press it again. A read
  that failed ends the phase, with its reason in a row.
- **Ctrl-R, the search.** Ctrl-R opens an incremental search through the history, newest first; the hint row says
  `search QUERY  n/m  ^R older  ⏎ take  esc back`. Typing narrows (the match is a case-insensitive substring search, from the
  newest prompt again), Backspace removes the last character, Ctrl-R again steps to the next older match and stops at the
  oldest, Enter takes the match into the composer with the caret at its end and sends nothing, and Esc or Ctrl-C puts back
  exactly what you had typed, with the caret where it was, and the walk of Up and Down where it was. Every other key
  does nothing while the search is open (a paste rings the bell: the query is typed), except Shift-Tab, which is the
  chat's key and moves the permission mode (`docs/permissions.md`) without touching the search. A quit (Ctrl-D), the stop of a
  running turn and the editor key wait for the search to end; Esc and Ctrl-C end it. With no history, Ctrl-R rings the
  bell. A recall never loses your draft: Down past the newest prompt brings it back, with the caret where it stood, after
  a search that was taken as well. A change that is not the search's (the messages of a stopped turn given back to the
  composer, a text put in, a clear) ends the search first, as Esc does, and is made in the draft: with a search open when
  a stop lands, the queued messages come back in front of the draft you had, and the match the search showed is not
  taken for it. One exception to "Ctrl-C ends it": a second Ctrl-C while a stop is landing ends the chat once the run
  has ended, with a search open as with none (the same force quit as ever).

### The keys these add

| key | what it does now | what had it before |
|---|---|---|
| `@` (typed) | opens the file row at a word start | an ordinary character |
| Tab | writes the picked path while the `@` row is open; completes a slash command as before | the slash completion only |
| Enter | sends, with the `@` row open too: it never writes the path | send |
| Esc | closes the `@` row while no turn runs; stops the turn as before while one runs; closes a search | stop the turn |
| Ctrl-N, Ctrl-P | pick the next or the previous match of the `@` row | nothing |
| Ctrl-R | opens the history search | nothing |

Ctrl-G (the editor), Ctrl-T, Ctrl-O, Ctrl-Y and the quit keys are not touched. Held keys (a session opening) are handled
as before: Tab, Shift-Tab, Ctrl-N, Ctrl-P and Ctrl-R are keys the composer's own table does not bind, so a draft made of
held keys leaves them out, as it leaves out Ctrl-G.

## Held keys and paste

- Keys typed while the chat cannot take them (a session opening, a move being drawn) wait, and come back as the person's
  draft if what they waited for does not happen; a command line is a draft like any other text. When what they waited
  for does happen, a message is sent to the session that opened, as before, and **an Enter that would run a command is
  not replayed**: the line stays in the composer, and a command is run only by an Enter pressed on the screen you saw.
  **Nothing held after that Enter is sent either**: from it on what was held is a draft. The rest is typed after the
  line, and each later Enter is a new line where text follows it and nothing where none does, so `/quit`, Enter,
  `hello`, Enter leaves the two lines in the composer and never sends `/quit` and `hello` as one message. What was held
  before the command (`hello`, Enter, `/quit`, Enter) is sent as it always was, and only the command stays.
- **An Esc or Ctrl-C held back is a stop, replayed against the screen as it stands when it is replayed, in order.** It
  stops the turn that runs by then, whether one started before the held keys or an earlier held message started it
  (`hello`, Enter, Esc stops the turn `hello` started, with or without a kept-back `/quit` between them). When no
  turn runs by then it is dropped: it clears no draft and quits nothing. Ctrl-D and Ctrl-O held back are dropped, and a
  held `Ctrl-G` is dropped (see "The editor").
- **A held Enter that goes nowhere rings the bell once.** An Enter that would run a command stays in the composer and is
  not replayed; when no text follows it there is nothing to start a new line with, so the bell says it was not lost
  silently. One bell covers all the keys dropped from one hold, however many there are.
- A paste is text in the composer and nothing else: it never runs anything. A pasted `/quit` runs when you press Enter,
  because it is one line that parses as a command; a pasted draft of several lines is a message.

## What a command is not

A command's rows are not events of the core's: `/help` and `/model` are drawn in the transcript and never reach the
journal or the model, and the model never sees that a command was typed. A command that asks the chat for something
(`/new`) is carried out by the chat, and the session it makes is journaled like any other.

## Adding a command

One row in the table (`crates/tongs-tui/src/slash.rs`): its word, argument shape, one-line help, and what it asks of the
chat. A row without a field does not compile. Then a variant of `Command` and its arm in `Command::build` and in the
state's `run` (both are matches on every name, so the compiler lists what is missing), a row in this file and in the
README's table (a test fails by the command's name until both match the table), and a test for what it does.
