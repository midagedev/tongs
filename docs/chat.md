# The chat: what each part does

What `tongs chat` and the `tongs run` that shares its tools do, one part at a time. `docs/commands.md` has the rules of the
slash commands, the editor, the `@` row and the shell line; `docs/features.md` counts what a developer expects and what
is built.

- **`tongs chat`**: a terminal chat with tools in the work folder (`read`, `list`, `grep`, `edit`, `write`, `shell`) against any OpenAI-compatible `/v1/chat/completions` server. It draws inline, so the conversation stays in
  your scrollback.
- **The model sees the picture it reads.** `read` of a `png` or `jpeg` file (within 2048 px a side and about 3.75 MiB) shows
  it to an engine that takes images, so a model that has `shell` write `shot.png` and then reads it sees the shot in its
  next request. An engine takes images when its `vision` key in the config file says so or its server declares it
  (`/props` `modalities.vision`); an engine that does not, or that nothing says anything of, is told why by name
  (`cannot_see`) and gets no image. Other formats and larger files are refused by name. The card of such a read shows the
  file, the format, the size in pixels and the size of the file on one line, and no picture; the session keeps the bytes
  in `blobs/` beside its journal. There is no paste or attach yet.
- **The terminal is yours again when the chat ends.** The chat takes it in one place and gives it back at the end, on
  a signal, and on a panic (before the panic's message prints, so it is readable). A `kill -9`, an abort or a stop
  sent from outside gives no program the chance to undo what it set, and leaves the terminal in the chat's modes
  until `reset`. Colour follows the environment:
  `NO_COLOR` set and not empty draws none (bold and underline mark what must be noticed), else `COLORTERM`, else
  `TERM`; a `TERM` that is unset, empty or `dumb` is refused by name, with `tongs run -p` as the way there.
  `shift+enter` adds a line where the terminal speaks the kitty keyboard protocol (the chat asks it once at the start);
  `alt+enter` and `ctrl+j` work everywhere.
- **The chat names its tab.** The terminal's window or tab title is `tongs · <folder>` until you send a first prompt and
  `tongs · <session name>` after it, the name being the one `/sessions` lists (cut to 48 columns with `…`; control
  characters never reach the title); a session started with a skill command is named as it was typed (`/rex look at
  src`), not by the sentence the model was sent. The title is on the tab and in `/sessions` and the tree, not on the
  hint row. A `● ` leads it while a run works and a `? ` while an approval waits for you, so a
  tab shows which chat needs you; it is written only when the state or the name changes, never per token. A session
  opened with `/new`, `/sessions`, `/tree` or `-c` renames it. The terminal's own title is saved when the chat first sets
  one and put back where the terminal is given back (exit, a signal, a panic, the editor's hand-over). `tongs run`
  writes none, and `show.title false` writes nothing at all.
- **The chat tells the terminal what it does.** A terminal or a runtime that hosts the chat can read its state from
  OSC 7501, the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status), instead of
  guessing it from the title or from silence. The report is `ESC ] 7501 ; state=<state>:app=tongs ESC \`: `working`
  while a run works, `blocked` with `kind=permission` while an approval waits for you (its `msg` is the name of the tool
  that asks, in base64: `shell`, `edit`, an MCP server's), `done` when a run ended by itself,
  `error` when it was cut or failed, and `idle` before the first run, after a run you stopped, after your editor closes
  (a run that ended while it was open is told as it ended) and in a session just opened. A `!` line, `/compact` and `/model` are runs too; a `!` command that ran to its end is
  `done` whatever its exit code. A compaction that starts by itself is `working`, and however it ends the turn before it
  stays `done`. A report is written when the state changes, never per token, a run too short for a frame of its own is
  still `working` and then its end, and none holds text of the session: not the command, the path or the diff that waits. `state=clear` is written where the terminal is
  given back (exit, a signal, a panic, the editor's hand-over); the protocol has no narrower one, so it removes every
  record of that terminal, other programs' too. The chat reports
  without asking first whether the terminal reads it, which the protocol allows; a terminal that does not know the
  sequence is to ignore it. A background job has no report of its own: `done` can stand while one still runs. `tongs run`
  writes none, and `show.title` does not change it.
- **The chat tells the terminal how to open it again.** A terminal that restores its sessions after a restart gives its
  first program a token in `OSC7577_TOKEN`; where it is set, the chat writes OSC 7577, the
  [Program Resume protocol](https://www.superlogical.com/rex/docs/build/program-resume), with the command that opens
  this session (`tongs chat --session ID …`) and the folder the chat was started in. It is written at the start and when
  the session or the engine changes (`/new`, `/sessions`, `/model`), and withdrawn (`clear=1`) when you quit. A signal, a
  hang-up or a `kill -9` leaves it, since that is how a restart ends the chat. A restore may run with nobody watching, so
  the command says more than the row the chat ends with and never grants more than the chat had:
  - It repeats what places the session (`--work`, `--config`, `--state-dir`, `--here`), what chose the server
    (`--engine` with the engine the chat is on, and while it is on the one it started on `--endpoint`, `--model`,
    `--key-env`, `--reuse` and `--exclusive`), and what held the chat back (`--no-tools`, `--no-mcp`, `--no-memory`,
    `--no-skills`, `--no-hooks`, `--no-project-file`, `--sandbox work-folder`, `--freeze`). An address or a config file
    that came from `TONGS_ENDPOINT` or `TONGS_CONFIG` is written out as its flag; a place that came from an `XDG_`
    variable is not, so that variable has to be set where the terminal restores.
  - It repeats `--add-dir`: the session's journal holds those folders and grants them again on any reopen.
  - It leaves out what gives a chat more: `--allow-all`, `--mode`, `--sandbox off`, `--shell-env`, `--freeze-detect-only`
    and `--trust-project-hooks`, `--trust-folder-config`. The session's own mode comes back from its journal, and a session
    left in `all` opens in `ask`. `--inbox`, `--outbox`, `--effort`, `--language`, `--system` and the flags of the look are
    left out too.
  - It holds no key: `--key-env` is the name of a variable, and an address with credentials in it is refused at the start.
  - A command the protocol cannot carry (over 2,048 bytes or 64 arguments, a path with a control character or not UTF-8)
    is not cut: the chat withdraws the last one instead.

  The token itself is never written, and nothing tongs starts gets it: not the `shell`, a hook or an MCP server, nor your
  `!` lines and editor. `--shell-env` and `shell_env` refuse its name.
- **Inside battle the chat takes letters from the other sessions.** [battle](https://github.com/midagedev/battle) runs
  coding agents side by side, and they write to each other with its `battle` command. The chat takes part by itself, with
  nothing to configure, when it runs in one of battle's sessions: `TERM_PROGRAM` is `tarae` (battle's runtime) or `battle`,
  `TARAE_SESSION` is set and `battle` is on `PATH`. A start row says so. Under Claude Code (`CLAUDECODE` is set) it does
  not, since the letters of that session are Claude Code's.
  - A letter that comes while the chat is idle is sent as a prompt and starts a turn. battle holds a letter back while you
    type; one that comes over a draft all the same leaves the draft in the composer. One that comes while a turn runs
    reaches the model after the tool calls of that answer, or starts the next turn. While you edit an earlier message or an
    editor is open, letters wait.
  - battle counts a letter as read when tongs takes it. So one that a stop or a refusal kept out of the session comes again:
    with your next prompt, or after the next turn that gets through. If the chat ends first, a line at the exit says so
    (`battle_letters_unread`), and `battle mail` still has the letter. A stop at the moment a letter is written can bring
    it twice, under the same number. A prompt your own `user_prompt` hook blocks is not
    sent again, a letter either.
  - The turn runs in the mode the chat is in, and an approval waits for you as in any other turn. The session starts with a
    short note that tells the model how to reach the others and that a letter is never your approval.
  - The model writes to the others with the `battle` command in its `shell`, which takes a chat with `--sandbox off`. The
    default sandbox still takes letters in, but refuses `battle tell`, `ask` and `reply`: they write in `~/.tarae`, outside
    the work folder. `--sandbox off` lifts the limit for every command, not for `battle` alone.
  - tongs runs `battle hook wait` while the chat is open, and `battle hook start`, `prompt`, `tools` and `stop` at those
    points of a turn, with your whole environment without `OSC7577_TOKEN`; they get the session's id, your prompt and the
    model's last answer. battle does not promise this interface to other programs. When a call fails or gives no answer
    in 10 s, one row names it (`battle_letters_off`), nothing is called again in this chat, and battle pastes its letters
    into the composer, as it does for any program.
  - `--no-hooks` and `"hooks": "off"` turn it off. `tongs run` takes no letters.
- **A row leads with words; its name ends it.** What the chat says to a person is a sentence that tells what happened
  and what to do, then `—` and the next step, and the internal name last and dim in parentheses (`nothing to compact
  yet: … — keep talking, or compact later (nothing_to_compact)`). The name is what the journal, `--json` and the lines
  of `tongs run` lead with, so a search for it finds both. `refused:` opens a row only where the chat declined what you
  asked (a mode it may not enter, a command while a turn runs); a note or a start row (an empty answer, a prompt the
  history did not take, a folder or sandbox row at the start) is not a refusal and has no such lead. A session that is
  this chat's is named "this chat", not by its id.
- **One sign for whose turn it is.** On a terminal 41 columns wide or more, the first three cells of the status line are
  Gleed's eyes and a space while a turn runs. The eyes wink, in the ember's colour, while the model works: the open
  eyes, the left one shut and open again, then the right one. They are narrowed and still when the chat waits for you
  (an approval, a question); open and still while another row carries the ember (a running tool, the thinking, the
  answer streaming); shut and still while a stop is on its way, and for four ticks when a turn ends well, then the line
  says how long the turn took (`done in 9s`; a turn under a second says it only when it measured a rate, see
  "Speed"). Up to 40 columns the eyes are not drawn and the words start at the line's first cell. A live clock (the
  time of a wait, of the turn, of a thought, of a running tool) is quiet: the dim tone, not bold, never on a band; a band
  across the width marks only a selected row or a block of content. The opening shows what
  the server still holds of a reopened session in the pose of Gleed: eyes shut when the engine keeps at least as much of it as it may read again (the session list and the
  resume card say `cached`; the card shows both numbers), eyes narrowed when it may read again more than it keeps, no
  ember colour when it cannot be known (a new session has Gleed idle, eyes open). `TONGS_REDUCED_MOTION=1` keeps every
  sign and drops the movement (the winking eyes hold one frame, the right one shut, and a turn that ended well has its
  words at once); a counter on screen turns on the second.
- **Keys typed too early do nothing.** An approval card takes `y`, `a`, `n` and `enter` only 400 ms after it showed,
  judged by when each key was typed, so type-ahead never answers a card you had not seen. A text pasted on a card or a list is not taken, and the bell says so. Keys typed while a
  session opens or a move is drawn wait and are played on it when it is there; an `enter` that would run a command is
  kept back, and when the opening fails they all come back as a draft, with nothing sent.
- **Your own editor.** `ctrl+g` (or `/edit`, on an empty file) hands the terminal to the editor named by `$VISUAL`,
  then `$EDITOR`, on a private file holding the composer's text, and puts back what you saved: nothing is sent, `enter`
  sends. With neither variable set the key says so by name and guesses no editor. An editor that fails, saves an empty
  or oversized file or ends on a signal leaves the composer as it was, with a row that says why. It opens only where
  the composer takes keys: not on an approval card, in the tree or the session list, or while a session opens. The
  rules are in `docs/commands.md`.
- **A file by `@`.** Type `@` at the start of a word and a few letters of a path: the row under the composer offers the
  files of the work folder (`.gitignore` honoured, `.git`, symbolic links, named pipes, sockets and devices left out; a
  large tree is read only as far as a fixed bound, and the row says when the list is cut), `tab` writes the path in the
  text (`enter` still sends what you typed), `ctrl+n` and `ctrl+p` pick another match, `esc` closes the row. The path is
  plain text: what you send is the composer's text, a name that draws nothing is never offered, and tongs attaches no
  file content (the model reads the file with its own tool).
- **Earlier prompts.** `↑` and `↓` at the first and last line recall earlier prompts, including those of earlier chats
  in the same folder; `ctrl+r` searches them (`enter` takes one, `esc` puts back what you typed). The prompts are kept in
  plain text in a history file of the folder under the state directory (readable by you alone on Unix). A prompt of
  more than 4096 bytes is sent and not kept, and the newest 1000 are read back. `"history": "off"` in the config file
  reads and writes no file.
- **A call back when you are away.** In a terminal that reports focus, a turn that ends, and an approval card that
  shows (once while you are away, not again for the next card of the turn), ring the bell when the window is out of
  focus; `notify` in the config file picks `bell` (the default), `osc9` (a desktop notification, with fixed text) or
  `off`. `TONGS_REDUCED_MOTION` does not silence it. A terminal that reports no focus (Terminal.app, say) never rings:
  the window is read as seen. In tmux the reports need `set -g focus-events on`, and `osc9` does not
  arrive at all (tmux drops it without a word): use `bell` there. Focus reports are off while your editor has
  the terminal.
- **Thinking you can read.** While the model reasons, its text is drawn as it arrives: dim, italic, two cells in under one
  head row `· thinking 12s · ~340 tokens  ctrl+e all`, wrapped at words. There is no box and no frame of fixed height: the
  rows are the thought's own and grow with it, up to a room of ten rows on a terminal with more than 24 rows, four at 24
  or fewer, two at 12 or fewer, and none (the head row alone) at 6 or fewer. A thought longer than its room shows the one
  row being written under the head, and `ctrl+e all` (named on the head row and in the hint row) opens every row the screen
  has in place; the next press folds it (`ctrl+e fold`). The clock appears once a second has passed and is the one every live
  row reads. The token figure is about the text that has arrived, at four bytes a token, and is marked with `~` because a
  tokenizer and a language change the ratio; the server's own count is not used, since it arrives only when the turn ends.
  A thought with no text yet shows the clock alone. On a narrow terminal the token figure gives way first, then the
  clock, then the key, and the word stays; a figure is shown whole or not at all. When the thought ends it folds to one
  row in the scrollback, `· thought for 3s · ~340 tokens: Look at the failing test first. (+2 more)`, the row `line` mode
  writes, between the tool rows as they are, with no blank row around it; a thought opened with `ctrl+e` keeps all its rows
  under `· thought for 3s · ~340 tokens`. A reopened session shows the same figure, counted from the thought's text in
  the journal, and no clock, as before. `show.thinking` in the config file chooses: `full` (the default) is this; `line`
  is one row a thought, the line being written while it runs (`● thinking (12s) · ~340 tokens · Let me look at the
  failing test`) and its first line once it has ended (`· thought for 3s · ~340 tokens: Let me look at the failing
  test… (+2 more)`; the first line, because it is what the thought set out to do and the title of its entry in
  `/inspect`); `off` draws nothing (`true` and `false` in an older file are `line` and `off`). `/thinking` moves to the
  next value for this chat only. When the screen is short the thinking rows give up their rows first, before an approval
  card, the input line, the status rule and the tool rows. The whole thought is always in `/inspect` (`ctrl+x`). `ctrl+e`
  with nothing typed opens a thought cut by the screen's height in place, with every row the screen has, and the next
  press folds it (the hint row says `ctrl+e all` and then `ctrl+e fold`); with no live thought it opens `/inspect` on the newest
  one.
- **Approval before effect.** The card asks a question (`Run this command?  in ~/src/parser`, `Change this file?  src/lib.rs  +3`,
  `Call this MCP tool?  files · search`). A write or edit shows the diff it would make with line numbers, and a command shows
  itself; `y` allows once, `a` (the choice says what it covers, or a line above the choices where the row is too narrow)
  allows the same again without asking, for the branch you are on (that exact command; that tool writing in the work
  folder; that one tool of that MCP server), `n` rejects. A path that does not fit the card keeps its end, cut at a
  folder (`in …/parser/work`; `in …` where not even the last folder fits), and `v` shows it whole. Nothing is written or run before the answer, unless the mode
  (`edits`, `all`) or an allow rule of your config lets that call through (`docs/permissions.md`).
- **Lookups fold, read ranges show, and edits leave their change.** A `read` call with a line range shows it after the
  path with an en dash (`✓ read grep.rs:120–180`, 1-based inclusive); an open `read` shows the path plus the line count
  the tool reported in dim tone (`✓ read grep.rs  412 lines`), never a guessed number; and a `read` cut short by the
  tool's limits shows the range actually returned (`✓ read big.rs:1–2000`), live and when reopened from a journal.
  Consecutive successful calls of the same lookup tool (`read`, `list`,
  or `grep`) fold into one row (`✓ read ×3  tools/files.rs:1–80 · cx.rs · tools_suite/files.rs`), held at the top of the live
  region while the run is open and committed once when another tool, a failure, a thought, prose, an approval card, a
  notice, or the end of the turn closes it. A single call keeps its own row unchanged, repeated targets are listed once
  while `×N` counts calls, trailing targets drop behind ` +K` on narrow screens, and total time shows from 1 s.
  Every other tool (`shell`, `edit`, `write`, MCP, `todo`, memory) keeps one row per call, `ctrl+x`
  inspect keeps one entry per call, and `tongs run` keeps one plain line per call.

  A command of several lines (a heredoc, a script) is shown as lines, not as one row with each line break drawn as `␊`.
  The row's first line holds the tool, the command's first line and the time; the later lines stand under it, in the
  command's colour and each with its own indent, at most eight lines of the command in all, then one dim row
  (`… 12 more lines · ctrl+x shows all`). A line wider than the screen is cut with `…`, a trailing line break adds
  no row, and a control character is still drawn as its picture. `ctrl+x` shows the whole command, every line with its
  indent. The approval card for such a command puts each line on its own row, a line wider than the card wraps under
  its own indent, and nothing is cut but by the screen's height (`… N more lines · v shows all`); `v` shows the whole
  command and scrolls. A reopened session and the scrollback hold the same rows. Any other tool whose argument holds
  line breaks (a `remember` note, MCP arguments written over several lines) is shown the same way; `tongs run` keeps
  its one plain line per call.

  A call that is running counts its seconds in the place the finished row puts its time (`● shell cargo test  42s`, then `1m15s`), from the first second on, so a call that ends sooner flashes no number and the row
  does not move when the call ends. It holds for every tool (MCP included), for a `!` line and for the `connecting to`
  row of a model switch; a command of several lines shows its first line and `…` there, and the same in the title of
  its `ctrl+x` entry. The time is always dim; of a call that failed only the outcome is red (`! edit src/parse.rs  failed  4 ms`), and
  the name of the error is in the row under it. A `shell` command that failed has its last lines of output there (of an output that was cut, those after the cut), at most five, blank ones
  left out and long ones cut with `…` (the model reads what it always read). Where a command ended and left a job running, the row names the job (`[2] running · pid 41 · logs/shell-2.log`)
  while the chat is open. A reopened session does not: a failed command then has the job's line from the result among its last lines, and one that succeeded has no row, since the command may have printed
  the same words itself. An MCP call reads as its server, its tool and its arguments
  (`✓ files · search error recovery after a bracket  420 ms`; several arguments are `key: value` pairs, cut with `…`); `ctrl+x`
  has the tool's full name and the arguments as they were sent. The turn's own clock is on the status line (`working (42s)`, or the bare time while another row
  carries the ember; `waiting: first token (3s)`, `waiting: tool shell (42s)`, `waiting for your answer 9s` while a card is up), the stop on
  its way keeps counting it (`stopping… (42s)`), and a message queued behind the turn says how long it has waited
  (`queued 12s, sends when this turn ends`). `TONGS_REDUCED_MOTION=1` keeps every one of these counters: a number is
  not movement, and it turns on the second.

  Every successful `write` or `edit` commits its row with its `+a −r` size and its applied change beneath it—whether
  approved on a card or allowed in `edits` or `all` mode—indented without the card's bracket, with one context line
  above and below each hunk, at most 8 diff rows per call, and one dim row (`… N more lines not shown`; where that row would stand for one line, the line is drawn)
  when more lines were changed (the chat keeps no more of a change than it draws). Each row has one line number, the new one (the old one on a removed row), then `+`, `-` or nothing; a `⋮` row stands
  between two parts of the file that are not next to each other. On a terminal that draws the tints (true colour) the code of a language tongs
  knows wears its syntax colours, on the approval card too (a line longer than 4 KiB keeps one colour and has no mark on the changed word); elsewhere an added row is green and a removed one red. A tab is drawn as four spaces. It is `␉` and
  three spaces in every row when the diff holds a tab and also two or more spaces in a row, in the indent of a row or anywhere in a changed one, or when a removed and an added row have the
  same words and other blanks. Blanks at the end of an added row are always drawn (`␠`, `␉`), and on a removed row when the added row in its place ends otherwise. A carriage return is `␍`
  when not every row ends with one. A changed row writes a blank that is no plain space, and a letter that draws nothing, by its number (`\u{200b}`). Failed, rejected, or interrupted writes show no diff. The journal format is unchanged
  and does not store the before-bytes or applied diff, so a resumed session shows the edit row as before, with no size
  and no diff.
- **The reuse meter.** How many prompt tokens of the last request the server reused and how many it read again, as the
  server reported them. After every run the status line has the share kept (`99% cached`). The row with a bar and both
  counts is drawn under the answer only when reuse fell below its floor; `show.meter` `true` in the config file, or
  `/set meter true` for one chat, draws it after every run. `/stats` has the counts of each request. Each request also gets a verdict, which `tongs run` prints by name: `met`, `missed`,
  `displaced` or `unknown` when a stated reuse rule (`--reuse`) backs a floor; `no_floor` when none does, and
  `not_reported` when the server sent no counts. The chat's meter shows a request that fell below its floor with the
  cause.
- **The conversation is a tree.** `ctrl+t` opens it. Edit an earlier message and the conversation branches there;
  `r` asks for an answer again; `enter` switches to another branch. Each place shows the most the next request would
  read again ("reload up to 889"), and a row under the next run says what its first request really read again.
- **Sessions.** Every session is an append-only journal on disk, and it belongs to the folder it was started in.
  `ctrl+o` lists this folder's sessions and `tongs sessions` lists all of them with their folder,
  `tongs chat --session ID` opens one again where it stopped, and `tongs chat -c` (`--continue`) opens the one of this
  folder used last. A session of another folder is opened only on purpose, with `--here`.
  When the chat ends after a message, it prints `resume this session with:` and, on the next row, the command that
  opens the session again (`tongs chat --session ID`, with `--work`, `--config`, `--state-dir` and `--here` where the
  chat was started with them). A command wider than the terminal is continued with `\` at the end of the row (`` ` ``
  in PowerShell) so that copying the rows gives the command; the id is never cut.
