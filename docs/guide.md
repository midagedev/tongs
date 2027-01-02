# Your first session with tongs

This page goes from a server address to a first useful session. It uses only what the program does today; the README
has the map of the reference files, and each section says where the detail is.

You need a server that is already running and speaks the OpenAI chat protocol, such as `llama-server` or
`bloomery-serve`, and a `tongs` binary (README, "Install", and `docs/install.md`). tongs does not start a server.

**About the transcripts.** Every command and output below was run against a small stand-in server that answers from a
script, so the model's words are the script's and the token counts are the stand-in's own. Yours will differ. The work
folder is a small folder with `src/lib.rs` (a `parse` function) and `notes.md`; its real path is written `~/demo`.

## 1. Check the engine

```
$ tongs doctor --endpoint http://127.0.0.1:8080
server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls yes · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · 2 calls in one turn
✓ window  16384 tokens, read at /props · the config file names none
– count   POST /v1/chat/completions/input_tokens · not available: http_404: the
          server answered the count route with another status
– budget  not declared: set "effort_field": "reasoning_budget" (or
          "budget_field") in the entry

tongs will:
  - offer its tools and run the calls the model makes
  - show what each request kept and re-read, from the server's usage, and judge
    it against a floor where a reuse rule gives one
  - with --save, limit the wait for a first token at 30 s plus 4 times the
    prompt's size read at 909 tokens a second (a long prompt reads slower than
    this short one), and give a reopened session's re-read its seconds as an
    estimate
  - with --save, price a session and its tree by live-append:4, and judge each
    request against that rule's floor
  - use the window of 16384 the server declares for the context meter and
    compaction, unless `context` in the engine's entry names another
  - plan by tongs's own estimate, the last prompt's count, near the compaction
    line: the server counts nothing (http_404: the server answered the count
    route with another status)

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 909 tokens a second as this engine's facts
```

