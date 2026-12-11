# Permission modes and rules

`tongs chat` and `tongs run PROMPT` decide each tool call in one place, `ApprovalGate::judge_under` in `tongs-core`, and
the order is written there once. This page says what that order does for you: the four modes, the keys and commands that
switch them, what the journal keeps, the allow and deny rules of the config file, and what a run with nobody to ask does
instead of asking.

A mode or a rule is not a sandbox. A rule matches the text of a call; a command you allow runs as you, with whatever
reach you have. The work folder is a limit on paths, not a jail (`docs/design.md` §7.4). Two things follow in the
sections below: an allow rule with an open pattern allows every argument (read "Rules in the config file"), and a deny
rule is best effort (it names the ways around it).

## The four modes

| mode | what runs without asking | what happens to the rest |
|---|---|---|
| `ask` (the default) | a read inside the work folder | everything else asks, showing the exact command or path |
| `edits` | the above, and a file write or move inside the work folder | a command, an MCP call and anything else still ask |
| `plan` | a read inside the work folder | a call that does more than read is answered to the model, not run, and you are not asked |
| `all` | everything | nothing asks |

"More than a read" is the tool's own declared effect (`Effect`), never a list of tool names: a write, a move, a
network call, a process, a host effect and an MCP call are each more than a read. A path outside the work folder is
refused as `outside_work_folder` in every mode, before any of this.

In `plan` mode the call gets a named refusal as its result, `plan_mode`, which tells the model to describe what it
would do and wait. The turn goes on; the transcript row for the call reads `plan mode`.

## Switching

- **Shift-Tab** cycles `ask`, `edits`, `plan`, `ask`. It never enters `all`; from `all` it goes to `ask`. It is the
  chat's key, not the composer's: with the `@` row or the history search (Ctrl-R) open it still moves the mode and
  changes nothing of the row, the search or the text (plain Tab still writes the picked path).
- **`/mode NAME`** sets any of the four. `/mode` alone lists them and marks the one in force.
- **`all` has one gate:** the chat must have been started with `tongs chat --allow-all`. Without the flag `/mode all`
  is refused as `mode_all_withheld` and the mode stays as it was. The flag only permits the choice: a new chat
  starts in `ask`, and the config file cannot permit `all`. A session opened inside a running chat (Ctrl-O, `/new`)
  keeps the mode the chat is in. One session is the exception: a session that was left in `all` and is reopened
  (`--session`, `-c`) in a chat started with `--allow-all` is in `all` again, and the chat says so (`mode_restored`).
  Without the flag it comes back in `ask` (`mode_downgraded`).
- **The status line always says the mode, in words.** It is the right end of the rule above the composer: `mode ask`,
  or the word alone (`ask`) on a row narrower than 40 cells. On a narrow row the mode word comes first, the words at
  the left are cut to fit beside it, and the breadcrumb takes what is left. The one exception is an approval card's
  question, when the terminal is too short for the card and the question is on that row: the question is read whole
  and the mode word gives way. The model's name is on the hint row, so it never competes with the mode.
- **A chat with no tools** (`--no-tools`) has no mode: the status line shows none, Shift-Tab rings the bell and
  `/mode` says so. The rows about a wide work folder (`work_folder_is_home`, `work_folder_is_root`) are about what mode
  `edits` writes unasked, so such a chat shows none.
- **A switch applies from the next call.** A call already running is not touched, and an approval card already open
  stays a question: you answer it as it was asked. The calls after it are judged under the new mode.

## What the journal keeps

A switch is a `policy` entry of the session's journal, `{"mode":{"mode":"plan"}}`, written when the mode differs from
the last one recorded.

- **At the switch.** Shift-Tab and `/mode` write the entry into the session on screen at once, when nothing holds the
  session. While a run or a move holds it the switch waits and is written when that ends. What you type while the entry
  is written waits for it (a few milliseconds) and goes on.
- **At the quit.** A chat that is quit while a switch waits writes it before it ends: the quit stops the run, the run's
  end starts the entry, and the chat ends when the entry has been written. The write has the grace a move has, so a
  chat does not hang on it.
- **Before the first call a session judges.** A session that comes on screen under a mode other than its record (one
  opened with Ctrl-O or `/new` in a chat in `edits`, say) gets its entry before the first call judged in it, so the
  journal says which mode every call ran under.
- **If the entry cannot be written** the switch still holds for this chat, and a row says so by name
  (`mode_not_recorded`: a session reopened later may start in the mode it had before). A chat that ends says it on the
  way out in the same words, and only in two cases: the write failed, or it did not end within its grace after the
  quit and was dropped. A third is the one the chat does not wait for: **a tree read is out** when the chat is quit. A
  read has no grace and cannot be cancelled, so the chat ends at once and says `mode_not_recorded` for the switch.
  Nothing else drops a switch without a word: each path that ends a chat writes the entry or says it was not written.