- **Slash commands.** A line that starts with `/` and a word of letters is a command, not a message; `//` sends the
  text with one slash dropped (`//help` sends `/help`), and a path such as `/usr/bin` is a message.
  Type `/` and a list under the input line shows the commands, `/help` and `/quit` first (eight rows on a terminal of
  24 rows or more, five below that); `tab` writes out the one that matches, `esc` closes the list (beside a running turn
  `esc` is still the stop key, and the hint row says `esc stop`), and the next character brings it back. The idle hint row names two keys, `/ commands  ? keys`; with text in the
  input it names `enter` and the new-line key, and its right end has the mode, the model, the context and the share cached. A
  command that answers in the transcript is echoed above its card as typed, dim (`› /stats`); one that opens a menu is
  not, and `/new` says `new session · the old one stays in /sessions` in one dim row, once the new session is made (a
  session that cannot be made says why and leaves no such row). Typed alone, `exit`, `quit` and
  `:q` leave like `/quit` and `help` shows `/help`; `?` on an empty composer opens a short card of the keys (`/`, `ctrl+d`,
  `enter` and the new-line key, `ctrl+t`, `ctrl+o`, `ctrl+c`, `esc`, `shift+tab`, `ctrl+e`, `ctrl+y`; `tongs chat --help` lists them all), not the
  command card. Any other line is a message, as before. The rules are in `docs/commands.md`.

  `/mode`, and `/model` when the config file names more than one engine, answer with a menu over the status rule while the
  chat is idle. `↑` and `↓` move the cursor (`▸`; the mode or engine in force says `in use` at the end of its row) and
  stop at the first and the last option, `enter` chooses (what `/mode NAME` or `/model NAME` does, and the menu is gone),
  `esc` or `ctrl+c` closes it and leaves nothing in the transcript, and `shift+tab` still cycles the mode, which moves
  the cursor with it. `/mode` lists `all` only when the chat was started with `--allow-all` (or is already in `all`). These keys are the menu's while
  the input line is empty, and the hint row names them (`↑↓ move  enter choose  esc close`); once you type, the keys are the
  input's again and the menu stays until something is written, which puts it into the transcript, or `esc` is
  pressed, which leaves nothing of it.
  Each row of `/mode` says what the mode lets run and what it asks about. Each row of `/model` has the engine's model and
  host as the config file names them (the model the server reports at the one in use); an engine the file does not set up
  fully has its name alone, and choosing it says why. Where the row is narrow the sentence is cut, not `in use`.
  On a short terminal (a phone with its keyboard open) one priority shares the rows: the input line, the selected option
  and the status rule stay, the other options become a window with a `… N more` line above and below, the hint row and
  the menu's title go first, and under three rows only the input line is drawn. The cursor's row is the selected one, a
  band across the width where the terminal draws surfaces, in `/mode`, `/model` and `/theme` alike. `/theme` is the same
  menu: its title is `theme <scheme> (<dark|light>)` and its hint row says `↑↓ move  tab dark/light  enter choose  esc close`
  (`tab` flips dark and light; `esc` puts the palette back). The context's gauge is the hint row's `ctx (NN%)`, in the
  warn tone from 85 %; on a terminal too short for the hint row (under eight rows) the status rule's five-cell bar
  stands in for it.

  The other answers (`/help`, `/config`, `/stats`, `/mcp`, `/memory`, `/skills`, `/hooks`) stay in the transcript, where
  they are read and scrolled, and each opens with a dim head row that says what the card is. Under the echo of its
  command the head is the words alone (`speed of the last run and of this session`; on a narrow screen cut at a word
  with `…`); where a turn wrote rows between the command and the answer, the head names the command first (`/stats ·
  speed of the last run and of this session`; on a narrow screen the command alone), so the answer is still tied to what
  asked for it. When the screen has fewer rows than an answer has above the input, a dim line over the status rule says how
  many rows of it are above the top of the screen (`↑ 44 lines above`), until the next key. The session list (`ctrl+o`)
  and the tree (`ctrl+t`) count what they cannot show the same way, with `… N more` above and below.

  | command | what it does |
  |---|---|
  | `/help` | list these commands |
  | `/sessions` | open a saved session (ctrl+o) |
  | `/tree` | go back to an earlier message (ctrl+t) |
  | `/new` | start a new session; this one stays saved |
  | `/edit` | write the message in your editor (ctrl+g) |
  | `/compact` | summarize to free context |
  | `/model [NAME]` | switch the model |
  | `/mode [NAME]` | what may run without asking (shift+tab) |
  | `/mcp` | MCP servers and how each started |
  | `/memory` | notes that earlier sessions saved |
  | `/todo [change]` | the todo list; add TEXT, done N, drop N or clear |
  | `/jobs [action]` | background jobs; N shows a log, kill N or all stops |
  | `/skills` | skills loaded for this session |
  | `/hooks [trust]` | hooks that run; trust or untrust the repository's |
  | `/stats` | speed of the last run and the session |
  | `/server` | what the server reports now |
  | `/config` | settings in force and where each came from |
  | `/set KEY VALUE` | change what is shown, in this chat only |
  | `/theme [NAME]` | change the colours |
  | `/thinking` | show reasoning whole, in one row or not at all |
  | `/inspect` | look through the reasoning and tool runs (ctrl+x) |
  | `/quit` | leave the chat (ctrl+d) |

  Loaded Agent Skills can also be invoked directly as `/<name>` or `/<name> <text>`, which sends a user message asking
  the model to use that skill (a built-in command always wins on a name clash, and `//<name>` sends `/<name>` as plain
  text). When skills are loaded, the first screen shows their count in one dim start row (`skills: 5 (2 project)`); a skill that was skipped (a broken link, a
  missing SKILL.md, a malformed header) is counted in the same row (`skills: 5 (2 project, 3 skipped: /skills)`) and
  named, with its reason, by `/skills`, not in a row each.
  When lifecycle hooks are configured, the first screen shows their count the same way (`hooks: 3 (2 before tools, 1 at stop)`),
  and `/hooks` lists each hook with its event, matcher, command, and whether it failed in the last run (`docs/hooks.md`).

