# Permission modes and rules

`tongs chat` and `tongs run PROMPT` decide each tool call in one place, `ApprovalGate::judge_under` in `tongs-core`, and
the order is written there once. This page says what that order does for you: the four modes, the keys and commands that
switch them, what the journal keeps, the allow and deny rules of the config file, and what a run with nobody to ask does
instead of asking.

A mode or a rule is not a sandbox. A rule matches the text of a call; a command you allow runs as you, with whatever
reach you have. The work folder is a limit on paths, not a jail (`docs/design.md` §7.4). Two things follow in the
sections below: an allow rule with an open pattern allows every argument (read "Rules in the config file"), and a deny
rule is best effort (it names the ways around it). What does hold a command is the operating system: the `shell`
tool's commands run in a sandbox that limits where they can write ("The sandbox", the last section), whatever the mode.

## The four modes

| mode | what runs without asking | what happens to the rest |
|---|---|---|
| `ask` (the default) | a read inside the work folder | everything else asks, showing the exact command or path |
| `edits` | the above, and a file write or move inside the work folder | a command, an MCP call and anything else still ask |
| `plan` | a read inside the work folder | a call that does more than read is answered to the model, not run, and you are not asked |
| `all` | everything else | a change of a frozen path asks, and a call that a hook says to ask about |

"More than a read" is the tool's own declared effect (`Effect`), never a list of tool names: a write, a move, a
network call, a process, a page opened in a browser, a host effect and an MCP call are each more than a read. A path outside the work folder is
refused as `outside_work_folder` in every mode, before any of this, with two exceptions: `read` of one existing file, and `write` or `edit` of a temporary file.

**`read` of a file outside the work folder** is judged as `cat` in the shell would be, since a command can read that file
anyway. `ask` and `edits` ask, and the card names the place the path leads to, links followed; `all` reads it; `plan`
refuses it as `plan_mode`; `tongs run PROMPT` with nobody to ask refuses it as `needs_approval`. An "always" covers that
one file. A deny rule for `read`, for `shell`, or for `shell(cat *)` refuses it, and an allow rule for `read` does not
grant it. A deny rule that names one file, `shell(cat /etc/hosts)`, is tried against the path as the model wrote it and
as its links resolve. A `pre_tool` hook that denies `shell` alone does not cover such a read: match `read` too. `list`,
`grep`, `write` and `edit`, a folder, a file that does not exist and anything under `/proc` or `/dev` stay
`outside_work_folder`: `read` runs inside tongs, where those two name what tongs itself holds. So the refusal tells the
model whether a file outside exists, in every mode, though not what it holds. To open a whole folder, use
`--add-dir PATH:ro`.

In `plan` mode the call gets a named refusal as its result, `plan_mode`, which tells the model to describe what it
would do and wait. The turn goes on; the transcript row for the call reads `plan mode`.

**`write` and `edit` of a temporary file.** In the sandbox, the session's own temp folder (`$TMPDIR` of its commands) is
written as the work folder is: `edits` and `all` run it, `ask` asks. The refusal of any other place outside names that
folder. With no sandbox (`--sandbox off`, or a machine that cannot enforce one), the two tools reach the machine's temp
folder, `$TMPDIR` (else `/tmp`) where that folder exists, since a command can write there anyway. Other programs use that folder, so `ask` and `edits` ask;
`all` runs it; `plan` refuses it; `tongs run PROMPT` with nobody to ask refuses it as `needs_approval`. An allow rule for
`write` or `edit` does not grant it. A link there that leads elsewhere is refused, and a state directory or config file of tongs's in
it is protected as in the work folder: `ask` and `edits` ask with no "always", `all` does not ask. An "always" for such a write covers
that tool in the whole temp folder. Frozen patterns speak of the work folder and do not hold there, a hook cannot move a
write there, and a run's `changed` list and its stop checks leave temporary files out. Reading there is a read outside the work folder, above.

## Notes: `remember` and `forget`

When memory is on (the default; `docs/model-context.md`, "Memory"), the model has two more tools, `remember` and `forget`, which add
and remove one line of a notes file under the state directory. Each call is one effect of its own kind, a note saved or
removed, and the modes judge it as a file write:

| mode | a call to `remember` or `forget` |
|---|---|
| `ask` | asks: the card shows the line and the file |
| `edits` | runs without asking, as a file edit does |
| `plan` | refused as `plan_mode`, nothing written |
| `all` | runs |

- **No "always".** The card offers `y` and `n` alone: each call names its own line, so an "always" would cover lines
  nobody read.
- **No rule.** The names `remember` and `forget` are not names an allow or a deny rule may use (the built-in tools'
  names are the ones a rule can name); the mode decides. In `tongs run PROMPT` a call that would ask is refused as
  `needs_approval`, and the refusal names `--mode edits` and `--mode all` as the ways.
- **Not a change of the folder.** The files are outside the work folder, so a note is not in the `changed` list of a
  run's summary or result; the events carry it as an effect of kind `memory` (`act`, `scope`, `file`, `text`).
- **Who can write the files.** The model's commands cannot: the sandbox lets a command write the work folder and its
  temp folder only (and the folders `--add-dir` grants for writing), and the state directory is not in either; the file
  tools write only the work folder, the folders `--add-dir` grants for writing and the temp folder (above). Where the state directory lies inside the work folder it is a protected place (`tongs
  state`), and the sandbox cannot keep a place there read-only (`sandbox_protected_inside_write_root`, below). The
  notes are read once, when a session is created: a line a model saves reaches the next session, not its own.

