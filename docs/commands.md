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
  (`/e`) offer nothing: they are within two edits of most names, so a name offered for them would be a guess. The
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