`tongs doctor` asks the server's model list and `/props` first, then at most four small questions, one after the other,
and prints a row for each thing it found: `✓` held, `✗` failed (with the reason's name), `–` the server says nothing of
it. The last row, `budget`, passes when `/props` declares `reasoning_budget` as `request` (the server declares it takes
a budget in each request) and says `not declared`, with the entry line to write, when it declares none and probing is off; any other word is shown as
the server wrote it and read as not declared. When probing is on and `/props` declares nothing, doctor probes once and marks a 2xx answer open (`– budget unconfirmed`), naming the field asked for and noting the answer gives no sign it was read. Tongs sends a budget where the engine's entry sets `effort_field` or `budget_field`, where `/props` declares it, or where a probe got 2xx (section 4). The lines after
`tongs will:` say what tongs does about each fact or gap: with no `usage` in the stream the verdicts
are `not_reported`, with no window it asks you to write `context`, and a model that writes its call out as text is
shown as writing text, with `--no-tools` as the way out. It exits 0 when the engine can run a tool session.
`tongs doctor --save` keeps the reuse rule and the prompt rate it measured, so a reopened session can say how long its
re-read takes (section 10). Nothing is written without `--save`.

A server that is still loading its model is not an error. `tongs chat` and `tongs run` say `ADDRESS is loading the
model` and wait for it (`ctrl+c` stops the wait); one that is busy, or that wants a key, is named with its next step.

Then the shortest real run, one prompt with no tools:

```
$ tongs run --endpoint http://127.0.0.1:8080 -p "say hello" < /dev/null
Hello. I am a stand-in engine, so I only say what my script says.
1 802 0 802 - no_floor stop
```

The first line is the answer, on standard output. The second is on standard error: the turn, the prompt tokens, the
tokens the server reused (`cached`) and read again (`reread`), the floor, the verdict and how the turn ended. The verdict
is `no_floor` because no reuse rule was given; section 3 gives one.

`-p` sends one prompt and gives the model no tools. When its standard input is not a terminal it reads that input to the
end first, which is why the line ends with `< /dev/null`: without it, a script that leaves its input open waits.

When something is wrong, the line starts with `tongs: NAME:`, says what failed and what to do next, and the exit code
says it too (`tongs run --help` lists them). A key the server refuses, for example:

```
tongs: http_401: the server refused the key: bad key (the prompt) — set the variable that holds the key and pass its name with --key-env NAME
```

That exits 77. For a hosted API see `docs/servers.md`, "Attaching to a server".

## 2. Write a config file once

```
$ tongs config --init
config_path ~/.config/tongs/config.json
config_file created
```

The file it writes has a `local` engine for a server on this machine and a `hosted` one whose address and model are
placeholders, with comments that explain the keys. It never overwrites a file that is there. `tongs config` shows what the
flags, the environment and the file come to, with secrets left out. `docs/config.md` has every key.

Two keys matter first. `"reuse": "live-append:1"` and `"exclusive": true` are the rule `tongs run --help` gives for
`llama-server` and `bloomery-serve`: the server keeps the last sequence it read, and tongs is its only client. With them
tongs can say, request by request, whether the server reused as much as it should have. Set `exclusive` only when it is
true.

From now on `tongs chat` uses the file's `default` engine, and `tongs chat --engine hosted` the other.

The same file chooses what the chat and a run draw. `show` has seven keys: `speed` (all, off, or a list of `decode`, `prompt`
and `first_token`), `meter`, `thinking`, `notes`, `splash`, `eyes` (Gleed's eyes at the left of the status rule) and `endpoint` (the line that says the engine is not on this machine). Every default but `meter`, which is off, draws what tongs always drew, and `/stats` and
`--json` keep every figure whatever you choose. You can edit the file by hand, or let tongs do it without touching the
rest of it, comments included:

```
$ tongs config set show.speed first_token
show.speed ["first_token"] written to ~/.config/tongs/config.json
$ tongs config get show.speed
first_token
show.speed: set in ~/.config/tongs/config.json
```

`tongs config unset show.speed` takes the key out again, and `tongs config` lists every setting with where its value came
from (`flag`, a variable, a key of the file, or `-` when nothing set it and the default holds). In a chat, `/config` lists
the same, and `/set speed off` changes a choice of `show` for that chat alone: it is drawn at once and nothing is written.
`docs/config.md` has every key.

## 3. Start the chat

```
$ cd ~/demo
$ tongs chat
```

`tongs chat` needs a terminal, and it draws inline: the conversation stays in your terminal's own scrollback. What you
see first:

```
            ▖    ▄██▄▄ ▄█▀▀█▄ ██▀▀█▄ ▄█▀▀▀▀ ▄█▀▀▀▀
         ▗▄█      ██   ██  ██ ██  ██ ██ ▀██  ▀▀▀█▄
       ▄▟███▙     ▀█▄▄ ▀█▄▄█▀ ██  ██ ▀█▄▄██ ▄▄▄▄█▀  X.Y.Z
    ▗▟███████
  ▗▟████▀█▀██▌   model   stub-model ∙ 33k context
  ██████ █ ███   server  127.0.0.1:8080
  ▜██████████▛   folder  ~/demo/work (main) ∙ AGENTS.md
   ▀▜██████▛▀    mode    ask ∙ shell writes only here and in $TMPDIR
```

- `model`: the model the server serves, and its context window when the server or the config file names one.
- `server`: what kind of server it is, when it says so, and its address.
- `folder`: the work folder, which the tools may read and change; its git branch; and the project file the model reads.
- `mode`: who is asked before a change or a command (section 6), and where a command of the model (its tool `shell`) may write; your own `!`
  lines are not held. Without a sandbox it says `shell writes anywhere: no sandbox`. A narrow terminal has shorter words.

The rows say what was so when the chat opened; the mode of now is at the bottom right. Gleed, the flame, shows what the server
still holds of a session you reopen (section 10). On a terminal under 64 columns or 24 rows the drawing is smaller, with the
model, the server and the folder on one row.

Below is the composer, between two rows. The rule above it says what the chat is doing and, once the
conversation has branches, where you are in it. The row under it names two keys, `/` for the commands and `?` for the keys, and, at the right, the mode (`ask`), the model, how full the context is and, once
there is a request, how much of it was cached.

## 4. Ask, and read the meter

Type a question and press `enter`.

```
› what does src/lib.rs do?

✓ read src/lib.rs  <1 ms

It turns a comma separated string such as "1, 2, 3" into a list of numbers. It panics when a part is not a number, and
an empty string is one of those parts.
```

- With your first message tongs also tells the model the place it works in (section 14). No row says so; `/inspect` has the note.
- `✓ read src/lib.rs` is a tool call: a mark, the tool, its argument and the time. `read`, `list` and `grep` inside the
  work folder run without asking.
- The reuse meter is the share at the right end of the key row, `93% cached`: how much of the last prompt the server
  reused, as it reported. When a turn reused less than it should have, a row under the answer has the counts
  (`61% cached · 3.2k reused · 2.0k reloaded`, where `reloaded` is what the server had to process again).
  `/set meter true` draws that row after every turn, and `/stats` lists the counts of each request.
- The status line at the right of the key row shows the prompt the server counted for the last request, and with its
  window known the share of the window that is used: `1.4k/33k ctx (4%)`. When the share gets high, `/compact` summarizes
  the earlier turns, and with the window known the chat does it by itself (`docs/chat.md`: "Compaction and
  the context meter").
- A turn ends with its speed on the line at the left of the rule (a turn under a second only when it measured a rate
  that is no sample, as `done in 0.4s · 224 tok/s · pp 3.7k tok/s`): `done in 17s · 142 tok/s · pp 2.1k
  tok/s`. `tok/s` is how fast the model wrote and `pp` how fast the server read your prompt; `/stats` also has how long you
  waited for the first piece. A tilde, `~142 tok/s`, says tongs timed the rate itself because the
  server gave none; a part that could not be measured is not shown, nor a rate over only a few tokens (under 32 written or 100 read), which would say how short the turn was. `/stats` lists the same numbers for each request of
  the last run and for the session (`docs/chat.md`: "Speed").

`esc` stops a run. The text that had arrived stays, and your next message carries it. `ctrl+d` on an empty composer ends
the chat.

**How long the model thinks.** `--effort off|low|medium|high|xhigh|max` asks for less or more thinking, in the way the
engine's entry in the config file says it takes one (`effort_field`, `docs/config.md`, "Keys of an engine"). tongs sends nothing
until the entry says it, or until the server itself declares a thinking budget (`reasoning_budget` as `request` in its `/props`,
which a start reads, and `tongs doctor --save` can keep), which an entry that declares no field is then read as; where nothing
says the server takes one, the first start asks it once, by one tiny request that carries the field, and keeps the answer
(a server that refuses the field is sent none, and the start says so; `TONGS_ASK_BUDGET=off` turns the question off). One way, `"effort_field": "reasoning_budget"`, sends a
cap on the thinking in tokens: low 1024, medium 4096, high 16384, xhigh 32768, max -1 (no cap), and
`engines.NAME.effort_budgets` changes any of them (the table must rise with the level). `--effort off` there is the
template's own switch, `enable_thinking: false` in the session's first header, as `template_kwargs` is, so a session that
started without it is refused `session_effort_in_header`, and a new session gets it.

For such an engine, with no effort set by a flag, the engine's entry or the file, tongs asks for `medium` and says so once,
as a row at the start of a chat and a line on standard error for `tongs run`: `budget 4096 (medium, unconfirmed; --effort max lifts it)` (naming the
engine's `budget_field` when set, e.g. `reasoning_budget_tokens` for Strata, and noting `/props` or saved facts when
learned from them). A session you reopen keeps the budget it had, and any effort you set,
even `medium`, is yours and the line is not said. The 4096 comes from one saved agent request replayed 8 times for each setting on a 35B model that bloomery-serve ran
[r: a replay of one request, run record not in this repository]: with the thinking uncapped the first answer was
anomalous (an empty stop, a short or cut write, or a script that did not parse) in 6 of 8 runs and the request took a
median of 203 s; capped at 4096 tokens it was 1 of 8 and 157 s; at 1024, 2 of 8 and 122 s; with the thinking off, 0 of 8
and 89 s. It is one request and one model, so the number is a start and the table is yours to change.

A budget can cut a thought the model was not done with, and a model that is not done makes a small call only to get another
thought. When a reply ends in a tool call and its thought reached the budget, the next request goes out with no cap, so
the thought is finished once; the request after it has the budget again. `tongs run --json` has a `budget_lifted` event
for it, and the journal records `reasoning_budget` -1 on that request. `docs/commands.md`, "A thought the budget cut".

## 5. Approve an edit

Ask for a change.

```
› make parse return an empty list for an empty string

╭─ Change this file?  src/lib.rs  +3
│
│   1   pub fn parse(src: &str) -> Vec<u32> {
│   2 +     if src.trim().is_empty() {
│   3 +         return Vec::new();
│   4 +     }
│   5       src.split(',').map(|s| s.trim().parse().unwrap()).collect()
│   6   }
│
╰─ y allow once   a always allow edit writing in ~/demo/work   n reject
```

Nothing is written before you answer. `y` allows this call once. `n` rejects it, and the model is told. `a` allows the
same kind of call again without asking, for the branch of the conversation you are on: that exact command, that tool
writing in the work folder, or that one tool of that MCP server. `esc` rejects this one call and the run goes on. The
card takes `y`, `a`, `n` and `enter` only a moment after it shows, so keys you typed ahead never answer a card you had not
seen. A command shows itself the same way, and so does an MCP tool's call.

After `y`:

```
✓ edit src/lib.rs +3  4 ms
Done. parse now returns an empty list for an empty or blank string.
```

## 6. Modes

The mode says how much the chat may do without asking. The row under the input line always shows it.

| mode | what runs without asking |
|---|---|
| `ask` (the default) | a read inside the work folder |
| `edits` | the above, and a file write or move inside the work folder |
| `plan` | a read; a call that changes anything is not run, and the model is told |
| `all` | everything but a change of a frozen path and a call that a hook says to ask about |

`shift+tab` goes `ask`, `edits`, `plan`, `ask`. `/mode` lists them and `/mode NAME` sets one. `all` is never entered by
a key: start the chat with `tongs chat --allow-all` first. A write or a move into `.git`, the config file or the state
directory asks in `ask` and `edits`. A mode is not a sandbox (section 13). `docs/permissions.md` has the rules.

```
› /mode
  mode  a rule, a hook or an earlier "always" can change this
  ▸ ask    reads here; asks for edits, commands, MCP, outside  in use
    edits  edits here; asks for commands, MCP, outside, protected paths
    plan   reads only, changes nothing
```

## 7. Your own commands: `!cmd`

A line that starts with `!` is a shell command, run in the work folder as you, with no approval and no model turn.

```
› !wc -l src/lib.rs
! wc -l src/lib.rs
  6 src/lib.rs
✓ exit 0
```

It runs in every mode. The model reads what it printed with your next message, so do not print a secret you do not want
it to read. A space before the `!` sends the line as a message. `docs/commands.md` ("The shell line") has the rest.

## 8. Files: `@path`

Type `@` at the start of a word and a few letters of a path. A row under the composer offers the files of the work
folder, honouring `.gitignore`:

```
› look at @no
  notes.md  tab insert  1/1
```

`tab` writes the path into your text, `ctrl+n` and `ctrl+p` pick another match, `esc` closes the row, and `enter` sends what
you typed. tongs attaches no file content: the model reads the file with its own `read` tool.

## 9. Another engine: `/model`

`/model` lists the engines of the config file with the one in use, and `/model NAME`, or `enter` on a row, moves the session to another engine of the config file, between turns.
The conversation goes with it.

```
› /model
  model
  ▸ local   stub-model · 127.0.0.1:8080  in use
    second  other-model · 127.0.0.1:8081
› /model second
  now on second · other-model on 127.0.0.1
```

The server keeps its cache per engine, so the first request after a switch reads the whole conversation again.

## 10. Come back later: `-c` and the price card

Every session is a journal on disk, and it belongs to the folder it was started in. When the chat ends it prints the
command that opens the session again. `tongs sessions` lists them all:

```
$ tongs sessions
01a2673c26680e3860ced163a4d4fb99  2026-12-11 22:32Z  1 turn  1 head (main)  met  ~/demo/work (here)  what does src/lib.rs do?
```

The columns are the id, the last activity (UTC), the turns, the heads (branches), the last verdict, the folder and the
title (a session that began with a skill command is titled as it was typed, `/rex look at src`). `tongs chat -c` reopens the session of this folder used last, where it stopped:

```
$ tongs chat -c
...
↺ resumed · 1 turn
  cached · 1.4k tokens ready, reload up to 24
```

That second row is the price card. It says what the next request will cost before you send it:

- **tokens ready** is how much of the session's prompt the engine still holds, as far as the journal and the reuse rule know;
- **reload up to** is the most it may read again;
- **cached** means it keeps at least as much as it may read again, and **not cached** means it may read more than it keeps. A
  `not cached` card follows a request this chat sent the engine for another session, or a switch to an engine that holds
  nothing of it;
- With no reuse rule (no `--reuse`, no `reuse` in the config) tongs cannot price the next request, so the card is its
  head row alone (`↺ resumed · 1 turn`): no number is shown and no state is guessed.

`ctrl+o` lists the sessions of this folder inside the chat, and `ctrl+t` opens the conversation as a tree: edit an
earlier message and it branches there. Each place shows what the next request would read again. With no reuse rule (see the price card above) tongs cannot
price a place, and the list and the tree show no price rather than a question mark. A session of another
folder opens only on purpose, with `tongs chat --session ID --here`.

## 11. Scripts: `tongs run`

`tongs run "PROMPT"` runs one task with the chat's tools and nobody to ask. A call that would ask in the chat is not run:
the model is told, and the run goes on.

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode edits "fix the failing test in src/lib.rs"
✓ read src/lib.rs  1 ms
✓ edit src/lib.rs  4 ms
⊘ shell cargo test 2>&1 | tail -50  needs approval
tongs: partial_result: as far as it got, the run edited src/lib.rs — the session holds the run so far; `tongs run --session 01a267418b1ea6f717c9d31e536c1784` goes on from it
I changed src/lib.rs so that parse returns an empty list for a blank string. I could not run cargo test: it needed approval.
stop end_turn · turns 4 · tool calls 3 · refusals 1 (needs_approval 1) · tokens prompt 5966, cached 4330, completion 96 · cache no_floor 4 · session 01a267418b1ea6f717c9d31e536c1784
$ echo $?
80
```

The rows, the `tongs: partial_result` line and the last `stop` line are on standard error; the final text alone is on
standard output. `--mode edits` let the edit run and the command was refused, which the exit code says: 0 done, 79 the
run did not end whole or reached its bound (`--max-turns`), 80 the answer is whole but a call was refused, 81 `--timeout`
ran out. Add `--json` for one JSON object a line, and `--quiet` for the final text alone. The session opens in
`tongs chat -c`, and `tongs run -c "PROMPT"` goes on in it. `docs/run.md`, "Scripts and CI", has the rest.

## 12. The folder you work in

`--work DIR` sets the folder the tools may read and change; it defaults to the current folder. Started from your home
folder, the model can read everything under it, and `read`, `list` and `grep` do not ask. Start in the folder of the
project.

## 13. The sandbox

A command the model runs with `shell` is held by the operating system to writing in the work folder and a temp folder
(Landlock on Linux, `sandbox-exec` on macOS), in the chat and in `tongs run`. A write outside fails:

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode all "write a file"
✗ shell echo hi > ../outside.txt  exit 2  2 ms
✓ shell echo hi > inside.txt  2 ms
```

Afterwards `inside.txt` was in the work folder and no `outside.txt` was beside it. The sandbox limits writes only: reads,
the network, MCP servers and your own `!` lines are not confined. Where the machine cannot enforce it, tongs says so by
name and the commands run as they would without it; `--sandbox off` turns it off. `tongs config` shows the state
(`sandbox_state`), and `docs/permissions.md` ("The sandbox") and `SECURITY.md` say what it does not protect you from.

## 14. What the model is told

A new session starts with a short built-in system text on what to take care with, how to work with the tools, check the work and finish. If the
work folder has an `AGENTS.md`, its text follows, as it is, under its own heading; where it has none, its `CLAUDE.md` is read instead and the first screen says so (a line in it that imports another file with `@path` is not followed), and when both are there `AGENTS.md` is read and the screen names `CLAUDE.md` as not read; no other file is read. `tongs config
--system` prints exactly what a new session started in this folder would send, and says on standard error where each
part came from:

```
$ tongs config --system
You are tongs, an agent that works in a terminal on the user's machine, in one folder: the work folder.
...
default text (built in, for a session with tools): 2449 bytes
```

`--system none` sends no text of its own, and `--system PATH` replaces the built-in text with a file of yours (at most
16384 bytes). The system text never changes in a session. What is true only now goes in a note, written before the
message that needs it: where the session works, the platform, the date in UTC, and whether anyone is there to answer.
The chat shows a note as a dim `· note:` row, but for the one about the place, which is in `/inspect`.

## 15. Where things live

```
$ tongs config
config_path ~/.config/tongs/config.json
config_file found
...
```

- **The config file** is `$XDG_CONFIG_HOME/tongs/config.json` or `~/.config/tongs/config.json` (on macOS too);
  `--config FILE` and `$TONGS_CONFIG` name another. `tongs config` prints the place as `config_path`.
- **The state directory** holds everything else: `$XDG_DATA_HOME/tongs` or `~/.local/share/tongs` on Linux and
  `~/Library/Application Support/tongs` on macOS. Under it, `sessions/ID/journal.jsonl` is a session, `sessions/ID/lock`
  is held while one is open, and `sessions/history/` holds the prompts you typed, a file for each folder.
- **Journals and history are plain text.** They hold every message, every file the model read and the output of every
  command, including a secret that was in one of them. Only you can read them (mode 0700 and 0600 where tongs made them).
  `SECURITY.md` says what that means, and `"history": "off"` in the config file keeps no prompt history.

## 16. Running tongs from another program

A program or an agent that starts `tongs run` can send it a message while it works, and the model can send one back.
Both go through plain files the launcher owns: `--inbox FILE` is read by the run, `--outbox FILE` is written by it.
Keep both outside the work folder.

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode all --inbox ~/launcher/inbox.jsonl --outbox ~/launcher/outbox.jsonl "run the tests and say when you are done"
✓ shell sleep 2  2s
message from lead: use the release profile
told: the model has the message and is going on
✓ tell  <1 ms
Done: I went on with the release profile.
stop end_turn · turns 3 · tool calls 2 · refusals 0 · tokens prompt 7363, cached 4900, completion 100 · cache no_floor 3 · session 01a267a146e3f9e5213f69fe4578fa2f
```

While the first command ran, a second one, from another terminal, sent the message:

```
$ tongs send --inbox ~/launcher/inbox.jsonl --from lead "use the release profile"
sent: 49 bytes to ~/launcher/inbox.jsonl
$ cat ~/launcher/inbox.jsonl
{"from":"lead","text":"use the release profile"}
$ cat ~/launcher/outbox.jsonl
{"at":"2026-12-12T00:22:34Z","session":"01a267a146e3f9e5213f69fe4578fa2f","turn":2,"text":"the model has the message and is going on"}
```

The run read the message after its `shell` call ended, before it built its next request, so the model saw it once, as a
note from `lead`. `tell` is a tool that exists only when `--outbox` is given; its line says when (`at`, UTC), which session
and turn, and what. `tell` asks for no approval in any mode, and the final answer is still the run's standard output.

A message that arrives after the run ended waits in the file. `tongs send --to ID` finds the file in the session's
journal, and the next run that goes on in that session reads it, once:

```
$ tongs send --to 01a267a146e3f9e5213f69fe4578fa2f --from ci "build 42 is green"
sent: 41 bytes to ~/launcher/inbox.jsonl
$ tongs run --endpoint http://127.0.0.1:8080 -c --inbox ~/launcher/inbox.jsonl --outbox ~/launcher/outbox.jsonl "anything new?"
message from ci: build 42 is green
Second run: read the later message.
stop end_turn · turns 1 · tool calls 0 · refusals 0 · tokens prompt 2620, cached 2560, completion 17 · cache no_floor 1 · session 01a267a146e3f9e5213f69fe4578fa2f
```

These runs used a state directory of their own (`--state-dir`, left out above), and the stand-in's words are the script's.

What to know when you build on this:

- **A line is one JSON object and one `write`.** `tongs send` does that. A program that writes the file itself must write
  `{"from":"NAME","text":"…"}` and a line break in one call to a file opened for appending, so two writers do not mix
  their lines. A line that is not that shape, or is over 16 KiB, is refused by name in the journal and skipped; the next
  good line still arrives.
- **Messages arrive between requests**, never in the middle of an answer or a tool. A run that is about to end looks at
  the file once more, without waiting, and goes on if a message is there. A run stopped at its turn limit leaves the
  message for the next run. At most 16 messages are read a turn.
- **The model reads a message as the launcher's word.** Whoever can append to the inbox can steer the run, so give it the
  file mode you would give a command line, and keep it out of the work folder: the model's own commands can write there.
- **`tell` is bounded**: 4 KiB a line and 32 lines a run. Past that the tool answers with the refusal's name
  (`outbox_text_too_long`, `outbox_full`) and the run goes on. A session keeps the tools it started with: `--outbox` on a
  session that began without it is refused by name (`outbox_not_in_session`).
- **`--json`** carries the same two events: `received` (the sender, the file offset and the text) and `posted` (the call,
  the turn and the text). They are lines of their own, so `--json-deltas off`, which writes one line for a finished block of
  text instead of one a piece, leaves them as they are. `docs/commands.md` lists the other flags a launcher needs
  (`--shell-env`, `--add-dir`, `--effort`).

## Where next

- `README.md`: the map of every file below; `docs/cli.md`: every command and flag; `docs/servers.md`: attaching to a server
  and to a hosted API; `docs/run.md`: scripts and CI.
- `docs/commands.md`: the slash commands, the editor (`ctrl+g`), compaction and the history search.
- `docs/config.md`: every key of the config file, what `show` chooses, and the flag each key matches.
- `docs/permissions.md`: the modes, the allow and deny rules and the sandbox.
- `docs/mcp.md`: MCP servers.
- `SECURITY.md`: what tongs does not protect you from.