## The todo list: `todo`

When the config file's `todo` is on (the default), a session with tools lists one more, `todo`, with which the model keeps
a short checklist (`docs/chat.md`, "The todo list"). A call changes nothing outside the session: it sends the whole list
and gets back one line of counts, so its plan lists no effect. It is neither more than a read nor a write.

| mode | a call to `todo` |
|---|---|
| `ask` | runs without asking |
| `edits` | runs without asking |
| `plan` | runs without asking: writing down what it means to do is what planning is |
| `all` | runs |

- **No card, no "always".** Nothing is asked, so nothing is remembered for the branch.
- **No rule.** `todo` is not a name an allow or a deny rule may use; no rule is needed, since the call asks in no mode.
- **The person's changes** (`/todo add`, `done`, `drop`, `clear`) are yours, as a `!` line is: they are not the model's
  calls, they ask in no mode, and they are refused while a run is going.
- **Off.** `"todo": "off"` in the config file: a new session does not list the tool, so there is nothing to judge, and
  `/todo` says the list is off.

## Switching

- **`shift+tab`** cycles `ask`, `edits`, `plan`, `ask`. It never enters `all`; from `all` it goes to `ask`. It is the
  chat's key, not the composer's: with the `@` row or the history search (`ctrl+r`) open it still moves the mode and
  changes nothing of the row, the search or the text (plain `tab` still writes the picked path).
- **`/mode NAME`** sets any of the four. `/mode` alone lists them and marks the one in force.
- **`--mode MODE` at start (command-line flag only):** `tongs chat --mode <ask|edits|plan|all>` starts the chat in that
  mode (`--no-tools` excludes `--mode`). The config file has no `mode` key and cannot set a starting mode. On a
  reopened session (`--session`, `-c`), `--mode` overrides the session's saved mode.
- **`all` has one gate:** the chat must have been started with `tongs chat --allow-all`. Without the flag, `/mode all`
  is refused with a row that names `--allow-all` as the way out, and `--mode all` is refused before the chat starts (exit 64). `--allow-all` alone
  only permits the choice: without `--mode`, a new chat still starts in `ask`, and the config file cannot permit `all`.
  Starting with `tongs chat --allow-all --mode all` opens directly in `all`, shows `mode all` on the first frame, and
  records the mode in the journal before the first judged call. A session opened inside a running chat (`ctrl+o`, `/new`)
  keeps the mode the chat is in. One session is the exception when `--mode` is not given: a session that was left in
  `all` and is reopened (`--session`, `-c`) in a chat started with `--allow-all` is in `all` again, and the chat says so
  (a start row). Without the flag it comes back in `ask` (`mode_downgraded`).
- **The screen always says the mode, in words.** It stands beside the model on the row under the composer: `ask`, `edits`, `plan`,
  and `mode all` with `all` bold and in the warning colour. Where that row has no room for it, or the terminal is under eight rows and has no
  such row, it is the right end of the rule above the composer: `mode ask`, or the word alone (`ask`) on a row narrower than 40 cells. There the
  mode word comes first, the words at the left are cut to fit beside it, and the breadcrumb takes what is left. The one exception is an approval card's
  question, when the terminal is too short for the card and the question is on that row: the question is read whole
  and the mode word gives way.
- **A chat with no tools** (`--no-tools`) has no mode: the screen shows none, `shift+tab` rings the bell and
  `/mode` says so. The rows about a wide work folder (`work_folder_is_home`, `work_folder_is_root`) are about what mode
  `edits` writes unasked, so such a chat shows none.
- **A switch applies from the next call.** A call already running is not touched, and an approval card already open
  stays a question: you answer it as it was asked. The calls after it are judged under the new mode.

## What the journal keeps

A switch is a `policy` entry of the session's journal, `{"mode":{"mode":"plan"}}`, written when the mode differs from
the last one recorded.

- **At the switch.** `shift+tab` and `/mode` write the entry into the session on screen at once, when nothing holds the
  session. While a run or a move holds it the switch waits and is written when that ends. What you type while the entry
  is written waits for it (a few milliseconds) and goes on.
- **At the quit.** A chat that is quit while a switch waits writes it before it ends: the quit stops the run, the run's
  end starts the entry, and the chat ends when the entry has been written. The write has the grace a move has, so a
  chat does not hang on it.
- **Before the first call a session judges.** A session that comes on screen under a mode other than its record (one
  opened with `ctrl+o` or `/new` in a chat in `edits`, say) gets its entry before the first call judged in it, so the
  journal says which mode every call ran under.
- **If the entry cannot be written** the switch still holds for this chat, and a row says so by name
  (`mode_not_recorded`: a session reopened later may start in the mode it had before). A chat that ends says it on the
  way out in the same words, and only in two cases: the write failed, or it did not end within its grace after the
  quit and was dropped. A third is the one the chat does not wait for: **a tree read is out** when the chat is quit. A
  read has no grace and cannot be cancelled, so the chat ends at once and says `mode_not_recorded` for the switch.
  Nothing else drops a switch without a word: each path that ends a chat writes the entry or says it was not written.

Which mode a session is in when it opens:

