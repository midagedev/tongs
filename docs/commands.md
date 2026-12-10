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
| `/model [NAME]` | the model and engine in use; another one starts a new chat | nothing: it is answered from what the screen holds, and a name is refused with the command that starts a new chat on that engine |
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
- `/quit` ends the chat as Ctrl-D does on an empty composer, including the line that names the command which opens the
  session again.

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
- **The hand-over.** The chat writes, in this order: the live region erased from its top down; the modes undone as a
  give-back undoes them (the keyboard level popped when it was pushed, focus reports off, bracketed paste off, cursor
  shown, attributes reset); raw mode off. When the editor ends: raw mode on; what the terminal had not delivered yet
  is flushed; the modes set again as at the start (bracketed paste, focus reports, the keyboard level). Each is done
  once per hand-over. A panic, a signal that ends the chat, or an editor that cannot start leave the terminal as the
  shell expects it (the modes undone once, never twice), and the editor is killed with the chat. The input thread is
  parked before the editor starts, and waits for nothing but its own checkpoint; it drops what it had parsed when it is
  resumed. **What you type between the editor's exit and the chat's return is dropped**: the flush takes what the
  terminal had not delivered, and a key the chat read before the return instant is dropped by that instant.
- **The file.** A private file of the chat's own: a `tmp` folder under its state directory (mode 0700), a file in it
  named `tongs-PID-N.md` (mode 0600, never a name that exists), removed on every path, including a panic and a quit
  that kills the editor. It holds the text and a final newline. On return the text is the file minus **one** trailing
  newline (`\r\n` counts as one), at most 1 MiB (1048576 bytes).
- **What the person sees.** The composer never loses text. Every outcome that does not bring a new text leaves it as
  it was and puts a row in the transcript (it does not end a running turn):

  | outcome | row |
  |---|---|
  | saved, text changed | none: the composer holds the new text |
  | saved, text the same | none |
  | the file is empty | `edit_empty` |
  | over 1 MiB | `edit_too_large` |
  | not UTF-8 | `edit_not_text` |
  | the editor exited non-zero (even if it saved) | `editor_failed`, with the status |
  | the editor ended by a signal | `editor_killed`, with the signal where the system says it |
  | the program is not found or cannot be run | `editor_not_started`, with the system's reason |
  | the folder or file cannot be made, written or read | `edit_file` |
  | neither variable set, or one unusable | `no_editor`, `editor_unusable` |
  | the terminal could not be handed over | `edit_file` |

- **Where it opens.** From the plain message composer and from a branch edit's, wherever the composer takes keys. On an
  approval card, in the tree or the session list, `Ctrl-G` opens nothing and a row says so (`edit_unavailable`); keys
  held back while a session opens or a move is drawn are drafts, and a held `Ctrl-G` is dropped (an editor opened
  from a screen you did not see is not what you asked for). `/edit` while a turn runs is allowed like any command.
- **While a turn runs.** The turn goes on. The events that arrive while the editor has the terminal are applied and
  drawn when it returns; nothing is drawn meanwhile, so the streaming frame cannot be corrupted. A message queued
  behind the turn that goes back to the composer meanwhile (the turn was stopped) is kept: the editor's text goes after
  it, on a line of its own. An approval card that comes up while the editor is out **is not armed until you are back**:
  its arming counts from the return, as a card's from its showing, so the key you press to leave the editor decides
  nothing. Interrupt signals (Ctrl-C reaches the editor too) are the editor's while it has the terminal; any other
  signal ends the chat once the editor has ended.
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

**A refused line stays in the composer.** An unknown or malformed line, `/new` or `/sessions` while a turn runs, and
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
