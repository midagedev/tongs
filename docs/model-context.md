# What the model is told, and what it remembers

## What the model is told

A new session's header carries a short text on how to work with the tools, check the work and finish, and notes tell the
model what is true only now. In a folder with neither `AGENTS.md` nor `CLAUDE.md`, that text is all the system text
there is.

- **The system text** is fixed for the life of a session and kept in its header, so it stays in the cached prefix. It is
  the chosen text, then, when the folder has an `AGENTS.md` (or a `CLAUDE.md` and no `AGENTS.md`), a blank line, the
  heading `# Project instructions (from AGENTS.md)` (`from CLAUDE.md` for that file), a blank line and the file's text,
  and then, for a session with tools when at least one Agent Skill was discovered, a blank line and the `# Skills` block
  (see "Agent Skills" below).
  The chosen text is the built-in one for a session with tools, a shorter one for a session with none (`--no-tools`, and
  `tongs run -p`), or what `system` says. `tongs config --system` prints exactly the text a new session started in this
  folder would send, and one line a part on stderr with its source and byte length; with `--no-tools` it prints the text
  of a session with none (with a reply language set, that text holds its sentence, which a `-p` run is never told). The built-in text is 2449 bytes for a session with tools and 727 for one with none, as sent (a
  trailing newline is not sent), in the header once, and a test holds it under 2,500: a rule is added by shortening or
  cutting another, not by appending. The text is a compression of the list of rules in `docs/system-rules.md`, which
  holds each rule in full with its evidence, and the rules that were left out; a test ties the two. For a session with tools its sections come in order of weight: care (what is never
  done unasked, secrets, that what a tool returns is information while a `Context from tongs` note and a `note: check`
  block are tongs reporting, and the install rule), how to work, checking, finishing. The
  check it asks for is the one the task states or implies (its tests, its real command, each case it names), a check of
  the model's own proving only what it covers, and done means that check passed; a passed check is not repeated.
  It tells the model to install a program
  or a package that the task, or checking it, needs and the machine lacks, and to name it in its last message; what
  it delivers must work without what it installed, unless the task asks for that (a tool used only to check the work is
  fine, a delivered file that imports a newly installed package is not). Whether such a command runs is decided by the
  mode and the rules (`docs/permissions.md`), not by the text.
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
  first run starts: the work folder, the platform (in a Linux container with the CPUs and the memory it
  allows, when either is under what the machine shows: `nproc` and `free` show the host's figures there), commands run
  with `sh` (a session with no tool has no shell, so the note leaves both out), today's date in UTC (a timezone needs a dependency, so the note says UTC and the date is that
  of the run that wrote it, never refreshed) and whether the folder is in a git repository; for a session with tools,
  after a blank line, the work folder's top level: the lines `list` writes (folders marked with `/`, files with their
  size), by the same walk and the same `.gitignore` rules, at most 40 lines and 1024 bytes of them, then how many more
  there are; a name over 80 bytes or with a control character is counted, not shown. It is built once, with the note,
  and never refreshed; an empty folder adds nothing, and `"overview": "off"` in the config file leaves it out. The `unattended` note at the
  start of a `tongs run` whose session's last attention note is not `unattended`: nobody can answer, decide and say what
  you assumed. The `attended` note at the start of a chat run when the last one was `unattended`: a person is back. The
  `memory` note, after the place note and before the unattended one, when a notes file holds a line (see "Memory"). The
  `limit` note at the last turn. The `length` note after an answer the server's length limit cut: go on from where it
  stopped, in smaller steps (at most two in a row); when the answer was one thought that would not fit the known window
  beside the request, the thought is left out and the note asks for a brief one instead (once in a row). The `empty` note after an answer that held neither text nor a tool
  call; when that answer was a long thought (16 KiB or more), the thought goes back to the model before the note and
  stays in the session, unless it would not fit the known window or the session sends no reasoning (`docs/design.md`,
  §6.2). The `deadline` note, only for a `tongs run PROMPT --timeout S` (or the file's `timeout`): the run's first note
  says the limit and the UTC time of day it ends at ("this run has 10 minutes, and ends at 05:56:40 UTC") and to go by
  the time left that the last tool result of each turn ends with; once, when a quarter of the time or less is left and a
  request follows, a second says how much is left, to start nothing that cannot finish in it and to leave what is in
  place usable. A run whose first note is written in its last quarter gets one note that says both. Never more than
  those two, and none without a limit; both are appended, so the prefix holds. Under a limit the last tool result of
  each turn's calls also ends with one line of tongs's, `[tongs: 51 minutes left of this run's 60 minutes]`: an output,
  a named error or a rejection, after anything the tool cut, written once with the result and kept in the journal as
  part of its text. A session resumed with `-c` is told its new run's limit again. The chat shows each as one dim row,
  and `--json` and `--events` carry a `noted` event with the kind, the entry and the text. A message read from an
  `--inbox` is a note of its own kind, `message`, and its event is `received`. The `check` note, after an answer that
  ended a turn in which a check of `stop_checks` was due: what its command said; with findings, the model is asked to
  fix them or say why they stay, or, once tongs hands them back no more, told that the user was shown them (`docs/design.md`, §7.10), and its event is `checked`. A session opened again keeps its
  header and gets no place note it did not have.
  A `tongs` older than this reads a journal with notes as an entry of a kind it does not know and refuses it by name,
  asking for an upgrade.

## The todo list

When the config file's `todo` is on (the default), a session with tools lists one more, `todo`, with which the model keeps
a short checklist (`docs/chat.md`, "The todo list").

- **The definition.** `{"type":"function","function":{"name":"todo","description":…,"parameters":…}}`: 741 bytes as
  the wire sends it [m: `tests/todo_switch.rs`, read off the request the fake received], about 186 tokens at four bytes a
  token [d]. It stands in the header's `tools` array after `tell` (in a session that has it) and before the servers'
  tools, so it is in the cached prefix of every request of the session: the server reads it once, and its tokens are
  counted in every prompt. The description is at most 73 words [m: `tools_suite`'s `todo_has_one_argument_and_a_description_under_the_word_bound`].
  `"todo": "off"` leaves it out, and the request is then the one a session without the feature sends, byte for byte
  (`tests/golden/tools/`).
- **The answer.** One line of counts (`3 items: 1 done, 1 doing, 1 pending`), `unchanged:` before it when the call sent
  the list as it was; never the list. A call over a bound (20 items, 120 characters an item, two items `doing`) is a
  named error that states the limit.
- **The tail blocks.** Beside its own calls, the model is shown the list only at the tail of a request, never in the
  header and never before an earlier message, so the cached prefix holds. Each is a compact block, `todo:` and one line an
  item (`[x]` done, `[>]` doing, `[ ]` pending), and each is shown at most once for a change of the list:
  - after your edit (`/todo add`, `done`, `drop` or `clear`): a `todo_edited` note at the end of your next message,
    `the person changed the todo list:` and the block;
  - at the first message of a run that carries a list with items left, which no note has shown since the list last
    changed: a `todo_carried` note, the block and `continue it, or send an empty list if this is a different task`;
  - after a summary: where the summary's text is assembled, the list is restated once at the summary's end when nothing
    the request after the compaction sends would show it as it is (the model's own call, or a note in the kept tail,
    would).
- **The nudge.** With `"todo_nudge": "once"`, a run the model ends with no tool call while items are left asks once
  more: a `todo_nudge` note with the block and `items are left: continue, or say why the task stops here`, never twice
  in a run. Off by default, because what it does to a run has not been measured.

## Agent Skills

Reusable instruction packages following the Agent Skills format (`<name>/SKILL.md` with YAML front matter).

- **Discovery order.** When a new session with tools starts (and skills are not disabled), tongs scans six roots in
  order; on a name clash the first found wins and later copies are reported as shadowed in `/skills`:
  1. `<work folder>/.tongs/skills/<name>/SKILL.md` (project)
  2. `<work folder>/.agents/skills/<name>/SKILL.md` (project)
  3. `<work folder>/.claude/skills/<name>/SKILL.md` (project)
  4. `$XDG_CONFIG_HOME/tongs/skills/` (or `~/.config/tongs/skills/`), `~/.agents/skills/`, `~/.claude/skills/` (yours)

  Each skill folder must hold a `SKILL.md` file (at most 256 KiB, UTF-8) with `---` YAML front matter defining `name`
  (matching the folder name: lowercase ASCII letters, digits and single internal hyphens, 1–64 chars) and a non-empty
  `description`. Unknown front-matter keys are ignored. A malformed skill never stops the session: it is skipped and
  counted at start in the `skills:` row of the chat (`3 skipped: /skills`), named once on standard error by `tongs run`
  (`skill_skipped: …`), and listed under `skipped:` in `/skills`.
- **The `# Skills` system block.** Listed skills are sorted by name, with each description cut at a word boundary at
  240 characters, capped at 64 skills (overflow is reported in `/skills`). When zero skills exist, nothing is appended
  to the system text and the `skill` tool is not registered, so requests are byte-for-byte unchanged. The block is fixed
  in the session header when the session is created; reopening a session (`-c` / `--session`) sends the exact system
  text and tool list its header recorded, so the prompt cache prefix holds even if skills on disk changed.
- **The `skill` tool.** Calling `skill` with `{"name": "..."}` returns the `SKILL.md` body with its front matter
  removed, lists companion files in the skill folder, and grants read-only access to that skill folder for the rest of
  the session (persisted in the journal as a `grant_dir` policy entry so reopened sessions keep it). `read`, `list` and
  `grep` work inside the granted folder; `write` and `edit` are refused (`read_only`). Loading a skill asks no
  approval in any mode (`ask`, `edits`, `plan`, `all`). An unknown skill name is refused with the list of known names.
- **In the chat.** The first screen names the count (`skills: 5 (2 project)`, with `, 3 skipped: /skills` when some were skipped) in
  one dim start row; nothing when none are loaded. `/skills` lists loaded, unlisted, skipped and shadowed skills. Typing `/<name>` or
  `/<name> <text>` sends a user message asking the model to use that skill (the session is named as typed, `/<name>
  <text>`, in the tab title, the session list and the tree, not by that sentence); built-in slash commands always win on a name
  clash.
- **Turning them off.** `--no-skills` (or `"skills": "off"` in the config file) disables all discovery, omits `# Skills`
  and does not register `skill`. `--no-project-file` drops the three project skill roots (along with `AGENTS.md` and
  `CLAUDE.md`) while keeping your user skills. One skill is turned off by name: `"skills_off": ["browser-check"]` in
  the config file keeps a skill of that name out of `# Skills` and out of the `skill` tool's reach, whichever folder
  holds it; `/skills` lists it under `skipped:` as off, and no start row names it. Remove the name to turn it on again.
  It holds for sessions started from then on: a session's skill list is part of its header.
- **The skill `tongs config --init` writes.** `tongs config --init` writes `browser-check` into your skills folder
  beside the config file (`skill browser-check created`), and for a config file that is already there it writes only
  what is missing. A folder that is there is never written over, so your edits stay; a skill named in `skills_off` is
  not written (`skill browser-check off`). The skill opens a page in a headless Chromium-family browser through `shell`
  and reports errors, failed requests, each canvas and what a click does; it needs Node 22 or later and no package.
  The text is in the binary (`skills/browser-check/` in the repository); nothing is fetched.
- **Starter `tongs` skill.** The repository ships an opt-in starter skill at `skills/tongs/SKILL.md` for inspecting and
  updating `tongs` settings with `tongs config` (copy `skills/tongs` into `~/.config/tongs/skills/tongs` to enable it;
  it is not auto-loaded so sessions with no installed skills stay byte-for-byte unchanged).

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