- **The session the chat starts with** (`--session ID`, `-c`) is put back in the mode it was left in unless `--mode`
  overrides it, and a row says so
  when that is not `ask` (a dim row, not a refusal: `this session was left in mode edits and is in it again — shift+tab or
  /mode changes it`). A session left in
  `all` is in `all` only if this chat was started with `--allow-all`; otherwise it is in `ask` with a row
  (`mode_downgraded`). The downgrade is not a switch and nothing is written for it: a call judged in that chat writes
  `ask`, and a chat with no call leaves the journal at `all`, which `--allow-all` brings back.
- **A session opened inside the running chat** (`ctrl+o`, `/new`, a branch move) keeps the chat's current mode, whatever
  that session recorded, and gets its record by the rule above.
- **A session that never recorded a mode** goes on in the mode the chat is in. A tongs built before modes does not know
  the entry and refuses such a journal as it refuses any policy event it does not know.

## Your own commands and `/model`

A mode, a rule and a protected place judge the calls the model makes. A `!` line and `/model NAME` are yours, so none of
them judges either, in any of the four modes:

- **A `!` line runs in `ask`, `edits`, `plan` and `all` alike**, with no card and no refusal: you typed it, as you would
  in your own terminal, and the sandbox ("The sandbox", below) does not hold it. It runs in `plan` too, since `plan` keeps the model from doing more than read and does not keep
  you from running a command. A deny rule does not bar it and neither does a protected place (`!echo x > .git/config`
  runs): both are a guard against the model's slip, not against you. What it prints is read by the model with your next
  message in every mode, `plan` included. A `!` line queued behind a turn runs in whatever mode the chat is in when its
  turn comes. (`docs/commands.md`, "The shell line".)
- **`/model NAME` works in every mode and leaves the mode as it was.** It asks no card. The session's calls after the
  move are judged under the same mode, rules and protected places, since the tools and their gate belong to the chat and
  not to the engine: a session in `plan` that moves to another engine is still in `plan`.
- **A switch of the mode made while either is out** waits for it, as it waits for a run, and is written when it ends. A
  chat that is quit meanwhile ends the command or the connection first, then writes the switch with the grace a move has,
  then ends. A `command` entry and an `engine` entry are not modes: a reopened session is in the last mode that was
  recorded, whatever entries follow it.

## Rules in the config file

```json
{
  "permissions": {
    "allow": ["read", "shell(git status)", "shell(cargo test *)", "mcp__files__search"],
    "deny":  ["shell(rm *)", "mcp__files__*", "write"]
  }
}
```

A rule is one string, at most 200 characters:

| rule | matches |
|---|---|
| `read`, `list`, `grep`, `write`, `edit` | every call of that tool in the work folder; a deny rule, every call |
| `shell` | every `shell` call (a deny rule only: as an allow rule it is refused, since it would allow every command) |
| `shell(PROGRAM ARG ARG)` | a command that is exactly those words |
| `shell(PROGRAM ARG *)` | a command that starts with those words, anything after them |
| `shell(*)` | any command, as long as it has no operator (below) |
| `mcp__SERVER__TOOL` | that tool of that MCP server |
| `mcp__SERVER__*` | every tool of that server |

The `*` of a shell pattern is only ever the last word, standing alone. There is no other wildcard and no regex. The
pattern's words are separated by one space and compared literally with the command's words; a doubled space, an
operator or a control character inside a pattern is refused when the config is read.

**An open pattern allows every argument.** `shell(git diff *)` allows `git diff --output=FILE`, which writes a file,
and `shell(cat *)` allows `cat /etc/hosts`, which reads outside the work folder. A rule matches the words, not what the
program does with them. The exact rule (`shell(git diff)`) is the safe form: it allows that command and no other.