Which mode a session is in when it opens:

- **The session the chat starts with** (`--session ID`, `-c`) is put back in the mode it was left in, and a row says so
  when that is not `ask` (`mode_restored: this session was left in mode edits and is in it again`). A session left in
  `all` is in `all` only if this chat was started with `--allow-all`; otherwise it is in `ask` with a row
  (`mode_downgraded`). The downgrade is not a switch and nothing is written for it: a call judged in that chat writes
  `ask`, and a chat with no call leaves the journal at `all`, which `--allow-all` brings back.
- **A session opened inside the running chat** (Ctrl-O, `/new`, a branch move) keeps the chat's current mode, whatever
  that session recorded, and gets its record by the rule above.
- **A session that never recorded a mode** goes on in the mode the chat is in. A tongs built before modes does not know
  the entry and refuses such a journal as it refuses any policy event it does not know.

## Your own commands and `/model`

A mode, a rule and a protected place judge the calls the model makes. A `!` line and `/model NAME` are yours, so none of
them judges either, in any of the four modes:

- **A `!` line runs in `ask`, `edits`, `plan` and `all` alike**, with no card and no refusal: you typed it, as you would
  in your own terminal. It runs in `plan` too, since `plan` keeps the model from doing more than read and does not keep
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
| `read`, `list`, `grep`, `write`, `edit`, `move` | every call of that tool |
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

`"deny": ["write"]` refuses the `write` tool and nothing else: `edit`, `move` and `shell` (`echo x > file`) still change
files. To refuse file changes, deny `write`, `edit` and `move` and read the `shell` paragraph above for what remains.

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

Stated once, in the doc comment of `ApprovalGate::judge_under`; the first step that applies decides.

1. **A deny rule matches:** the call is refused as `denied_by_rule`, naming the rule. The model is told which rule and
   not to repeat the call; the transcript row reads `denied by rule`. Nobody is asked, in any mode.
2. **The mode is `plan` and the call does more than read:** refused as `plan_mode`. This outranks an allow rule and an
   earlier "always".
3. **A protected path:** a write or a move whose target (a move: its source or its target) is a protected path asks,
   in `edits`, `ask` and under an allow rule alike. Only mode `all` skips this. The card says why: `protected: .git`,
   `protected: tongs config` or `protected: tongs state`.
4. **An earlier rejection:** a "reject always" the host recorded in this gate refuses the call. It outranks an allow
   rule. It is held in the gate's memory only: it is not written to the journal, and a gate that is built again (a
   reopened session, a move to another branch) does not have it.
5. **An allow rule matches:** the call runs.
6. **The mode:** a call whose effects none asks under the mode runs.
7. **An earlier "always"** you gave on this branch covers the call (a grant is a `policy` entry of the journal, and a
   gate holds those on the active path).
8. **You are asked.**

A refused call is the model's next input, not the end of the turn. The call's event records why it ran
(`allowance`: `by_rule` with the rule, or `by_mode` with the mode, beside the older `by_policy`, `once`, `granted` and
`always`).

In `tongs chat` a card offers `y` (allow once), `a` (allow always, when the call has one) and `n` (reject this call);
the `n` is for this call only. A "reject always" is an answer a program that embeds `tongs-core` can give; the chat's
card has no key for it, so step 4 matters to library hosts.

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
operator has none; `shell(<command>)` is the exact form for one that has), and for a call at a protected path or of a
host effect only `--mode all`. The run goes on. As after a rejection in the chat, the calls after it in the same turn are
not run. The summary line and the `result` object count what was refused, by kind: `needs_approval`, `rejected_before`,
`denied_by_rule` and `plan_mode`. A deny rule and plan mode refuse by their own names (`denied_by_rule`, `plan_mode`)
exactly as in the chat, and a protected path asks in every mode but `all`, so under `--mode edits` it is refused as
`needs_approval` with `(protected: .git)` in the text.

`all` is permitted by `--mode all` itself: the person who typed it is the one who would have typed `--allow-all`. A
session's recorded mode is not read: a run does what its command line says. The exit is 0 when the answer is whole and
nothing was refused, and 80 (`refused`) when it is whole and at least one call was refused: the answer may speak of work
that was not done.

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
- **The config file of tongs in force** (it holds the allow rules), when it lies inside the work folder.
- **The state directory of tongs** (the journals hold the grants and the modes), when it lies inside the work folder.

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
says, not a sandbox: a command you allow can write anywhere you can, a hard link or a bind mount is not seen, and a file
replaced between the check and the write can slip through (`docs/design.md` §7.4).