- **The todo list.** For work of three or more steps, or when you ask for a list, the model keeps a short checklist with
  one tool, `todo`: it sends the whole list each time (at most 20 items of at most 120 characters, one item `doing`) and
  gets back one line of counts. You own the list too: `/todo` shows it with numbers, and `/todo add TEXT`,
  `/todo done N`, `/todo drop N` and `/todo clear` change it between runs (the model is told once, at the end of your
  next message). The tool changes nothing outside the session, so it asks in no mode, `plan` included.
  - **Live.** While a run is going and the model has written or confirmed the list in that run, the checklist stands
    just above the status line, at most five rows: `✓ 2 done` (the done items in one row), the item being worked on (the
    one row in the text tone; its mark is the ember when no other live row holds it, and still otherwise), the pending
    items, and `… N more` when they do not all fit. The rows are plain: no band, no box. The checklist gives way before
    everything else in the live region: on a terminal of 12 rows or fewer only the doing row is drawn, of 6 or fewer
    nothing, and it never takes the streaming answer's last row. While an approval card waits for you the checklist is
    not drawn (the card is the one thing to read); it comes back with the run. `show.todo: false` hides it.
  - **Every end.** When the run ends, for any reason, the checklist leaves in the same frame and at most one dim row
    stays in the transcript: `✓ todo  4/4 done` (unless the tool's own last row said it), `todo: 2 left` when the model
    ended the run with items not done, or `todo: stopped at "…" · 2 left` when anything cut the run off (your `esc`, a
    length or turn limit, a stream or engine failure). The word is `stopped`: no mark that reads as activity. A call
    that changes the list writes its own row, `✓ todo  1/4 done · doing: …`; the same list again writes none.
  - **Resting.** A list carried into a later run, a reopened session or another branch is never drawn as a checklist.
    When a run starts with items left, one dim row says so: `todo from before: 2 left · /todo shows · /todo clear drops`.
    `/todo` draws the item that was `doing` as paused: `2 ● fix the bound (stopped)`.
  - **Off, and the nudge.** `"todo": "off"` in the config file takes the tool out of every request, which is then the
    one a session without the feature sends, and every part of the list off the screen. `"todo_nudge": "once"` asks
    the model once more when it ends a run with items left (one dim row, `todo: 2 left · asked the model once more`);
    it is off until what it does to a run is measured.
- **Compaction and the context meter.** The status line shows the prompt the server counted for the last request
  (`44k ctx`; with the engine's window known, `44k/131k ctx (33%)`). `/compact` asks the engine
  for a summary of the earlier turns and keeps the last turn whole, answered or not (of a tool loop stopped or refused with results unread, the prompt and the last round; near a full window more is kept, so that the summary has room): one new journal entry holds the
  summary, the transcript keeps every row, and the next request is the system text, the summary and the turns after it.
  After the server refused a request as too long (`context_full`) it summarizes the turns before the one that did not
  fit and leaves that one unfinished; a row says so, and the next message goes on from it. It changes nothing when the
  summary cannot be had (the engine failed, the answer was empty, a tool call or cut short, or you pressed `esc`), or
  when nothing stands before the turn that did not fit: a row says which. With the window known (`context` in the
  file, else what the server declares at `/props`), the chat also compacts by itself between turns once the prompt is
  at `compact_at` percent of the window (75 when the file says nothing), and a run compacts its own long tool loop at the
  same line; see `docs/config.md`, "The config file". Details are in
  `docs/commands.md`.
- **Speed.** A turn ends with `done in 17s · 142 tok/s · pp 2.1k tok/s`. Each
  part is a figure with a named source, and a part that was not measured is left out, never shown as zero. A turn under
  a second says its line too when it measured a rate that is not a sample (`done in 0.4s · 224 tok/s · pp 3.7k tok/s`,
  the time in tenths of a second or in milliseconds); one with no rate, or only samples, says nothing, as before.
  - `142 tok/s` is how fast the model wrote. A rate the server reported (the `timings` of `llama-server` and
    `bloomery-serve`) is shown as it said it. Where the server reported none, tongs divides the tokens the server counted
    (`usage`) by the time between the first and the last piece that arrived, when that is at least 250 ms, and marks the
    result with a tilde, `~142 tok/s`: it is the rate seen from here, network included. No count, or a span under
    250 ms, gives no rate.
  - `pp 2.1k tok/s` is how fast the server read the prompt, over the tokens it computed (not the ones it reused). Only a
    server can say it, so no tilde form exists: with no `timings` the part is absent.
  - `first token 0.4s` is the time from the request being sent to the first piece of text, reasoning or a tool call. It is in `/stats`; the
    line has it where `show.speed` is a list that names `first_token`. `tongs run` says it in its summary.
  - A rate over too few tokens is a sample, not a rate: a decode rate over fewer than 32 completion tokens and a prompt
    rate over fewer than 100 computed prompt tokens are left off the line (a short tool call would print a rate that says
    how short the call was). A run's rates are judged on their sums over all its requests, so two short requests can
    make a rate. `/stats` and `--json` keep the value and mark it (`(sample)` on the card, `decode_sample` and `prompt_sample` in the JSON).
  - A turn of several requests (a tool call makes two) shows tokens over time summed over its requests, and the first
    request's wait, which is the one you sat through. Under 60 columns the speed parts are left out and `done in` stays.
    The chat shows no rate while a turn streams: tongs counts no tokens as they arrive, and a guess would not be a
    measurement.
  - `/stats` lists each request of the last run (`request 1: took 55s · read 4.3k new, 0 reused · wrote 37 tokens ·
    47.2 tok/s · pp 2.1k tok/s · first token 0.4s`: the time, the prompt tokens read new and those reused from the
    engine's cache, the tokens written, then the speed parts above) and the session's totals (`total 55s · …`). A row
    that does not fit breaks between figures, never inside one. `tongs run` adds the same parts to its summary
    line, and `--json` adds a `speed` object to the `result` and to each `turn_ended` event (`decode_tps`,
    `decode_source`, `decode_sample`, `prompt_tps`, `prompt_source`, `prompt_sample`, `first_token_ms`; a figure not
    measured is `null`, a source is `server` or `clock`). The figures are kept in the journal entry, so a reopened session still has them.
- **Permission modes.** The screen always says how much the chat may do without asking, beside the model under the input line (`docs/permissions.md`): `ask` (the default), `edits`
  (file writes and moves inside the work folder run), `plan` (no call of the model's that changes anything runs; it is
  told and you are not asked) or `all`. Your own `!` lines and `/model NAME` are not the model's calls: they run in
  every mode. `shift+tab` goes `ask`, `edits`, `plan`, `ask`; `/mode NAME` sets any, and `--mode NAME` (command-line flag
  only) sets the starting mode of a chat. `all` needs `tongs chat --allow-all` (either `/mode all`, or `--mode all`
  beside `--allow-all`) and is never entered by a key. The `/mode` menu lists `all` only then. A switch is written to the session at once, or when the run or move that
  holds the session ends, so a reopened one is in it (a session left in `all` is in `all` again only if the chat is
  started with the flag; otherwise `ask`). A write or a move into `.git`, the config file or the state directory (or a
  move of a folder that holds the config file or the state directory) asks in every mode but `all`. `tongs run PROMPT`
  takes its mode from `--mode` and refuses what would ask (see `docs/run.md`, "Scripts and CI"). See `docs/permissions.md`.
- **Shell lines.** A line that starts with `!` runs as a command in the work folder, with no approval and no model turn;
  the model reads what it printed with your next message (so `!env` shows your environment to the model too). `esc`
  stops it. A space before the `!` sends the line as a message. It runs in every permission mode, `plan` included: the
  modes judge the model's calls, not your own command. See "The shell line" in `docs/commands.md`.
- **Background jobs.** What a command leaves running (`!npm run dev &`, or a model's `cmd &`) runs on as job [N] instead
  of being stopped, and a model's call can ask for one with `run_in_background`. Its output goes to the session's
  `logs/shell-N.log`. When a job ends, the transcript gets a row, between turns too: `[3] done · exit 0 after 2m 3s`, or
  `40s` under a minute; a failure is in the warning tone and keeps its name at the end, `[4] failed · … (job_ended)`; a
  job kept from what a line left running (`!npm run dev &`) has no exit of its own, the line's shell having exited
  already, and its row reads `[3] ended after 2m 3s`. A model's job is told to the model at its next request, and a chat
  whose turn has ended starts a turn for it once the composer is empty; your own `!` jobs never wake it. The note the
  model is told is a dim row under the end row, `· note: told the model [3] exited 0 after 2m 3s: npm test (log:
  logs/shell-3.log, 40 lines)`, a row for each job the note names, the log by its folder and file; the journal keeps the
  whole note, with the log's full path and its last lines. A model's job line in a chat ends with `You are told when it
  ends, in a new turn if yours has ended, so do not sleep or poll for it.`, so it ends its turn rather than wait. A
  job's start is a dim row, under the call's card or in the transcript for a `!` line: `[3] running · pid 4242 ·
  logs/shell-3.log`. While jobs run, the status rule counts them (`2 jobs`) and a row above it names each, at most
  three, with its time and its log's last line (`● [3] npm run dev · 1m12s · Listening on :3000`), then `… N more ·
  /jobs`. A new last line reaches the row as it is printed, at most four times a second, not at the row's next second;
  the last of a burst reaches it a quarter second after the one before it at most. A narrow screen drops the last line,
  then the command; a screen of 6 rows or fewer draws no row. The mark is the ember while a run works and a still `●`
  otherwise (`NO_COLOR` and reduced motion as for the other live rows). `show.jobs: false` hides the rows and keeps the
  count. `/jobs` opens a list of the session's jobs (`↑↓ move  enter follow  x stop  esc close`; on a screen too narrow for
  the keys beside the title, on the row under it): `enter` follows a job's log, its last 16 KiB read again once a second
  (`esc back`, kept where a long command is cut to make room, dropped where even 12 columns of title would not fit
  beside it); `x` says `x again to stop [3]` and a second `x` within a second stops it, as `ctrl+c`'s quit asks twice;
  unanswered, the question goes after that second. `/jobs 3` shows the end of a log, `/jobs kill 3` or `/jobs kill all`
  stops jobs, during a turn too. While the model's `shell` call runs, the hint row says `esc stop  ctrl+b background`,
  and `ctrl+b` moves the call to the background: the call returns at once with the job's line alone, `[1] still running in
  the background: pid …, log ….`, and the command runs on as a job, its output so far at the head of its log (not in the
  result) and its own exit the job's end. `ctrl+b` acts only where the hint row names it: with text in the composer, a
  queued message or a view open it does nothing. Under tmux, whose prefix is `ctrl+b`, press it twice (tmux's default
  `send-prefix` passes the second one on). A `!` line is not moved; `!cmd &` keeps what it starts. The session's jobs
  stop when the chat quits or moves to another session, except those the model started with `keep`; the first `/new` or
  opening of another session with jobs running names them (`— ask again to stop them and leave this session`), as the
  first quit does.
- **MCP tools.** The servers under `mcpServers` in your config file start with the chat, and the model can call the
  tools they list; every call asks first, like a command does. A server that cannot start is a named row in the
  transcript and the chat goes on without it; `/mcp` shows how each one started. Servers come only from your config
  file, never from a folder you open. `--no-mcp` starts none. `tongs run PROMPT` starts them too. See `docs/mcp.md` and
  `docs/config.md`, "The config file".
- **A project file.** A new session reads `AGENTS.md` from the work folder, or `CLAUDE.md` where there is no
  `AGENTS.md`, and adds it to the system text, after the built-in text; see `docs/model-context.md`, "What the model is told", and `docs/run.md`, "The first hour".
- **Stop anywhere.** `esc` stops a run. The text that had arrived stays in the journal, and your next message carries it:
  the model reads the answer as far as it got, a line saying you stopped it, and your message. `r` on the node in
  `/tree` sends the stopped request again instead. A tool call the stopped answer had begun is not carried; the model is
  told it did not run. A tool call that was running is ended and the model is told it was cancelled. On an approval
  card `esc` rejects that one call and the run goes on; `ctrl+c` stops the run. `ctrl+d` quits at once on an empty
  composer, unless jobs run: then the first quit names them (`there are running jobs: [3] npm run dev — quit again to
  stop them and leave (jobs_running)`) and the next one leaves. `ctrl+c` on an idle chat with an empty composer says `ctrl+c again to quit` on the hint row, and a second press
  within a second quits (any other key, or a paste, takes the question back); with text in the composer it clears the text, and in a
  menu or a view it closes only that menu or view. The hint row of an approval card says `←→ choose  enter confirm  esc
  reject`. `ctrl+y` copies the answer so far, or the last one, as an OSC 52 sequence and says so in a dim row (`asked
  the terminal to copy the answer · 17 characters`); with no answer yet it rings the bell and the row says `nothing to
  copy yet: no answer has been written`.
- **`tongs run`**: `tongs run "PROMPT"` runs one task with the chat's tools and nobody to ask, for scripts and CI (see
  `docs/run.md`, "Scripts and CI"). `tongs run --script FILE` runs a script, one line of counts and a verdict per model turn, for
  checking a server's cache behaviour, and `tongs run -p "TEXT"` runs one prompt with no tools.
- **A config file.** Name your servers once and pick one with `--engine NAME`; see `docs/config.md`, "The config file".

Checked against llama.cpp's `llama-server` and [bloomery](https://github.com/midagedev/bloomery)'s `bloomery-serve`.