**An allow rule reads a command the way `sh` does, and turns away what `sh` would read differently, so the call asks.**
`sh` splits words at the ASCII space only, so a command is matched by splitting at the ASCII space. A command with any
other Unicode whitespace (a no-break space, an em space, a line separator), or with an invisible or direction-changing
character (zero-width, bidirectional control, a byte-order mark), never matches an allow rule: `git\u{a0}status` is one
word to `sh`, and it is not `shell(git status)`. The same goes for an operator: `;` `&` `|` `<` `>` `` ` `` `$` `(` `)`
and a backslash, and any control character (a line break, a tab), anywhere in the command, a quoted one too:
`git status && rm -rf x` is not `shell(git status *)`.

**A deny rule is best effort, not a sandbox.** It goes the other way and over-approximates on purpose: it matches a
command when any part between operators fits, words are split at any Unicode whitespace, and a backslash inside a word
is removed (`r\m x` is `rm x`), so `shell(rm *)` also catches `echo hi; rm -rf x`. It cannot know what a program does,
so it does not stop: a wrapper that runs another command (`sh -c 'rm x'`, `env rm x`, `xargs rm`, `sudo rm x`), the
program by a path (`/bin/rm x`, `./rm x`), quoting that changes the word (`'rm' x`, `"rm" x`), or another program that
does the same thing (`find . -delete`). Keep what must never happen out of reach of the account that runs the chat; a
deny rule is a guard against a model's slip, not against an attacker.

`"deny": ["write"]` refuses the `write` tool and nothing else: `edit` and `shell` (`echo x > file`) still change
files. To refuse file changes, deny `write` and `edit` and read the `shell` paragraph above for what remains. A rule
that names `move` or `page`, tools up to 0.1.4, is refused by name (`rule_gone_tool`): the model moves a file and opens
a page through `shell` now, and a `shell` rule covers it.

**A rule that names no tool this chat has gets a row.** After the MCP servers have started, a rule for an MCP tool that
no server registered, or `mcp__SERVER__*` for a server the config does not list, is said at the start of the chat as
`rule_matches_no_tool`: a deny rule's row says it protects nothing, an allow rule's that it allows nothing. The chat
still starts. A rule for a tool of a server that is listed but failed to start (or was cancelled) has no row of its own:
the row of the failed start (`mcp_start_failed`) says the server's tools are not there, and a second row would say the
same twice. This holds for an exact rule (`mcp__files__read`) and for `mcp__files__*` alike.

**A rule that does not parse stops the chat before it starts**, with exit code 78 and a line that names the config
file, the rule's place (`permissions.allow[2]`), the rule as written (cut to one line) and the column of the fault:

```text
config_bad_rule: /…/config.json: `permissions.allow[1]` is not a rule — rule_unknown_tool: rule "reed" column 1: …
```

`tongs config` prints the counts and the rules as written (`allow_rules`, `deny_rules`, `allow.N`, `deny.N`). `tongs
run -p` and `--script` have no tools and use no rule, but they read the same file, so a bad rule is refused there too;
`tongs run PROMPT` uses the rules as the chat does.

## The order

Stated once, here; the first step that applies decides. `ApprovalGate::judge_under` is where it runs, and the tests in
`crates/tongs-core/tests/tools_suite/` (`modes.rs`, `protected.rs`) and `crates/tongs-core/src/tools/approval/` name each step.

1. **A deny rule matches:** the call is refused as `denied_by_rule`, naming the rule. The model is told which rule and
   not to repeat the call; the transcript row reads `denied by rule`. Nobody is asked, in any mode.
2. **The mode is `plan` and the call does more than read:** refused as `plan_mode`. This outranks an allow rule and an
   earlier "always".
3. **A protected path:** a write whose target is a protected path asks,
   in `edits`, `ask` and under an allow rule alike. Frozen paths (`--freeze` / `permissions.frozen`, card reason
   `protected: frozen path`) ask in **every** mode, `all` included; all other protected places (`protected: .git`,
   `protected: tongs config`, `protected: tongs state`, `protected: repository hooks`) ask in every mode except `all`.
4. **An earlier rejection:** a "reject always" the host recorded in this gate refuses the call. It outranks an allow
   rule. It is held in the gate's memory only: it is not written to the journal, and a gate that is built again (a
   reopened session, a move to another branch) does not have it.
5. **An allow rule matches:** the call runs. A `shell` rule covers a call's `run_in_background` job, which the end of
   the session stops, but not one with `keep: true`, which outlives tongs: that one goes on to the next step.
6. **The mode:** a call whose effects none asks under the mode runs.
7. **An earlier "always"** you gave on this branch covers the call (a grant is a `policy` entry of the journal, and a
   gate holds those on the active path). A `shell` grant is for the command and how it runs: `process:CMD` in the foreground,
   `background:CMD` as a job, `kept:CMD` as a job kept past tongs; one does not cover another.
8. **You are asked.**

A refused call is the model's next input, not the end of the turn. The call's event records why it ran
(`allowance`: `by_rule` with the rule, or `by_mode` with the mode, beside the older `by_policy`, `once`, `granted` and
`always`).

In `tongs chat` a card offers `y` (allow once), `a` (allow always, when the call has one) and `n` (reject this call);
the `n` is for this call only. A "reject always" is an answer a program that embeds `tongs-core` can give; the chat's
card has no key for it, so step 4 matters to library hosts.

**Where a card offers `a`.** Only where all of this is on the screen uncut: every row of the command and its folder, or the whole
path, or the server and the tool; every warning (a hook's reason, a protected path, a job the call stops or leaves running);
and the whole `a always allows …` line. Only the lines of a change, and the arguments of an MCP call, may be cut. Otherwise
the card offers `y`, `n` and `v`, and `a` does nothing. In the whole view the same holds for the rows in view, so `a` comes and goes
as you scroll, and the one-row card never offers it. A warning stands above what it warns of, and where a small card has to cut one,
the row that counts what is missing says `with a warning`.

A command and a path are shown with every space they have. A tab is drawn as `␉`. A space is drawn as `␠` where it could
not be seen: at the end of a line, before the first word of a path, or where a row ends inside a run of two or more. Any
other blank (a no-break space, a wide space) and any letter that draws nothing (a zero-width space) is written by its
number, as in `Client\u{a0}A`, for it would pass for another name. The reason a hook gives, a thought and what a command
printed are text to read, not to decide on letter by letter: they wrap at their words and carry no such sign.

## Headless: `tongs run PROMPT`

`tongs run PROMPT` has the same gate, the same four modes (`--mode ask|edits|plan|all`; the default is `ask`, as the
config file has no mode key and a script that does more than it was told is the worse failure) and the same rules, and
step 8 is the only difference: **nobody is asked**. A call that would reach step 8 is not run and not held; the host's
approver answers a rejection that carries the refusal, and the model reads it as the call's result, after the word
`rejected:` that the wire puts before a host's reason:

```text
needs_approval: write notes.txt asks, and `tongs run` has no one to ask — run with --mode edits, --mode all, or an allow rule for write
```

The text names the ways that would let that call run, and leaves out the ones that would not: `--mode edits` only for a
call the mode covers (a file write or move, not a command), an allow rule only where one can match (a command with an
operator has none; `shell(<command>)` is the exact form for one that has), and for a call at a protected path (`.git`,
config, state, repository hooks) or of a host effect only `--mode all`. For a `read` outside the work folder the ways are
`--mode all` and `--add-dir FOLDER:ro`. A call touching a frozen path (`--freeze` /
`permissions.frozen`) is refused in **every** mode including `--mode all` with
`frozen: <path> is read-only in this run` (rendered as `⊘ … frozen`) and no override hint. The run goes on. As after a
rejection in the chat, the calls after it in the same turn are not run. The summary line and the `result` object count
what was refused, by kind: `needs_approval`, `frozen`, `rejected_before`, `denied_by_rule`, `denied_by_hook` and
`plan_mode`. A deny rule and plan mode refuse by their own names (`denied_by_rule`, `plan_mode`) exactly as in the
chat, and a non-frozen protected path asks in every mode but `all`, so under `--mode edits` it is refused as
`needs_approval` with `(protected: .git)` in the text.

`all` is permitted by `--mode all` itself: the person who typed it is the one who would have typed `--allow-all`. A
session's recorded mode is not read: a run does what its command line says. The exit is 0 when the answer is whole and
no non-frozen call was refused (frozen-path refusals are counted in `refusals.frozen` without forcing exit 80, so a run
that works around frozen paths keeps its own exit code), and 80 (`refused`) when it is whole and at least one
non-frozen call was refused: the answer may speak of work that was not done.

## Folders beyond the work folder, and the shell's variables

`--add-dir PATH` (and the config key `add_dirs`) grants the file tools another root. `PATH:ro` grants it for reading: a write
or an edit in it is refused as `read_only_folder` before any approval, and refused again where the file
would be written. The sandbox is handed the writable roots from the same work folder and no others, so a confined command
and a file tool agree. Two limits are plain: `--sandbox off` leaves the shell unconfined, so a `:ro` folder is held against the
file tools and not against a command; and the folders are a limit on paths, like the work folder, not a jail. A read-only
folder may not overlap another granted folder, so a path never has two accesses.

The shell gets seven variables of tongs's environment, the toolchain folders `SECURITY.md` lists (`GOPATH`, `CARGO_HOME`,
`JAVA_HOME` and the like) and no more (`docs/design.md` §7.5). `--shell-env NAME` and the config
key `shell_env` add named ones, for the shell and the MCP servers alike; the journal and the policy record the names and
never a value. A secret the model's command can read is a secret it can print, so name only what the job needs. A command
cannot get the others by reading tongs's own environment from the system either: tongs holds them in memory and its own
process is started with a small environment (`SECURITY.md`, "The environment"). The processes you start yourself, a `!` line
and `$EDITOR`, get your whole environment without `OSC7577_TOKEN` (the terminal's, `docs/chat.md`; `--shell-env` and
`shell_env` refuse that name), and a command of the model can read theirs while they run.

## Protected paths

A call that changes a file a later command reads as instructions is a way past the card, so these asks in every mode but
`all`, whatever the allow rules say:

- **`.git`** at any depth: a path with a `.git` component, a `.git` file too (a worktree's or a submodule's). It is
  matched by the letter-case rule of the volume the work folder is on, so `.GIT/config` is `.git/config` on a volume
  that ignores case. Why: `.git/config` (`core.fsmonitor` names a program `git status` runs) and `.git/hooks/*` run
  commands. Where the `.git` of a work folder's root is a link to a directory inside the folder, or a file whose first
  line is `gitdir: PATH` naming one (a worktree, a submodule), that directory is protected as `.git` too, since git
  reads its config and hooks from there. Only the root's `.git` is followed: a `.git` link or file further down is not,
  and a bare repository (a folder with `HEAD`, `refs` and `objects` and no `.git`) is not protected, because nothing
  there carries the name. If following the link fails (a link loop, an unreadable `.git` file), the chat does not start
  and says why.
- **The config file of tongs in force** (it holds the allow rules), when it lies inside the work folder or the temp folder `write` reaches.
- **The state directory of tongs** (the journals hold the grants and the modes), when it lies there too.
- **Frozen paths** (`permissions.frozen` in the config file and repeatable `--freeze GLOB` flags, appended in order):
  globs relative to the work folder (`tests/**`, `*.lock`) where a leading `!` carves a path back out and the last
  match wins (`protected: frozen path`). The rule *"a frozen path is not changed by a run without a person saying yes"*
  holds across every tool, `shell` and MCP included, on every operating system:
  - **File tools (`write`, `edit`):** reads stay allowed; writes and edits touching a frozen path (or following a
    symlink to one) ask one-shot with no "always" choice in every
    mode in `tongs chat`, `all` included, and no allow rule or hook can lift it. In unattended `tongs run PROMPT` (every
    mode, including `--mode all`), the call is refused as `frozen: <path> is read-only in this run` while the run
    continues, counted under `refusals` (`frozen N`) without forcing exit 80. In `tongs chat`, when a person answers yes
    one-shot to a frozen `write` or `edit`, tongs updates the run's frozen baseline for those paths so later
    commands in the same run do not undo the approved edit.
  - **Prevention in `shell` on macOS (Seatbelt):** under the default macOS Seatbelt sandbox, frozen globs are translated
    into `(deny file-write* ...)` / `(allow file-write* ...)` rules in glob order before `.git` and tongs config/state
    denials (so a `!` carve-out can never weaken `.git` or tongs config/state). Anchored subtrees (`tests/**`) become
    `(subpath "<root>/tests")` plus `(deny file-write-unlink (literal ...))` on literal ancestor directories (blocking
    `mv sub sub_moved` for `sub/tests/**` while keeping siblings writable); unanchored or wildcard globs such as
    `*.lock` become POSIX ERE rules `(regex "^<escaped-root>/(.*/)?[^/]*\\.lock$")` emitted through Scheme string
    quoting so special characters in paths cannot break out of the rule. New files matching a frozen glob are blocked
    before creation too.
  - **Detect-and-undo everywhere (Linux always, macOS as a second line, `--sandbox off`, MCP tools, stop checks):**
    Landlock on Linux cannot carve read-only paths out of a writable root, and `--sandbox off` and MCP servers are not
    confined by the sandbox. Whenever frozen globs are active, tongs captures a bounded baseline of matching files and
    symlinks in every writable root at run start through `beneath::Dir` without following symlinks (default bounds:
    10,000 files and 64 MiB; measured at 35.90 ms capture and 6.88 ms median per-call check over 10,000 frozen files on
    x86_64 Linux [m: `guard::watch::tests::measure_ten_thousand_frozen_files_check_cost_ms`]). If the frozen set exceeds
    either bound, the run refuses to start by name (`frozen_too_large`, exit 78) unless `--freeze-detect-only` opts into
    hash-only detection without keeping restoration copies. After every tool call and stop check, tongs stats the
    pruned frozen subtrees first and computes SHA-256 only when a file's stat stamp changes; any modified or deleted
    frozen file is atomically restored (permissions included) and any newly created file matching a frozen glob is
    removed. The offending call's result is replaced with the named tool error
    `frozen: the command changed <path>; it was put back` (or `frozen: the command created <path>; it was removed`; with
    `--freeze-detect-only`, `(detect-only: not restored)` / `(detect-only: not removed)`), counted under
    `refusals.frozen` in `tongs run` and shown as one plain-English line under the `⊘ … frozen` row in `tongs chat`. If
    a changed frozen path cannot be restored, the run stops immediately with `frozen_restore_failed` and exit 82
    (`frozen_restore`) — never a silent pass.
  - **Limits of frozen paths:** where detection-and-undo runs instead of kernel prevention (Linux, `--sandbox off`, MCP
    servers, or renaming a wildcard ancestor directory on macOS), reads performed *inside the same command* after it
    mutated a frozen file and before it exited saw the changed bytes before tongs put them back; `.git` history and refs
    can still be rewritten by `git` commands (the watcher protects working-tree frozen globs and skips `.git`); and
    `--freeze-detect-only` reports changes without restoring them.

