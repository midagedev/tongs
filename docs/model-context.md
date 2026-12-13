# What the model is told, and what it remembers

## What the model is told

A new session's header carries a short text on how to work with the tools, check the work and finish, and notes tell the
model what is true only now. In a folder with neither `AGENTS.md` nor `CLAUDE.md`, that text is all the system text
there is.

- **The system text** is fixed for the life of a session and kept in its header, so it stays in the cached prefix. It is
  the chosen text, then, when the folder has an `AGENTS.md` (or a `CLAUDE.md` and no `AGENTS.md`), a blank line, the
  heading `# Project instructions (from AGENTS.md)` (`from CLAUDE.md` for that file), a blank line and the file's text.
  The chosen text is the built-in one for a session with tools, a shorter one for a session with none (`--no-tools`, and
  `tongs run -p`), or what `system` says. `tongs config --system` prints exactly the text a new session started in this
  folder would send, and one line a part on stderr with its source and byte length; with `--no-tools` it prints the text
  of a session with none (with a reply language set, that text holds its sentence, which a `-p` run is never told). The built-in text is 2374 bytes for a session with tools and 727 for one with none, as sent (a
  trailing newline is not sent), in the header once.
- **Replace it or switch it off.** `--system SETTING` (the config file's `system`; the flag wins) is `default`, `none`
  or the path of a text file. `none` is no text of its own: the project file alone, or no system message at all. A path
  replaces the built-in text with the file's, read once when the session starts, from the folder `tongs` was started
  in: at most 16384 bytes and UTF-8. A file that is not there, is not a file, cannot be read, is too long or is not UTF-8
  is refused by name (exit 78) before any request, never cut and never replaced by the default. Exactly `default` and
  `none` are the words; a file called `none` is written `./none`. A script run (`--script`) refuses the flag and ignores
  the key: a script writes its own `system` line.
- **The reply language.** The built-in text says `Answer in the user's language.` With `--language NAME` (the config file's
  `language`; the flag wins; `tongs chat` and `tongs run PROMPT`) a new session's text says instead `Answer the user in
  NAME, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and
  quoted output as they are.` NAME is one line of 1 to 40 characters, and a bad one is refused by name before any request.
  It is decided once, with the rest of the system text, and kept in the header: a session opened again keeps the language
  it was made with, a compaction leaves it (the system text is outside the span a summary replaces), and with none set no
  byte of the text moves. A text file of your own (`system` a path) is not edited: the sentence is added after it as a
  last line. With `system` `none` there is no text to carry it, so it adds nothing and `tongs config` says so. tongs never
  guesses a language from the locale.
- **Notes** tell what is true only now, as a message of their own written before the message of the run that needs it,
  never in the system text, so the prefix a server has cached never moves. The `place` note, once per session when its
  first run starts: the work folder, the platform, commands run with `sh` (a session with no tool has no shell, so the
  note leaves that out), today's date in UTC (a timezone needs a dependency, so the note says UTC and the date is that
  of the run that wrote it, never refreshed) and whether the folder is in a git repository; for a session with tools,
  after a blank line, the work folder's top level: the lines `list` writes (folders marked with `/`, files with their
  size), by the same walk and the same `.gitignore` rules, at most 40 lines and 1024 bytes of them, then how many more
  there are; a name over 80 bytes or with a control character is counted, not shown. It is built once, with the note,
  and never refreshed; an empty folder adds nothing, and `"overview": "off"` in the config file leaves it out. The `unattended` note at the
  start of a `tongs run` whose session's last attention note is not `unattended`: nobody can answer, decide and say what
  you assumed. The `attended` note at the start of a chat run when the last one was `unattended`: a person is back. The
  `memory` note, after the place note and before the unattended one, when a notes file holds a line (see "Memory"). The
  `limit` note at the last turn. The `length` note after an answer the server's length limit cut: go on from where it
  stopped, in smaller steps (at most two in a row). The `deadline` note, only for a `tongs run PROMPT --timeout S` (or the
  file's `timeout`): the run's first note says the limit ("this run has 10 minutes") and that the model will be told once
  when time is short; once, when a quarter of the time or less is left and a request follows, a second says how much is
  left and to finish with what works now. Never more than those two, and none without a limit; both are appended, so the
  prefix holds. A session resumed with `-c` is told its new run's limit again. The chat shows each as one dim row, and `--json` and `--events` carry a `noted` event
  with the kind, the entry and the text. A message read from an `--inbox` is a note of its own kind, `message`, and its
  event is `received`. The `check` note, after an answer that ended a turn in which the session changed a page: what
  tongs saw when it opened the page in a headless browser; with findings, the model is asked to fix them or say why
  they stay (`docs/design.md`, §7.10), and its event is `checked`. A session opened again keeps its header and gets no
  place note it did not have.
  A `tongs` older than this reads a journal with notes as an entry of a kind it does not know and refuses it by name,
  asking for an upgrade.

## Memory

What a later session should know, in two plain text files you own. A new session in a folder starts knowing them, so
you do not say again that the tests run with `just test`, or that replies are to be short.

- **The files.** `STATE/memory/user.md` holds notes for every folder, and `STATE/memory/projects/KEY.md` the notes of
  one work folder (`KEY` is the one that names the folder's prompt history). A note is one line, `- YYYY-MM-DD text`;
  you may write, change and delete lines by hand, with any editor (`tongs memory --edit`, or `--edit --user`, opens
  one in `$VISUAL` or `$EDITOR`). A file that is not there holds no notes. The files are as private as the journals.
- **What a session is told.** When a session is created, and only then, one note before its first message holds the
  lines of both files, under `For every folder:` and `For this folder:`, with a first sentence that says they may be out
  of date. No line, no note. It is read once, so what a session saves is seen from the next session on, and the prefix
  a server has cached never moves; a session you reopen keeps the note it had, or none.
- **What the model can do.** `remember` adds one line (`scope` `folder`, the default, or `user`), dated with today's
  date in UTC; `forget` removes the one line that says exactly that. The same text again is `already_saved` and writes
  nothing. Both are writes for the modes: `ask` shows a card with the line and the file and waits, `edits` and `all`
  let them through, `plan` refuses. In `tongs run PROMPT` a call that would ask is refused by name, as any write is.
- **The bounds.** A line is at most 400 bytes and one line (a line break is refused by name), and a file at most
  8192 bytes (`memory_full`, naming the three oldest lines: nothing is cut for you). A file over the bound, or one that
  is not UTF-8, is refused by name when a session starts, with the way out; `tongs memory --edit` fixes it.
- **Seeing it.** `tongs memory` prints both files' paths and lines, `no notes` where there are none; `/memory` in a chat
  shows the same in the transcript.
- **Off.** `"memory": "off"` in the config file, or `--no-memory` on `tongs chat` and `tongs run PROMPT`: no note, no
  `remember` or `forget`, and no notes file read or written.
- **Who can write them.** The model's commands cannot: the state directory is one of the places the sandbox keeps a
  command out of, and the file tools reach only the work folder and the folders `--add-dir` names. A line is only text the model reads: tongs
  runs nothing from it. Your own `!` commands and your editor are yours.

## What a long run keeps

- **Between turns,** a compaction (by hand with `/compact`, or by itself at `compact_at`) sends a summary in place of
  the earlier turns and keeps the last one whole (`docs/commands.md`).
- **Inside one turn,** a run compacts its own tool loop at the same line: the turn's opening (its notes and your prompt,
  as they were sent) stays first, the summary of the rounds since takes their place, and the round the model has not read
  yet follows whole. The task is never summarized away. The model's reasoning in the summarized rounds is gone with them;
  before a compaction every answer is resent as it came, reasoning included, so the server's cached prefix holds.