A **move** is protected one level further: a move whose source or destination is a folder that holds the config file,
the state directory or the directory a root `.git` leads to asks in the same way, with the same card (`protected: tongs
config`, `protected: tongs state`, `protected: .git`) and no "always". Without it the folder could be moved away and
another put in its place: a write of `evil/config.json`, then `move .tongs .tongs.bak`, then `move evil .tongs` would
swap the config in force for the model's own, and only the first call, which writes no protected path, would pass. A folder that holds a `.git` is **not** protected on a move: a move changes no
file's content, and a `.git` the model made would take a write to the name `.git`, which asks. So moving a repository's
folder is an ordinary move.

Files of the same kind are **not** protected: a `Makefile`, `package.json`, `.cargo/config.toml`, `build.rs`, `.envrc`
and `.gitattributes` are read as instructions by a build, a package manager or a shell hook too, and a write to one is an
ordinary write (`ask` asks, `edits` lets it through). The list is short on purpose: it names what a program runs from
tongs's own place or from git's, and a name shared by every project would ask on every edit. If the chat works in
`edits` on a project where such a file matters, read the changes to it before you run its commands.

The comparison is on the resolved path, symlinks followed: a link `x -> .git` and a write to `x/config` is a write to
`.git/config`. The protected places are resolved once when the chat starts. On a Windows-style volume the names `.git.`
and `.git ` (a trailing dot or space) and `.git::$INDEX_ALLOCATION` (a stream) are refused as `bad_path` before the
comparison, since Windows would read them as `.git`; the short name `GIT~1`, and `GIT~2` and up, is `.git`. That last
rule is derived from how NTFS numbers short names and was never run on Windows. A request for a protected path offers no
"always": a grant for a write is for the whole folder, so pressing `a` there would allow every write. A work folder that
is your home folder or the root of a volume gets a row when the chat starts (`work_folder_is_home`,
`work_folder_is_root`): in `edits` every file there is written without asking. These are limits on what a tool's path
says, not a sandbox: a command you allow can write anywhere you can, and a hard link or a bind mount is not seen. A
folder in a path that is swapped for a link between the check and the write is refused (`path_changed`): the file tools
open the path through the granted folder with no link followed (`docs/design.md` §7.4).

**A check after a write.** `write` and `edit` read the file they wrote once more and may start a parser on it (`node --check`,
`sh -n`, a Python `compile`, or a command the config file's `checks` names) without asking: the call that wrote the file
was the one approved, and the parser only reads. It runs through the same launcher as `shell`, so it is held to the
sandbox, gets the shell's environment and no other, and is stopped after two seconds. The config file is the one place
that adds a command to the table; the model cannot. A deny rule for `shell` does not stop a check, since the check is not a `shell` call; a row taken away (`"checks": {"js": []}`) does, and then the built-in scan alone reads that kind.

## The sandbox

The mode decides whether a command runs. The sandbox decides what it can do once it runs, and it holds in every mode,
`all` included. It covers the commands the model runs with the `shell` tool, and it limits **writes** only.

**What a command may write.** Below the work folder, and below a temp folder tongs makes for the chat and exports to the
command as `$TMPDIR`: files are created, changed, deleted, renamed, truncated and linked there as before. Nowhere else.
The shared `/tmp`, `~/.cargo`, `~/.npm`, `~/.cache` and the rest of your disk are read-only to it, so a write there fails
with `Operation not permitted` or `Permission denied`. The limit is the whole process tree of the command: a child, a
grandchild and a process the command left running after its call returned are held to the same, and none can lift it.
The temp folder is `tongs-sandbox-…` inside your `$TMPDIR` (inside `/tmp` where that is unset or not an absolute path),
readable by you alone, and removed when the chat or the run ends. A chat or a run started with `--no-tools` has no `shell` tool, so it asks
nothing of the machine and makes no folder.

**The hint.** When a confined command exits with a non-zero code and its output holds `Operation not permitted`,
`Permission denied` or `Read-only file system`, its result ends with one fixed line, the same bytes every time, with no
path in it. A command that exits with 0 gets the line too when a line of its output holds one of the three and names a
path under `/tmp`: a refused write in the middle of a script does not always fail the script.

```
[sandbox: a command here can write only in the work folder and in the session's temp folder, $TMPDIR; every other place, the shared system temp folder and toolchain caches among them, is read-only to it. An "Operation not permitted", "Permission denied" or "Read-only file system" above may come from that. Do not run the command again unchanged: write inside the work folder or $TMPDIR, or tell the user what has to run outside the sandbox and why.]
```

It says "may": the operating system reports a sandbox refusal and an ordinary permission error alike. The tool's
description tells the model to put temporary files in `${TMPDIR:-/tmp}` and that `/tmp` itself may be read-only. It does
not mention the sandbox and is the same with it on or off, so the setting does not change the request. The form with a
default is for a command that runs unconfined where `TMPDIR` is not set.

**Setting it.** The config file's key `sandbox` and the flag `--sandbox NAME` of `tongs chat` and of `tongs run PROMPT`
take `work-folder` or `off`; the flag wins. With neither, the sandbox is on where the machine can enforce it. A chat and a
`tongs run PROMPT` settle it by one function, once, before their first request, so the commands of a run are held as a
chat's are: the same work folder, the same temp folder, the same places of tongs's own, the same named states ("When the
machine cannot", below). A run has nobody to ask and no screen, so it says a state where a chat says it on its start line:
`no sandbox: …` once on stderr, in every output (`--quiet` too, since it is not progress), and the `sandbox` key of the
`result` that `--json` ends with (`state` `enforced`, `off` or `no_sandbox`, and the `reason`; null with `--no-tools`).
`tongs run -p` and `tongs run --script` have no tools, so they confine nothing; they read the file's key for one thing: a
`work-folder` written in the file ends such a run before its first model turn where the machine cannot enforce it
(`sandbox_kernel_too_old: … the run does not start; …`, exit 78) or, on Linux, where the current folder holds tongs's own
config file or state directory (`sandbox_protected_inside_write_root: … the run does not start; …`), by the rule a chat
settles its sandbox with. `tongs config` prints `sandbox` and `sandbox_source` (what was set, and where), `sandbox_state`
(what a chat started in the current directory would run its commands under, the places of tongs's own in that folder
included), `sandbox_machine` (what this machine can enforce) and `sandbox_devices` (the GPU device nodes granted on Linux,
or `-` when none).

**How it is enforced.**

- **Linux:** Landlock, from Linux 6.2 (Landlock ABI 3, the first that confines truncate: before it, a command could
  empty any file it can read), and a seccomp filter that refuses the terminal ioctls `TIOCSTI` and `TIOCLINUX`, so a
  command cannot type into your terminal and press `y` on an approval card. Besides the work folder, the session temp
  folder and `/dev/null`, Landlock grants write/truncate access to any GPU character device nodes present on the machine
  under `/dev/nvidia*` and `/dev/dri/renderD*` (listed by `tongs config` as `sandbox_devices`) so GPU tools and headless
  browsers can render on the GPU without widening `/dev`. The restriction is put on a thread made for
  the one command, which starts it; tongs itself is never restricted.
- **macOS:** `/usr/bin/sandbox-exec` with a profile that denies everything and then allows what a command needs to run,
  reads, and writes below the two folders (and `/dev/null`). The same profile refuses `TIOCSTI` too. The macOS sandbox
  rests on this one tool, and Apple's manual page for it says `DEPRECATED` (read on macOS 27.2.1). If a macOS release no
  longer has `/usr/bin/sandbox-exec`, tongs finds it missing when it starts and says `sandbox_unavailable:
  /usr/bin/sandbox-exec is missing`; what follows is the rule below for any machine that cannot sandbox. The Linux path
  does not use it: Landlock and a seccomp filter.

**When the machine cannot.** Each of these has a name that the start line, `tongs config` and the error repeat:

| name | when | next step |
|---|---|---|
| `sandbox_unavailable` | Linux built without Landlock, or Landlock switched off on the kernel command line; macOS without `/usr/bin/sandbox-exec`; a CPU or an operating system tongs has no engine for | a kernel with Landlock (`lsm=` list), or `off` |
| `sandbox_kernel_too_old` | Linux with Landlock ABI 1 or 2 (a kernel before 6.2) | a newer kernel, or `off` |
| `sandbox_blocked` | the system refused to restrict a thread: a container or a policy forbids Landlock or seccomp | run where they are allowed, or `off` |
| `sandbox_nested` | macOS, tongs already runs inside another sandbox, in which a second one cannot be applied | `off` runs under the outer one |
| `sandbox_protected_inside_write_root` | Linux, and tongs's own config file or state directory lies inside the work folder, where Landlock cannot keep a place read-only | move it out (`--config FILE`, `--state-dir DIR`), or `off` |

What happens next depends on how the sandbox was asked for. **With the key unset** the chat starts, says so on the
start line (`no sandbox: sandbox_kernel_too_old: Landlock ABI 2 cannot confine truncate; Linux 6.2 or later — commands
run unconfined; …`), and the commands run unconfined: you did not ask for the sandbox, so it is not a reason to refuse
work, and it is not hidden either. **With `work-folder` set by name**, in the file or by the flag, nothing runs
unconfined: the chat starts, the start line names the reason, and every `shell` call of the model returns the named error
(`… commands cannot run in this chat, use the file tools instead and tell the user`) and starts nothing. The two are
different states of the session, never a switch. Both are on the status rule too (`no sandbox:
sandbox_kernel_too_old`, or `sandbox refused: sandbox_kernel_too_old`); where the mode is on that rule as well and there is no room for both, the
sandbox's words stay and the mode word goes. A `tongs run PROMPT` takes the same two cases: with the key unset it says the
state on stderr and goes on unconfined; with `work-folder` set by name it ends before its first request with exit 78,
since a run that started would only refuse every `shell` call. A sandbox applied to one command that cannot be set up (the work folder
was deleted, the system refused a rule) is `sandbox_apply_failed` or `sandbox_not_enforced` for that call, and the command
does not run.

**What it does not hold.**

- **Reads.** A command reads whatever you can: `~/.ssh`, `~/.aws`, a `.env` in the work folder, and the environment of
  any process of yours except tongs's own (`SECURITY.md`, "The environment").
- **The network.** It is not confined: a command can fetch and upload.
- **What is not a `shell` command of the model's.** Your own `!` lines run outside the sandbox (you typed them), as does
  `$EDITOR`; the MCP servers of the config file are started as programs you chose and are not sandboxed; the file tools
  keep to the in-process work-folder check of `docs/design.md` §7.4.
- **What a command writes inside the work folder.** Most of it, with two exceptions: **frozen paths** (above: blocked
  up front by Seatbelt on macOS and detected and put back after every call on every OS, Linux and `--sandbox off`
  included) and, on macOS, `.git/hooks` and `.git/config`. That leaves `.git/hooks` and `.git/config` writable to
  commands on Linux (a hook runs the next time you commit, and `core.fsmonitor` runs a program on `git status`) and a
  `Makefile`, `build.rs`, `package.json` scripts and `.envrc` (run later, by you, outside the sandbox). Landlock only
  grants access and has no way to make a folder read-only inside a folder it granted, so the `.git` gap is accepted on
  Linux. On macOS the profile denies writes to `.git/hooks` and `.git/config` at the top of each work-folder root that
  holds a `.git` directory (a repository further down and a worktree's `.git` file are not carved out, and `git init`
  in a folder with no `.git` works), after all frozen-glob rules so a `!` carve-out cannot weaken them. The
  protected-path card of "Protected paths" above guards the *file tools* and does not see a command's writes to
  non-frozen files: read what a command changed there before you run its output yourself.
- **tongs's own config file and state directory in the work folder.** They hold the allow rules, the "always" grants and
  the modes, so a command must not write them. On macOS the profile denies them too: the config file by its name (a
  rename onto it, a link made at it and a write through a link to it included), the state directory with everything
  below it. On Linux they cannot be carved out, so there a chat whose work folder holds one of them has no sandbox, by
  that name (`sandbox_protected_inside_write_root`, the table above): with the key unset its commands run unconfined and
  the start line says so; with `work-folder` set by name no command runs. The file tools ask about those places on
  every system ("Protected paths").
- **Local services and signals.** A command can connect to what you can (a `docker` socket reaches root, an agent socket
  signs as you), and on Linux it can signal your other processes; on macOS the profile lets it signal only processes of
  its own sandbox.
- **Tools that write outside.** A command that must write a place outside the two folders fails there, and the hint says
  why: `cargo fetch` and `npm install` (their caches under `~`, or where
  `CARGO_HOME` and the like say), `pip install`, `go build` (it needs a writable build
  cache). A command that writes only below the work folder and `$TMPDIR` works as before. A setuid program gains no
  privilege on Linux, where the restriction sets `no_new_privs`, and `ps` fails under the macOS profile. To run what the
  sandbox refuses, type it as a `!` line, or set `sandbox` to `off` for a chat that needs it.
- **A cost per command.** Landlock and seccomp are applied once for each command, and `sandbox-exec` is one more
  program to start; the measured sizes are in `docs/design.md` §7.4.
