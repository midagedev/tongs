# tongs

<img src="docs/assets/gleed.svg" alt="Gleed, tongs' mascot: a teardrop flame with two eyes and its tip bent to one side" width="128" align="right">

An agent harness in Rust that knows what your inference engine remembers.
Gleed, the flame, is its mascot: it stands at the top of a chat on a terminal 40 columns wide or more and shows what the server still holds of the session.

A local model reads its whole prompt again whenever the server's cache does not hold it. Most harnesses hide that:
they rewrite the prompt, switch branches or resume a session, and the wait that follows is a surprise. `tongs` keeps
the request's prefix stable, records what the server reported, and shows the cost of a move before you make it.

**New here?** [`docs/guide.md`](docs/guide.md) goes from a server address to a first useful session, one step at a time.
**Status.** There is no release yet; the first will be 0.1.0. Before 1.0 a minor version may change the journal format,
the bytes a request sends and the API of `tongs-core` (`CHANGELOG.md`). tongs is checked against `llama-server` and
`bloomery-serve` (see "Attaching to a server"); another server that speaks the OpenAI chat protocol may work and is not
tested here.

```
$ tongs chat --endpoint http://127.0.0.1:8080

› cargo test fails. Find out why and fix it.

✓ shell cargo test 2>&1 | tail -50  1s
✓ read src/lib.rs  <1 ms
╭─ edit wants to change src/lib.rs  +3
│  @@ -2,6 +2,9 @@
│   pub fn parse(src: &str) -> Vec<u32> {
│  +    if src.trim().is_empty() {
│  +        return Vec::new();
│  +    }
╰─ y allow once   a always   n reject

███████████████████░  95% warm · 2.1k reused · 105 re-read · last of 5 requests
```

## Check your engine

Before a first session, ask the server what it can do. `tongs doctor` reads what the server declares, sends at most four
small questions, one after the other, and says, for each thing it found or could not find, what tongs will do about it:

```
$ tongs doctor --endpoint http://127.0.0.1:8080
server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls yes · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · 2 calls in one turn
– budget  not declared: set "effort_field": "reasoning_budget" in the entry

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

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 909 tokens a second as this engine's facts
```

The transcript was run against `tongs-fake`, the stand-in server the tests use, so its numbers are the stand-in's and
yours will differ. A row is `✓` (it held, with the numbers it held on), `✗` (it was tried and failed, with the reason's
name) or `–` (the server declares nothing of it, or it was not made and why: not tried, or an answer a length limit cut,
which cannot be judged). Nothing is guessed: a key the server does not declare is `not declared`.

- **What it asks.** First nothing: the model list and the server's `/props` (its name and build, its window, its slots,
  whether its template takes tools and parallel calls). Then four streamed requests, never at once, the whole run bound to
  one minute: a plain question (does the stream carry `usage`, does the server count cached tokens or send `timings`,
  how fast did it read the prompt), the same question again and once more with its answer and a follow-up (how much of
  the prompt it reports it did not read again, which gives the reuse rule), and one question with one tool offered (does
  a native call come back with arguments that parse; two are asked for when `/props` declares parallel calls). The tool
  question may write 512 tokens, room for a model that reasons first; an answer the limit still cut is `not checked`
  (`cut_by_limit`), never a failed call.
- **The exit.** 0 when the engine can run a tool session. Otherwise the named exit of what stopped it: 69 when the server
  is not there or the model never calls a tool (a model that writes the call out as text is named `call_as_text`), 75 for
  a server that is loading, busy or cut, 77 for a key it refuses, 79 when the tool answer was cut by its limit.
- **`--json`** prints one object with the same facts. **`--save`** writes the reuse rule and the prompt rate it measured
  as this engine's facts, source `probed`, so that the reopen card's seconds and the first-token limit come from them;
  without it nothing is written, and the last line says how to save. The rate is that of one short prompt (the first
  request's, or the tool question's when the first read under half as fast, as a server's first request after it starts
  does), and a long prompt reads slower per token, so the card's seconds are an estimate (`~`), and the first-token limit
  is 30 s plus four times the read of the request at that rate: an engine that reads a long prompt three times slower
  than the probe saw is not cut off while it is still reading.
  A server whose `/props` declares `"reasoning_budget": "request"` (it takes an integer `reasoning_budget` in each request,
  `-1` for no cap) is kept too, as the thinking budget the engine takes, source `declared`: the `budget` row passes, and a
  chat or run on that engine whose entry declares no `effort_field` sends `--effort` as a budget and, with no effort set, asks
  for `medium`. Any other word is shown as written and read as nothing declared.

A server that is still loading its model, is busy or refuses the key is named, with the next step, by `tongs doctor`, by
`tongs run` and by `tongs chat`: see "Attaching to a server".

**Which servers tongs has been run against.** No server is listed here yet. A server's row is made from one real run of
`tongs doctor` against it: the server's build as `tongs doctor` printed it on its first line, the date of the run, and the
output pasted as printed, without `--save`. A row is not made from the fake server `tongs` tests against, and not from a
server that was not run.

## Install

There is no release yet. From the first release on, a release is four archives and a checksum file. tongs is not
published to crates.io (the name `tongs` there belongs to another project), so the archives are how you get it without
building it.

| archive for | needs |
|---|---|
| `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | glibc 2.28 or newer |
| `aarch64-apple-darwin`, `x86_64-apple-darwin` | macOS 11 or newer |

```
$ sha256sum tongs-VERSION-TARGET.tar.gz        # compare it with its line in SHA256SUMS (macOS: shasum -a 256)
$ tar -xzf tongs-VERSION-TARGET.tar.gz
$ cp tongs-VERSION-TARGET/tongs ~/.local/bin/  # or any other folder on your PATH
$ tongs --version
```

`--version` prints `tongs VERSION (COMMIT TARGET)`, and `tongs VERSION` alone for a build that cannot name its commit.
The archive holds the `tongs` binary, `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES`. The binaries are not signed or
notarized (`SECURITY.md`), and the release workflow runs no signing step. On macOS, a program that was downloaded and is
not signed may be stopped by the system: once the checksum matches, `xattr -d com.apple.quarantine tongs` removes the
mark that stops it. There is no Windows build: the `shell` tool and MCP servers are not supported there. To
build from source, see "Build" below.

A release is made by `.github/workflows/release.yml`. A pushed tag `v<version>`, with the version of `Cargo.toml` and a
section of its own in `CHANGELOG.md`, builds the four archives above on GitHub's runners and opens a draft release
holding them and `SHA256SUMS`. The workflow publishes nothing: the release is out when the maintainer publishes the
draft. A manual run of the workflow builds the same archives and keeps them as artifacts of that run, and makes no
release.

## First run

tongs does not start a server. It talks to one that is running and speaks the OpenAI chat protocol
(`/v1/chat/completions`); the next section says how to attach to the two it was checked on, and to a hosted API.

```
$ tongs run --endpoint http://127.0.0.1:8080 -p "say hello"   # the answer on stdout, a line of counts on stderr
$ tongs chat --endpoint http://127.0.0.1:8080                 # the chat
$ tongs config --init                                         # writes a starter config file; `tongs config` shows it
```

- The `tongs run -p` line is the check that the address is right: it needs no terminal and no config file. Its stderr
  line has the columns `turn prompt cached reread floor verdict end`; `tongs run --help` explains each. When its
  standard input is not a terminal it reads that input to the end first, so a script that leaves input open waits:
  redirect it (`< /dev/null`).
- `tongs chat` needs a terminal. With `TERM` unset, empty or `dumb` it is refused as `dumb_terminal` (exit 78).
- `tongs config --init` writes a file with one engine for a server on this machine and one for a hosted API (its
  address and model name are placeholders to replace), and never over a file that is there. Then `tongs chat` uses the
  file's default engine, and `tongs chat --engine hosted` the other. See "The config file".
- A new chat starts in the mode `ask`: every write and every command asks first (`docs/permissions.md`).

## Attaching to a server

The server's address is the first of these that is set: `--endpoint`; `$TONGS_ENDPOINT`; the `endpoint` of the engine
the file's `default` names. `--engine NAME` picks the engine instead, and then `$TONGS_ENDPOINT` is not read at all
(the full rule is "What wins" below). To an address whose last part is a version (`/v1`, `/api/v4`) tongs adds
`/chat/completions`; to any other address it adds `/v1/chat/completions`. Start the server as its own documentation
says; tongs does not start or stop one.

- **`llama-server` and `bloomery-serve`.** The repository keeps what both answered to the same requests, and the
  adapter is read against those answers: `bloomery-serve` 0.4.6 and `llama-server` at llama.cpp commit `79fb30779`
  (`tests/shapes/README.md` names the builds, the model and the flags). `tongs run --help` gives both the same reuse
  rule, which an engine of the config file writes as:

  ```
  "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true }
  ```

  `live-append:1` says the server keeps the last sequence it read and reads at least one token of it again.
  `--exclusive` says tongs is the only client of the server: with other clients a request below its floor is `unknown`
  and not `missed`. Set it only when it is true. The verdict of each request says whether the rule held: `met`, or
  `missed` when the server reused less than the floor.
- **Without `--reuse`** every verdict with counts is `no_floor`: `tongs run` still prints `cached` and `reread` as the
  server reported them, and judges nothing. The other forms of `--reuse` are listed by `tongs run --help`.
- **`llama-server --no-reasoning-preserve`.** One run of a `llama-server` started with that option gave `missed` for some
  requests. This repository holds no record of that run, so take it as a hint and not a rule: if you see `missed`,
  look at the server's options first.
- **The context window** is read from the server's `/props` (both declare it): with no `context` in the engine's entry
  the chat uses the server's number, and with one it uses yours and names a difference. With the window known, the
  status line shows how full the context is and the chat can compact by itself. "The config file" below has the rule.
- **A server that serves several models** is refused as `model_ambiguous` until you pass `--model NAME` (or `model` in
  the engine's entry).
- **A server that is not ready** is named by what it is doing, with its own next step, never by a bare status. While
  it loads its model (`llama-server` and `bloomery-serve` answer 503 `unavailable_error` "Loading model" until it is
  loaded), `tongs chat` shows one live line, `tongs: ADDRESS is loading the model · 48 s`, and opens by itself when the
  server is ready; Ctrl-C stops waiting, since the chat has not taken the terminal yet. `tongs run` says it once on
  standard error (not with `--json`, `--quiet` or `--events`) and waits as long as the transport waits for a silent
  server (ten minutes), or `--timeout` seconds when that is shorter. A server that answers 503 `unavailable_error` with
  `Retry-After` is `busy` (exit 75), and one that answers 401 or 403 is `key_refused` (exit 77): neither is waited for at
  the start, and when `--model` names the model the start goes on without the list, so the request meets the refusal
  itself (a busy one is the next bullet's, a refused key is `http_401`). Any other refusal stays the generic
  `http_<status>`. `tongs doctor` names the same three. The loading words are the two servers' own (`llama-server`'s are
  in `tools/server/server-http.cpp` at the commit `tests/shapes` names); `tests/shapes` holds no loading answer. This
  wait is for the start alone: it ends when the server first answers its model list, and no time in it counts toward
  the first-token time of the first request. A 503 that comes back to a request (a server that loads again, or is
  busy) is the next bullet's retry policy, never this wait.
- **A hosted API** is an engine with the API's base address (the one that ends in its version, as `/v1`), a `model`,
  and `key_env`, the name of the environment variable that holds the key: the key is never a flag and never in the
  file. `https` is supported. `--model` names the model to ask for: a server that lists several is refused as
  `model_ambiguous` without it. tongs does not use `HTTP_PROXY` or `HTTPS_PROXY`, and it sends the whole request, `AGENTS.md` and
  the files the model read included, to the engine you configured (`SECURITY.md`). The same two lines as for a local
  server, with the key kept in the environment:

  ```
  $ export EXAMPLE_API_KEY=...        # your key; the name is yours, and only the name goes on the command line
  $ tongs run --endpoint https://api.example.com/v1 --model MODEL-NAME --key-env EXAMPLE_API_KEY -p "say hello"
  $ tongs chat --endpoint https://api.example.com/v1 --model MODEL-NAME --key-env EXAMPLE_API_KEY
  ```

  Without `--reuse` the verdicts are `no_floor` (see above). A key the server refuses is `key_refused` when it refuses
  the model list and `http_401` when it refuses a request, exit 77 either way, and says to pass the variable's name with
  `--key-env`.
- **A server that says "not now" is waited for.** A request answered before any output with `429` or `529` (a hosted
  service limiting its clients) or `502`, `503` or `504` is sent again, up to five times, after 1, 2, 4, 8 and 16 seconds
  (each moved up to 20 % either way) or after the `Retry-After` the server gave, in seconds or as a date, when that is
  60 seconds or less. A lost connection is retried the same way once the run has been answered; a server that was never
  reached fails at once (`connect`, exit 69). Nothing is retried once any of the answer has arrived. Each wait is shown:
  `rate limited · retry 2 of 5 in 4s` in the chat's status row, one line on stderr in `tongs run` (`--quiet` hides it),
  a `waiting` event of `kind` `retry` in `--json`, and `retries` and `retry_wait_ms` in the `result`. The retried request
  is byte for byte the first, so the cache prefix and the journal are what they would have been without the wait;
  `--timeout` counts the waits, and Esc, Ctrl-C or a signal ends one at once. When the retries run out the run ends
  `rate_limited` (429, 529) or `engine_unavailable` (the rest), exit 75, with the server's own message and the next step;
  a `Retry-After` over 60 seconds is not waited for, and the run says how long the server asked.
- **A model that answers with nothing is asked once more.** An answer that ends with `stop` and holds no text and no tool
  call (a model that reasoned, then stopped) is kept in the journal off the path and sent in no request. The run asks
  again in the same turn, after a note that says the last answer held neither text nor a tool call, and goes on if the
  answer is readable. A second empty answer in the turn ends the run: exit 79, and the line says it was asked twice. The
  re-ask counts as a turn toward `--max-turns` and as a request in the speed figures. It is shown: one row in the chat,
  an outcome line of `tongs run` that ends `empty:asked`, and the same word on `turn_ended` in `--json`.

## What works today

- **`tongs chat`**: a terminal chat with tools in the work folder (`read`, `list`, `grep`, `edit`, `write`, `move`,
  `shell`) against any OpenAI-compatible `/v1/chat/completions` server. It draws inline, so the conversation stays in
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
  Shift-Enter adds a line where the terminal speaks the kitty keyboard protocol (the chat asks it once at the start);
  Alt-Enter and Ctrl-J work everywhere.
- **One sign for whose turn it is.** On a terminal 41 columns wide or more, the first three cells of the status line are
  Gleed's eyes and a space while a turn runs. The eyes wink, in the ember's colour, while the model works: the open
  eyes, the left one shut and open again, then the right one. They are narrowed and still when the chat waits for you
  (an approval, a question); open and still while another row carries the ember (a running tool, the thinking, the
  answer streaming); shut and still while a stop is on its way, and for four ticks when a turn ends well, then the line
  says how long the turn took (`done in 9s`; a turn under a second says it only when it measured a rate, see
  "Speed"). Up to 40 columns the eyes are not drawn and the words start at the line's first cell. The opening shows what
  the server still holds of a reopened session in the pose of Gleed: eyes shut when the engine keeps at least as much of it as it may read again (the session list and the
  resume card say `warm`; the card shows both numbers), eyes narrowed when it may read again more than it keeps, no
  ember colour when it cannot be known (a new session has Gleed idle, eyes open). `TONGS_REDUCED_MOTION=1` keeps every
  sign and drops the movement (the winking eyes hold one frame, the right one shut, and a turn that ended well has its
  words at once); a counter on screen turns on the second.
- **Keys typed too early do nothing.** An approval card takes `y`, `a`, `n` and Enter only 400 ms after it showed,
  judged by when each key was typed, so type-ahead never answers a card you had not seen. Keys typed while a
  session opens or a move is drawn wait and are played on it when it is there; an Enter that would run a command is
  kept back, and when the opening fails they all come back as a draft, with nothing sent.
- **Your own editor.** `Ctrl-G` (or `/edit`, on an empty file) hands the terminal to the editor named by `$VISUAL`,
  then `$EDITOR`, on a private file holding the composer's text, and puts back what you saved: nothing is sent, Enter
  sends. With neither variable set the key says so by name and guesses no editor. An editor that fails, saves an empty
  or oversized file or ends on a signal leaves the composer as it was, with a row that says why. It opens only where
  the composer takes keys: not on an approval card, in the tree or the session list, or while a session opens. The
  rules are in `docs/commands.md`.
- **A file by `@`.** Type `@` at the start of a word and a few letters of a path: the row under the composer offers the
  files of the work folder (`.gitignore` honoured, `.git` and symbolic links left out; a large tree is read only as far
  as a fixed bound, and the row says when the list is cut), Tab writes the path in the text (Enter still sends what you
  typed), `Ctrl-N` and `Ctrl-P` pick another match, Esc closes the row. The path is plain text: what you send is the
  composer's text, a name that draws nothing is never offered, and tongs attaches no file content (the model reads the
  file with its own tool).
- **Earlier prompts.** Up and Down at the first and last line recall earlier prompts, including those of earlier chats
  in the same folder; `Ctrl-R` searches them (Enter takes one, Esc puts back what you typed). The prompts are kept in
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
- **Approval before effect.** A write shows the diff it would make and a command shows itself; `y` allows once, `a`
  allows the same again without asking, for the branch you are on (that exact command; that tool writing in the work
  folder; that one tool of that MCP server), `n` rejects. Nothing is written or run before the answer, unless the mode
  (`edits`, `all`) or an allow rule of your config lets that call through (`docs/permissions.md`).
- **The reuse meter.** After every run: how many prompt tokens the server reused and how many it read again, as the
  server reported them. Each request also gets a verdict, which `tongs run` prints by name: `met`, `missed`,
  `displaced` or `unknown` when a stated reuse rule (`--reuse`) backs a floor; `no_floor` when none does, and
  `not_reported` when the server sent no counts. The chat's meter shows a request that fell below its floor with the
  cause.
- **The conversation is a tree.** `Ctrl-T` opens it. Edit an earlier message and the conversation branches there;
  `r` asks for an answer again; `Enter` switches to another branch. Each place shows the most the next request would
  read again ("re-read up to 889"), and the meter of the next run shows what it really was.
- **Sessions.** Every session is an append-only journal on disk, and it belongs to the folder it was started in.
  `Ctrl-O` lists this folder's sessions and `tongs sessions` lists all of them with their folder,
  `tongs chat --session ID` opens one again where it stopped, and `tongs chat -c` (`--continue`) opens the one of this
  folder used last. A session of another folder is opened only on purpose, with `--here`.
- **Slash commands.** A line that starts with `/` and a word of letters is a command, not a message; `//` sends the
  text with one slash dropped (`//help` sends `/help`), and a path such as `/usr/bin` is a message. Type `/` and the
  hint row lists them; Tab writes out the one that matches. The rules are in `docs/commands.md`.

  | command | what it does |
  |---|---|
  | `/help` | list these commands |
  | `/sessions` | the saved sessions of this folder; Enter opens one (Ctrl-O) |
  | `/tree` | the conversation's tree; Enter goes to a node (Ctrl-T) |
  | `/new` | a new session in this folder, here; this one stays saved |
  | `/edit` | write the message in your editor (Ctrl-G) |
  | `/compact` | summarize the conversation so far to free context |
  | `/model [NAME]` | the model and engine in use; a name switches to another engine of the config |
  | `/mode [NAME]` | how much the chat may do without asking: ask, edits, plan or all (Shift-Tab cycles) |
  | `/mcp` | the MCP servers of the config file and how each started |
  | `/memory` | the notes earlier sessions saved, and the files they are in |
  | `/stats` | last run and session speed: tokens a second, prompt processing, first token |
  | `/config` | the settings in force, each with where it came from |
  | `/set KEY VALUE` | change what is shown, for this chat only (a bare /set names the keys); the config file is not written |
  | `/quit` | leave the chat (Ctrl-D) |

- **Compaction and the context meter.** The status line shows the prompt the server counted for the last request
  (`44k ctx`; with the engine's window known, `44k/131k ctx (33%)`). `/compact` asks the engine
  for a summary of the earlier turns and keeps the last turn whole, answered or not: one new journal entry holds the
  summary, the transcript keeps every row, and the next request is the system text, the summary and the turns after it.
  After the server refused a request as too long (`context_full`) it summarizes the turns before the one that did not
  fit and leaves that one unfinished; a row says so, and the next message goes on from it. It changes nothing when the
  summary cannot be had (the engine failed, the answer was empty, a tool call or cut short, or you pressed `Esc`), or
  when nothing stands before the turn that did not fit: a row says which. With the window known (`context` in the
  file, else what the server declares at `/props`), the chat also compacts by itself between turns once the prompt is
  at `compact_at` percent of the window (75 when the file says nothing); see "The config file" below. Details are in
  `docs/commands.md`.
- **Speed.** A turn ends with `done in 17s · 142 tok/s · pp 2.1k tok/s · first token 0.4s`. Each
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
  - `first token 0.4s` is the time from the request being sent to the first piece of text, reasoning or a tool call.
  - A rate over too few tokens is a sample, not a rate: a decode rate over fewer than 32 completion tokens and a prompt
    rate over fewer than 100 computed prompt tokens are left off the line (a short tool call would print a rate that says
    how short the call was). A run's rates are judged on their sums over all its requests, so two short requests can
    make a rate. `/stats` and `--json` keep the value and mark it (`(sample)` on the card, `decode_sample` and `prompt_sample` in the JSON).
  - A turn of several requests (a tool call makes two) shows tokens over time summed over its requests, and the first
    request's wait, which is the one you sat through. Under 60 columns the speed parts are left out and `done in` stays.
    The chat shows no rate while a turn streams: tongs counts no tokens as they arrive, and a guess would not be a
    measurement.
  - `/stats` lists each request of the last run and the session's totals. `tongs run` adds the same parts to its summary
    line, and `--json` adds a `speed` object to the `result` and to each `turn_ended` event (`decode_tps`,
    `decode_source`, `decode_sample`, `prompt_tps`, `prompt_source`, `prompt_sample`, `first_token_ms`; a figure not
    measured is `null`, a source is `server` or `clock`). The figures are kept in the journal entry, so a reopened session still has them.
- **Permission modes.** The status line says how much the chat may do without asking: `ask` (the default), `edits`
  (file writes and moves inside the work folder run), `plan` (no call of the model's that changes anything runs; it is
  told and you are not asked) or `all`. Your own `!` lines and `/model NAME` are not the model's calls: they run in
  every mode. Shift-Tab goes `ask`, `edits`, `plan`, `ask`; `/mode NAME` sets any. `all` needs `tongs chat
  --allow-all` and is never entered by a key. A switch is written to the session at once, or when the run or move that
  holds the session ends, so a reopened one is in it (a session left in `all` is in `all` again only if the chat is
  started with the flag; otherwise `ask`). A write or a move into `.git`, the config file or the state directory (or a
  move of a folder that holds the config file or the state directory) asks in every mode but `all`. `tongs run PROMPT`
  takes its mode from `--mode` and refuses what would ask (see "Scripts and CI" below). See `docs/permissions.md`.
- **Shell lines.** A line that starts with `!` runs as a command in the work folder, with no approval and no model turn;
  the model reads what it printed with your next message (so `!env` shows your environment to the model too). `Esc`
  stops it. A space before the `!` sends the line as a message. It runs in every permission mode, `plan` included: the
  modes judge the model's calls, not your own command. See "The shell line" in `docs/commands.md`.
- **MCP tools.** The servers under `mcpServers` in your config file start with the chat, and the model can call the
  tools they list; every call asks first, like a command does. A server that cannot start is a named row in the
  transcript and the chat goes on without it; `/mcp` shows how each one started. Servers come only from your config
  file, never from a folder you open. `--no-mcp` starts none. `tongs run PROMPT` starts them too. See `docs/mcp.md` and
  "The config file" below.
- **A project file.** A new session reads `AGENTS.md` from the work folder, or `CLAUDE.md` where there is no
  `AGENTS.md`, and adds it to the system text, after the built-in text; see "What the model is told" and "The first
  hour" below.
- **Stop anywhere.** `Esc` stops a run. The text that had arrived stays in the journal, and your next message carries it:
  the model reads the answer as far as it got, a line saying you stopped it, and your message. `r` on the node in
  `/tree` sends the stopped request again instead. A tool call the stopped answer had begun is not carried; the model is
  told it did not run. A tool call that was running is ended and the model is told it was cancelled. On an approval
  card `Esc` rejects that one call and the run goes on; `Ctrl-C` stops the run. Ctrl-D quits on an empty composer, and
  so does Ctrl-C on an idle one (with text in it, Ctrl-C clears it). Ctrl-Y copies the answer so far, or the last one,
  as an OSC 52 sequence; it rings the bell when there is none.
- **`tongs run`**: `tongs run "PROMPT"` runs one task with the chat's tools and nobody to ask, for scripts and CI (see
  "Scripts and CI" below). `tongs run --script FILE` runs a script, one line of counts and a verdict per model turn, for
  checking a server's cache behaviour, and `tongs run -p "TEXT"` runs one prompt with no tools.
- **A config file.** Name your servers once and pick one with `--engine NAME`; see "The config file" below.

Checked against llama.cpp's `llama-server` and [bloomery](https://github.com/midagedev/bloomery)'s `bloomery-serve`.

## Scripts and CI

`tongs run "PROMPT"` (or `-` for a prompt on standard input) runs one task with the same tools, config, MCP servers,
journal and sessions as the chat, and nobody to ask. The session it writes opens in `tongs chat -c`, and
`tongs run -c "PROMPT"` goes on in it, on the engine the journal says it last ran on, as the chat does. `--engine`,
`--endpoint` or `--model` on the command line name what serves, and the session's journal then says so before the first
request, in the chat and in a run, for a new session as for a reopened one, as `/model` would. In a run, an engine the
config file no longer has is refused by name (`session_engine_unavailable`, exit 78) with the prompt not sent; the chat
draws a row and goes on. A session made with `--endpoint URL` records the engine that served, never the address: a later
start that names none of the three and only gives an address (`$TONGS_ENDPOINT`) goes on there when the same model
answers and writes nothing when the engine is the same; another model answering there is that refusal in a run, and in
the chat a row, after which the chat goes on there and writes the entry. A `!` line the chat left is part of the next
request, never run again.

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode edits "fix the failing test in src/lib.rs"
✓ read src/lib.rs  N ms
✓ edit src/lib.rs  N ms
⊘ shell cargo test  needs approval
tongs: partial_result: as far as it got, the run edited src/lib.rs — the session holds the run so far; `tongs run --session ID` goes on from it
<the model's final text>
stop end_turn · turns T · tool calls 3 · refusals 1 (needs_approval 1) · tokens prompt P, cached C, completion K · cache no_floor T · session ID
$ echo $?
80
```

Each row is the chat's own row without colour: a mark (`✓` done, `✗` a command that exited with a code, `⊘` a call that
was refused), the tool, its argument, then the time, or for a call that did not run the reason and no time. The last
line is the totals (N is milliseconds, T the model turns taken, P, C and K token counts, `-` where the server reported
none; with no `--reuse` every verdict is `no_floor`). The `tongs: partial_result` line, before the final text and the totals, comes
with every exit but 0 of a run that began: here a call was refused, so the run says what it changed.

- **Nobody to ask.** A call that would ask in the chat is not run and not waited for: the model reads
  `needs_approval: … — run with --mode edits, --mode all, or an allow rule for <rule>` as its result, the run goes on,
  and the summary counts it. `--mode ask` (the default) asks for everything but reading, `edits` lets file writes and
  moves inside the work folder run, `plan` runs nothing that changes anything, `all` runs everything; a write into
  `.git`, the config file or the state directory is refused in every mode but `all`. The config file's allow and deny
  rules apply as in the chat (`docs/permissions.md` has the order).
- **The sandbox.** A command the model runs with `shell` is held by the operating system to writing in the work folder
  and a temp folder made for the run, as in the chat (Landlock on Linux, `sandbox-exec` on macOS; `docs/permissions.md`,
  "The sandbox"); `--sandbox off` or the file's `sandbox` key turns it off. It is settled once, before the first request,
  by the rule the chat uses. Where this machine cannot enforce it and nothing was asked, the run says so once on stderr
  (`no sandbox: …`, with `--quiet` too: it is not progress) and goes on, and the `result` of `--json` has it in its
  `sandbox` key; with `work-folder` asked for by name the run ends before its first request with exit 78. The network,
  reads and the MCP servers are not confined. `tongs run -p` and `--script` have no tools, so nothing is confined there.
- **Output.** Stdout is the final text and nothing else. Stderr is one row a tool call, a row for an MCP server that
  did not start or whose tools were left out, the named line of a failure, a timeout or an answer that is not whole
  (`tongs: …`), and a last line of totals. `--json` makes stdout one JSON object a line, the events of the run and a
  last `result` object (`tongs run --help` lists its keys); `--quiet` prints the final text alone, and only the named
  line (and the `no sandbox` line above, when it applies) still reaches stderr. Both together are refused.
- **A run cut short** (a bound, `--timeout`, a signal, a refused call) ends with a line before the totals that says what
  it changed in the work folder so far: `tongs: partial_result: as far as it got, the run wrote out.txt; edited a.txt;
  moved b.txt to c.txt — …`, read from its own tool calls and not from a scan of the folder (a shell command or an MCP
  call is counted, not listed). `--json` carries it as the `changed` key of `result`. The exit code does not change.
- **Bounds.** `--max-turns N` (default 100) and `--timeout
  SECONDS`, counted from the first request (the config file's `max_turns` and `timeout` give the same bounds, and a flag wins); the repeat and slip guards stop a model that loops. When the last turn
  still called tools, those calls run and the model is asked once more, with no call allowed, to say what is done, what
  is not and the next step: that answer is the run's last message, the run ends at its limit (exit 79), and its summary
  line counts that request, so a run that reached the limit shows N + 1 turns. A signal (SIGINT, SIGTERM, SIGHUP or SIGQUIT) or the
  timeout cancels the request and any running tool (its whole process group), writes what happened to the journal and
  exits with its own code. No MCP server or tool process is left behind.
- **Exit codes.** Exit 0 when the answer is whole and no call was refused; exit 80 (`refused`) when it is whole and a
  call was refused, so a script can tell work it did not do; exit 79 (`incomplete`) at a bound or an answer that is cut
  or empty; exit 81 (`timed_out`); for a signal that stopped the run, 130 (SIGINT), 143 (SIGTERM), 129 (SIGHUP) or 131
  (SIGQUIT); the rest as `tongs run --help` lists them.

## The first hour

```
$ tongs chat -c                                      # go on from the session used last
$ tongs run --endpoint http://127.0.0.1:8080 "what does src/lib.rs do?"   # with the chat's tools
$ git diff | tongs run --endpoint http://127.0.0.1:8080 -p "review this diff"
$ tongs config                                       # its last line says whether AGENTS.md is found here
```

- **`AGENTS.md`.** When `tongs chat`, `tongs run PROMPT` or `tongs run -p` starts a new session it reads `AGENTS.md`
  from the work folder's root (`--work` for the chat and a PROMPT, the current folder for `run -p`) and adds its text,
  as it is, to the session's system text, after the text `system` chose (see "What the model is told"). It is read once:
  a reopened session (`--session`, `-c`) keeps the system text its journal holds, even if the file has changed. Where
  the folder has no `AGENTS.md`, its `CLAUDE.md` is read instead, under the heading `# Project instructions (from
  CLAUDE.md)`, and the first screen of a chat and the standard error of a run say that it is the `CLAUDE.md` that was
  read; when both are there `AGENTS.md` is read and the first screen names the `CLAUDE.md` as not read. A line in a
  `CLAUDE.md` that imports another file (`@path`) is not followed: the model gets the line and not the file. Only those
  two names are read: no other harness's file, no file in a parent folder, no file in your home folder. The name may be
  a link, which is read through. A link to nothing, a name that is not a file, a file over 32768 bytes and one that is
  not UTF-8 are refused by name (exit 78), never cut, and an `AGENTS.md` that is refused does not hand the session to
  the `CLAUDE.md`; no file is no refusal. `--no-project-file` leaves both unread. A script run (`tongs run --script`)
  never reads it, because a script measures and what it sends must not depend on the folder it is run from; a script
  that wants a system text writes a `system` line.
- **`tongs run -p TEXT`** (`--prompt`) runs one user turn with no tools (`tongs run PROMPT` has them). `--script` is
  then not needed, and giving both is a usage error. The answer's text goes to stdout and the outcome line to stderr, so
  `tongs run -p "..." > answer.txt` holds the answer alone. When standard input is not a terminal, it is read to its end
  (up to 1 MiB; more is refused by name) and put after the text with a blank line between. Standard input alone, with
  none of `--script`, `-p` or a PROMPT, is an error that names all three. A script run never reads standard input. The
  exit code is 0 only when the model ended its turn by itself with an answer: an answer cut by the length limit, an
  empty one, or one that ended on another finish reason is exit 79 (`incomplete`), with what arrived on stdout and the
  reason on stderr.
- **`tongs` typed alone** in a terminal is `tongs chat` with the defaults; with input or output piped it is refused
  (`no_command`, exit 64) and the text names `tongs run PROMPT` and `tongs chat`. **`tongs help COMMAND`** prints that
  command's help, as `tongs COMMAND --help` does.
- **`tongs chat -c`** (`--continue`) reopens the session of this folder used last: of the sessions started in the folder
  the chat works in (`--work`, or the current directory), the one whose journal was written last (the newest
  `LAST-ACTIVITY` of `tongs sessions`). A one-shot `tongs run -p` session counts, as one started in the current
  directory, and so does a `tongs run PROMPT` session, started in its `--work` folder. With none to go on from it says
  so, how many sessions were started in other folders or record no folder, and exits 64. It cannot be combined with
  `--session`, `--new` or `--here`.
- **`tongs chat --session ID`** opens a session in the folder it was started in. From another folder it is refused
  by name (`session_in_another_folder`, exit 64) before the terminal is taken, naming both folders: run it from its
  folder (or pass `--work FOLDER`), or pass `--here` to open it in this folder on purpose, with this folder's tools.
  A session written before folders were recorded is refused the same way (`session_folder_not_recorded`) and opens
  with `--here`. `--here` does not change the folder a journal records.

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
  of a session with none. The built-in text is 2374 bytes for a session with tools and 727 for one with none, as sent (a
  trailing newline is not sent), in the header once.
- **Replace it or switch it off.** `--system SETTING` (the config file's `system`; the flag wins) is `default`, `none`
  or the path of a text file. `none` is no text of its own: the project file alone, or no system message at all. A path
  replaces the built-in text with the file's, read once when the session starts, from the folder `tongs` was started
  in: at most 16384 bytes and UTF-8. A file that is not there, is not a file, cannot be read, is too long or is not UTF-8
  is refused by name (exit 78) before any request, never cut and never replaced by the default. Exactly `default` and
  `none` are the words; a file called `none` is written `./none`. A script run (`--script`) refuses the flag and ignores
  the key: a script writes its own `system` line.
- **Notes** tell what is true only now, as a message of their own written before the message of the run that needs it,
  never in the system text, so the prefix a server has cached never moves. The `place` note, once per session when its
  first run starts: the work folder, the platform, commands run with `sh` (a session with no tool has no shell, so the
  note leaves that out), today's date in UTC (a timezone needs a dependency, so the note says UTC and the date is that
  of the run that wrote it, never refreshed) and whether the folder is in a git repository. The `unattended` note at the
  start of a `tongs run` whose session's last attention note is not `unattended`: nobody can answer, decide and say what
  you assumed. The `attended` note at the start of a chat run when the last one was `unattended`: a person is back. The
  `memory` note, after the place note and before the unattended one, when a notes file holds a line (see "Memory"). The
  `limit` note at the last turn. The chat shows each as one dim row, and `--json` and `--events` carry a `noted` event
  with the kind, the entry and the text. A message read from an `--inbox` is a note of its own kind, `message`, and its
  event is `received`. A session opened again keeps its header and gets no place note it did not have.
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

## Commands and flags

`tongs --help` and the help of each command (`tongs run --help`) print the same words and more: the exit codes, the
script format, the event names and the places the config file and the state directory can be. A word that is not a flag
is refused by name, a flag the command does not have is refused by name, and a value may follow a flag as the next
argument or after `=`.

| command | what it does |
|---|---|
| `tongs chat` | a terminal chat with tools in a work folder |
| `tongs run` | one task with the chat's tools and nobody to ask (`PROMPT`); or a script, or one prompt with no tools, with an outcome line per model turn (`--script`, `-p`) |
| `tongs sessions` | the sessions in the state directory, one line each (`tongs sessions list` is the same) |
| `tongs memory` | the notes earlier sessions saved: where the two files are and what they hold; `--edit` opens one in your editor |
| `tongs config` | the config file and the settings it gives; `--init` writes a starter file |
| `tongs doctor` | ask a server what it can do, in at most four small requests, and say what tongs will do about each gap; `--save` keeps what it measured |
| `tongs send` | one message to the inbox of a run or a chat that was started with `--inbox` |
| `tongs --help` | the help text (`-h` and `tongs help` print it too) |
| `tongs --version` | the version (`-V`) |

`tongs` typed alone in a terminal is `tongs chat`; with input or output piped it prints one line to standard error,
`no_command`, and exits 64. Every exit code has a name, listed in each `--help`; the ones that matter in a pipeline are
0 (done), 64 (a usage error), 78 (a config or setup error), 79 (`tongs run` ended without a whole answer, or at its own
bound), 80 (`tongs run PROMPT` has a whole answer but a call was refused) and 81 (its `--timeout` ran out).

### `tongs chat`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it `$TONGS_ENDPOINT`, then the chosen engine's ("What wins" below) |
| `--engine NAME` | an entry of `engines` in the config file; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--session ID` | reopen this session, in the folder it was started in |
| `--here` | with `--session`: open a session of another folder in this one, on purpose |
| `--new` | a new session (the default) |
| `-c, --continue` | reopen the session of this folder used last |
| `--work DIR` | the folder the tools may read and change; default the current directory |
| `--no-tools` | no tools: the model only talks, and no MCP server starts |
| `--no-mcp` | start none of the config file's MCP servers |
| `--no-memory` | tell a new session none of the notes earlier sessions saved, give the model no `remember` or `forget`, and read and write no notes file |
| `--allow-all` | let `/mode all` be chosen in this chat |
| `--no-project-file` | do not read `AGENTS.md` or `CLAUDE.md` into a new session |
| `--system SETTING` | the system text of a new session: `default`, `none` or the path of a text file that replaces the default text |
| `--theme NAME` | `dark` or `light` |
| `--reduced-motion` | nothing moves on screen |
| `--inbox FILE` | a file whoever started the chat appends messages to, one JSON line each; the chat's model reads them between requests (see "Running tongs from another program" in `docs/guide.md`) |
| `--outbox FILE` | give the model of a new session a `tell` tool that appends one JSON line to this file |
| `--sandbox NAME` | `work-folder` or `off`: whether a command the model runs may write only in the work folder and a temp folder; default the file's `sandbox`, else `work-folder` where this machine can enforce it |
| `--shell-env NAME` | repeatable: also give the variable NAME of tongs's own environment to the commands the model runs and to the MCP servers (only the name is recorded; one that is not set is skipped and said once) |
| `--effort WORD` | how much the model is asked to reason: `off`, `low`, `medium`, `high`, `xhigh` or `max`, sent the way the engine's `effort_field` in the config file says (`reasoning_effort` for a level, `thinking` or `template_kwargs` for `off`, `reasoning_budget` for a number of tokens of thinking: low 1024, medium 4096, high 16384, xhigh 32768, max -1, where -1 is no cap, and `off` there is `{"enable_thinking":false}` in the first header); a value the entry does not declare is refused by name. An engine whose `effort_field` is `reasoning_budget` (or whose kept facts say it takes a budget, see `tongs doctor --save`) is asked for `medium` when no effort is set anywhere, and tongs says so once |
| `--add-dir PATH` | repeatable: also let the file tools read, list and search the folder PATH, and write and edit in it; `PATH:ro` for reading only; recorded in the session |
| `--model NAME` | the model to ask for; default the one the server serves |
| `--reuse SPEC` | the server's reuse rule, which backs each request's floor and verdict |
| `--exclusive` | tongs is the server's only client |
| `--state-dir DIR` | where the journals are kept |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `-h, --help` | the help text |

### `tongs run`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it `$TONGS_ENDPOINT`, then the chosen engine's ("What wins" below) |
| `--script FILE` | the script of directives to run; not with `-p` or a PROMPT |
| `-p, --prompt TEXT` | run one user turn with no tools: the answer on stdout, the outcome line on stderr |
| `--engine NAME` | an entry of `engines` in the config file; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--model NAME` | the model to ask for; default the one the server serves |
| `--reuse SPEC` | the server's reuse rule, which backs each request's floor and verdict |
| `--exclusive` | tongs is the server's only client |
| `--state-dir DIR` | where the journal is kept |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `--show` | also print the answer's text to stdout (with `-p` it is always on); not with a PROMPT |
| `--events` | also print every event as a JSON line to stderr; not with a PROMPT |
| `--no-project-file` | with `-p` or a PROMPT: do not read `AGENTS.md` or `CLAUDE.md` |
| `--system SETTING` | with `-p` or a PROMPT: `default`, `none` or the path of a text file for the system text; not with `--script` |
| `--mode MODE` | with a PROMPT: `ask` (the default), `edits`, `plan` or `all`; a call that would ask is refused by name |
| `--max-turns N` | with a PROMPT: the most model turns before it stops (exit 79); default 100 |
| `--timeout SECONDS` | with a PROMPT: stop the run after this long, counted from the first request (exit 81); a server still loading its model after this many seconds ends the run before it starts (exit 81); default none |
| `--json` | with a PROMPT: every event as a JSON line on stdout and a last `result`; not with `--quiet` |
| `--json-deltas WORD` | with `--json`, `on` (the default) or `off`: `on` writes a line for every streamed piece of text or reasoning; `off` writes one line a finished block, holding all of it |
| `--quiet` | with a PROMPT: the final text alone, no rows and no summary line; a refusal, a `no sandbox` line and a `shell_env_not_set` line still print |
| `--work DIR` | with a PROMPT: the folder the tools may read and change; default the current directory |
| `--session ID` | with a PROMPT: go on in this session, in the folder it was started in |
| `--here` | with `--session`: open a session of another folder in this one, on purpose |
| `-c, --continue` | with a PROMPT: go on in the session of this folder used last |
| `--no-tools` | with a PROMPT: no tools, so the model only talks and no MCP server starts; not with `--mode` |
| `--no-mcp` | with a PROMPT: start none of the config file's MCP servers |
| `--no-memory` | with a PROMPT: as `tongs chat --no-memory` |
| `--inbox FILE` | with a PROMPT: a file whoever started the run appends messages to, one JSON line each; the run reads them between requests, and goes on instead of ending when one is waiting |
| `--outbox FILE` | with a PROMPT: give the model of a new session a `tell` tool that appends one JSON line to this file, for whoever started the run; not with `--no-tools` |
| `--sandbox NAME` | with a PROMPT: `work-folder` or `off`, as `tongs chat --sandbox`; `work-folder` asked for by name where this machine cannot enforce it ends the run before its first request (exit 78) |
| `--shell-env NAME` | with a PROMPT: repeatable, as `tongs chat --shell-env` |
| `--effort WORD` | with a PROMPT: as `tongs chat --effort` |
| `--add-dir PATH` | with a PROMPT: repeatable, as `tongs chat --add-dir` |
| `-h, --help` | the help text |

### `tongs sessions`

| flag | what it does |
|---|---|
| `--state-dir DIR` | where the journals are kept |
| `-h, --help` | the help text |

### `tongs memory`

| flag | what it does |
|---|---|
| `--edit` | open the notes file of this folder in `$VISUAL` or `$EDITOR`, whichever is set first; nothing is printed |
| `--user` | with `--edit`: the notes file for every folder |
| `--work DIR` | the folder whose notes are shown; default the current directory |
| `--state-dir DIR` | where the notes files are kept (in `memory/` below it) |
| `-h, --help` | the help text |

### `tongs send`

| flag | what it does |
|---|---|
| `--to ID` | the session whose inbox gets the message, found in its journal; give this or `--inbox` |
| `--inbox FILE` | the inbox file itself; give this or `--to` |
| `--from NAME` | who the model is told the message is from; default `user` |
| `--state-dir DIR` | with `--to`: where the journals are kept |
| `-h, --help` | the help text |

### `tongs config`

| flag | what it does |
|---|---|
| `--config FILE` | the config file to read, or with `--init` to write |
| `--engine NAME` | show the settings of this engine instead of the file's `default` |
| `--init` | write a starter config file where the config goes, only if there is none |
| `--system` | print the system text a new session started here would send, to stdout and nothing else |
| `--no-tools` | with `--system`: the text of a session with no tools |
| `-h, --help` | the help text |

`tongs config get KEY`, `tongs config set KEY VALUE` and `tongs config unset KEY` read, write and remove one key of the file: see "Make it yours".

### `tongs doctor`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it the endpoint of the engine `--engine` names, else `$TONGS_ENDPOINT`, else the file's default engine's |
| `--engine NAME` | an entry of `engines` in the config file; without it the file's `default`; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--model NAME` | the model to ask about; default the one the server serves |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `--state-dir DIR` | where `--save` keeps what it measured |
| `--json` | print one JSON object with the same facts instead of the rows |
| `--save` | keep what was measured (the reuse rule, the prompt rate) as this engine's facts, source probed, and the thinking budget the server declares at `/props`, source declared; without it nothing is written |
| `-h, --help` | the help text |

## Make it yours

Every setting that is a choice has a key in the config file, and where a flag or a variable exists it wins: flag, then
variable, then file, then the built-in default. `tongs config` prints every setting and where it came from.
This file bounds a run and quietens the end-of-turn line:

```json
{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true }
  },
  "theme": "light",
  "max_turns": 40,
  "timeout": 900,
  "show": {
    "speed": ["first_token"],
    "meter": false,
    "splash": false
  }
}
```

`tongs config set show.speed off` changes one key in the file without touching the rest of it (your comments and spacing
stay), `tongs config get show.speed` prints the value in force and `tongs config unset show.speed` removes it. In the chat,
`/config` lists the settings and `/set speed off` changes what the chat shows for that chat only. The whole list of keys,
which flag has which key, and what each `show` key leaves alone is in [`docs/config.md`](docs/config.md).

## The config file

`tongs` reads one JSON file, so a server you use every day is a name and not four flags. A line that starts with `//` is
a comment (the starter file explains its keys that way; no other form of comment is read). No file means the flags and
`$TONGS_ENDPOINT` are all there is, as before.

```
{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true },
    "hosted": { "endpoint": "https://api.example.com/v1", "model": "MODEL-NAME", "key_env": "EXAMPLE_API_KEY" }
  },
  "mcpServers": {
    "files": { "command": "some-mcp-server", "args": ["--root", "."], "env": { "LOG_LEVEL": "warn" } }
  },
  "theme": "dark",
  "reduced_motion": false,
  "notify": "bell"
}
```

```
$ tongs config --init              # writes a starter file with comments where none exists, never over one that is there
$ tongs chat                       # the default engine
$ tongs chat --engine hosted       # another one
$ tongs run --engine hosted --script s.txt --model other   # a flag beats the engine's field
$ tongs config --engine hosted     # what that resolves to, as `key value` lines, secrets left out
```

- **Where it is.** `--config FILE`, then `$TONGS_CONFIG`, then `$XDG_CONFIG_HOME/tongs/config.json`, then
  `$HOME/.config/tongs/config.json` (on macOS too). A file named by `--config` or `$TONGS_CONFIG` must exist; a missing
  file at the platform's place is simply no config. The first two are taken as typed, so a relative path is read
  against the folder tongs was started in (not `--work`). `tongs config` prints the place as `config_path`.
- **What wins.** A flag wins over the chosen engine's field. `--engine` names the engine; with none, `default` applies,
  unless the server's address was given by hand with `--endpoint` or `$TONGS_ENDPOINT`: then no engine is chosen, so
  the default engine's model and key never ride along to an address it did not name. With `--engine NAME`,
  `$TONGS_ENDPOINT` is not read at all: the engine's key goes to the engine's own address, or to one you typed as
  `--endpoint`, never to one that was only exported. `tongs config` prints `tongs_endpoint ignored (an engine is
  named)` when that happens. The one other variable is `$TONGS_REDUCED_MOTION`: `1`, `true`, `on` or `yes` turns
  reduced motion on, `0`, `false`, `off` or `no` turns it off (any case), empty is as unset, and any other value is
  refused by name (exit code 78). The flag wins over it and it wins over the file, whichever engine is named;
  `tongs config` shows what set it as `reduced_motion_source`.
- **The keys are checked strictly.** An unknown key, a wrong type, a repeated key or invalid JSON is refused by its key
  path (or line and column) with exit code 78, before the server is asked. The file's shape is checked then, and its
  values when a command uses them.

### Keys of the file

| key | what it is |
|---|---|
| `default` | the engine used when `--engine` is not given: a name under `engines` |
| `engines` | named engines, each with the keys of an engine below |
| `mcpServers` | named MCP servers, each with the keys of an MCP server below (`tongs chat` and `tongs run PROMPT`) |
| `permissions` | the `allow` and `deny` lists of rules (`tongs chat` and `tongs run PROMPT`) |
| `system` | `default`, `none` or the path of a text file: the system text of a new session of `tongs chat` and `tongs run` (`--system` wins) |
| `theme` | `dark` or `light`, for `tongs chat` |
| `reduced_motion` | `true` turns `--reduced-motion` on, for `tongs chat` |
| `sandbox` | `work-folder` or `off`: whether a command the model runs may write only in the work folder and a temp folder (`tongs chat` and `tongs run PROMPT`; `--sandbox` wins) |
| `shell_env` | a list of variable names of tongs's own environment the shell and the MCP servers get besides the default ones (`tongs chat` and `tongs run PROMPT`; `--shell-env` names add to it) |
| `add_dirs` | a list of folders, `PATH` or `PATH:ro`, the file tools reach beside the work folder (`tongs chat` and `tongs run PROMPT`; `--add-dir` adds to it) |
| `effort` | `off`, `low`, `medium`, `high`, `xhigh` or `max`: the reasoning effort of an engine whose entry declares it takes it (`effort_field`, `effort_levels`); an engine's own `effort` wins, `--effort` wins over both |
| `notify` | `bell` (the default), `osc9` or `off`: how the chat calls you back to a window you left |
| `history` | `on` (the default) or `off`: whether the chat keeps the prompts you send |
| `memory` | `on` (the default) or `off`: whether a new session is told the notes earlier sessions saved and the model can save and remove notes (`tongs chat` and `tongs run PROMPT`; `--no-memory` wins) |
| `max_turns` | a whole number of 1 or more: the most model turns of `tongs run PROMPT` (`--max-turns` wins); the chat has no such bound |
| `timeout` | a whole number of seconds, 1 or more: how long `tongs run PROMPT` may take from its first request (`--timeout` wins) |
| `show` | what the chat and the summary of `tongs run PROMPT` show, with the keys below; every key is optional |

### Keys of show

| key | what it is |
|---|---|
| `speed` | `all` (the default), `off`, or a list of `decode`, `prompt` and `first_token`: which parts of the speed figures stand after `done in` on the end-of-turn line and in the summary of `tongs run`; `/stats` and `--json` always carry every figure |
| `meter` | `true` (the default) or `false`: the reuse meter row after a turn; a turn whose reuse fell below the floor is drawn whatever this says |
| `thinking` | `true` (the default) or `false`: the rows of the model's reasoning, live and as `thought for 3s` |
| `notes` | `true` (the default) or `false`: the dim rows that say what tongs told the model |
| `splash` | `true` (the default) or `false`: the drawing that opens a chat; `false` opens it with the one-row header |
| `eyes` | `true` (the default) or `false`: Gleed's eyes at the left of the status rule; `false` draws the rule as a narrow terminal has it, the words from its first cell |
| `endpoint` | `true` (the default) or `false`: the line, once at the start and after a move to another engine, that says the engine is not on this machine and gets the whole conversation and every file the model reads; never said for an engine on this machine |

No `show` key hides a refusal, an error, an approval, the warning that the sandbox is off, or the wait before a retry.

### Keys of an engine

| key | what it is |
|---|---|
| `endpoint` | the server's address, as `--endpoint` |
| `model` | the model to ask for, as `--model` |
| `reuse` | the reuse rule, as `--reuse` |
| `exclusive` | `true` when tongs is the server's only client, as `--exclusive` |
| `key_env` | the name of the variable that holds the bearer key, as `--key-env`; never the key |
| `context` | the server's context window in tokens (1 to 1000000000), for `tongs chat` and `tongs run PROMPT` |
| `compact_at` | percent of `context` (1 to 99) or `"off"`: when the chat compacts by itself, and a `tongs run PROMPT` after its answer; 75 if absent |
| `reasoning` | `send` (the default) or `drop`: whether the model's reasoning text goes back to the server, for sessions started on this engine |
| `effort_levels` | a list of `low`, `medium`, `high`, `xhigh` and `max`: the `reasoning_effort` values this server is known to take (only you can say); with none listed `--effort` is refused by name |
| `effort` | `off` or one of those levels: what this engine's requests ask for when `--effort` says none; wins over the file's `effort`, and must be a value the engine declares it takes |
| `effort_field` | `reasoning_effort`, `thinking`, `template_kwargs` or `reasoning_budget`: how this server takes an effort, declared and never guessed from the address; `reasoning_effort` sends that request field for each level in `effort_levels`, `thinking` sends `"thinking":{"type":"disabled"}` for `off`, `template_kwargs` writes `{"enable_thinking":false}` as the session's render settings for `off`, in its first header, so only a session's start can ask for it, and `reasoning_budget` sends `"reasoning_budget":N`, a cap on the thinking in tokens, for every level (`effort_levels` is not read: the number is the level's) and writes the same render settings for `off`; with none declared `--effort` is refused by name, unless the kept facts of the connected engine say it takes a budget (`tongs doctor --save` of a server whose `/props` declares `reasoning_budget` as `request`), which then reads as `reasoning_budget`; an entry that declares a field keeps it |
| `effort_budgets` | for `effort_field` `reasoning_budget` only: an object that gives a level its own tokens, a whole number from 0 up or `-1` for no cap (`low`, `medium`, `high`, `xhigh`, `max`; the defaults are low 1024, medium 4096, high 16384, xhigh 32768, max -1); the whole table must rise with the level, and `-1` is allowed only on the last |
| `vision` | `true` or `false`: whether the engine takes images; `false` is final, `true` is believed unless the server declares it takes none (`/props` `modalities.vision`), and with none written the server's declaration decides |

### Keys of an MCP server

| key | what it is |
|---|---|
| `command` | the program to start (required) |
| `args` | an array of strings passed to it |
| `env` | an object of variable names and the values it is started with |

### Keys of permissions

| key | what it is |
|---|---|
| `allow` | an array of rules: a call one of them matches runs without asking |
| `deny` | an array of rules: a call one of them matches is refused |

- **`history`** is `on` (the default) or `off`: whether `tongs chat` keeps the prompts you send, in plain text, in a
  history file of the folder under the state directory and reads them back in the next chat of the folder. Another word
  is refused by key path. `tongs config` prints the value as `history`.
- **`memory`** is `on` (the default) or `off`: `off` is `--no-memory` for every command: no note, no `remember` or
  `forget` tool, and no notes file read or written. Another word is refused by key path. `tongs config` prints the
  value as `memory`. See "Memory" above.
- **`notify`** is `bell` (the default), `osc9` or `off`: how `tongs chat` calls you back to a window you left. `osc9`
  writes `ESC ] 9 ; <text> BEL` with the fixed text `tongs: turn ended` or `tongs: approval needed`, for terminals
  that show it as a desktop notification; tongs does not detect the terminal. Another word is refused by key path.
  `tongs config` prints the value as `notify`.
- **`context` and `compact_at`**, in an engine's entry, are for `tongs chat` and `tongs run PROMPT`. `context` is the
  server's context window in tokens (1 to 1000000000). With none written, the chat reads it from the server's `/props`
  (`llama-server` and `bloomery-serve` both declare it there) and says so at the start, as a row that names the number
  and where it came from (and again after a `/model` switch); a server that declares none leaves the window unknown, and
  it is never guessed. A `context` in the file is your own word and wins: when the server declares another number the
  chat names both, uses the file's, and says how to settle it. The window lets the status line show the share of the
  window the last prompt took, and it is what makes automatic compaction possible. `compact_at` is the percent of that
  window (1 to 99) at which the chat compacts by itself between turns, or `"off"`; with none written it is 75. A
  `tongs run PROMPT` does the same once, after a whole answer, before it exits (`docs/commands.md`), and knows only a
  `context` written in the file: a run does not read the server's. A percent with no `context` in the file is refused
  by key path, since it would be a share of nothing the file names. With no window known at all, nothing compacts by
  itself; `/compact` and the server's own refusal (which names what can succeed) are left. `tongs config` prints both
  as `context` and `compact_at` (what the file says: the server's number is read only by a chat, when it connects).
- **`reuse` and `exclusive`**, in an engine's entry, are the flags of the same names written once. `"reuse":
  "live-append:1"` with `"exclusive": true` is the rule `tongs run --help` gives for `llama-server` and `bloomery-serve`,
  with tongs as their only client; a server that is shared reads `exclusive` off. With no `reuse`, a request that
  reports counts gets `no_floor`. `tongs config --init` writes both on its `local` engine.
- **`reasoning`**, in an engine's entry, is `send` (the default) or `drop`: whether a model's reasoning text goes back to
  the server with the answer it came in, for sessions started on that engine. `drop` is for a server that refuses the
  field; a session keeps the rule it started with. Another word is refused by key path.
- **`vision`**, in an engine's entry, is `true` or `false`: whether the engine takes images. `false` is final; `true` is
  believed unless the server declares that it takes none at `/props` (`modalities.vision`), which it knows better; with
  none written, the server's declaration decides, and with neither no image is sent and `read` says how to set the key.
  A server that is believed to take images and says in its own words that it takes none fails the run `image_refused` with
  that message (any other 400 keeps its own error and gains one hint); set `vision = false` for that engine and
  branch before the call that made the picture. `tongs config` prints the value as
  `vision`, `-` when none is written.
- **No secret in the file.** `key_env` names the environment variable that holds the key. An MCP server's `env` is
  written in the file as values: tongs has no form yet that takes a server's variable from your environment by name,
  so a secret a server needs is in the file in plain text if you put it there, which is your choice until there is
  one. `tongs config` prints the names of a server's variables, never their values.
- **`permissions`** has two lists of rules, `allow` and `deny`: `"read"`, `"shell(git status)"`,
  `"shell(cargo test *)"`, `"mcp__files__*"`. A deny rule refuses the call and the model is told which rule; an allow
  rule lets it run without asking, but a shell command with an operator (`;` `&` `|` `` ` `` `$` and the like) never
  matches one. Plan mode and deny rules come before allow rules. A rule that does not parse stops the chat before it
  starts, naming the rule and its column. Rules match text and are not a sandbox. The grammar and the order are in
  `docs/permissions.md`.
  What does hold a command is the operating system: a command the model runs with `shell`, in `tongs chat` and in
  `tongs run PROMPT`, can write only in the work folder and a temp folder made for the session (Landlock on Linux 6.2
  or later, `sandbox-exec` on macOS), unless you set `sandbox` to `off`; it limits writes, not reads or the network, and
  where the machine cannot enforce it the session says so by name (`docs/permissions.md`, "The sandbox").
- **`mcpServers`** lists MCP servers that speak stdio: a name, the `command` and its `args` (run without a shell), and
  the `env` that is set for that server beside the variables a `shell` command gets. `tongs chat` starts them all at
  once before the first session, and `tongs run PROMPT` before its session, in the folder the tools work in (`--work`,
  else the current one), so a path a server takes as `.` is that folder. The model sees each tool as `mcp__NAME__TOOL`,
  and every call asks unless the mode or a rule of the config file decides it first (`docs/permissions.md`). A
  `tongs run PROMPT` has nobody to ask, so it refuses a call that would ask, by name. A server's name is 1 to 32 of
  `a-z`, `0-9` and `_` (it becomes part of a tool name, so no `-`). `--no-mcp` starts none and says nothing;
  `--no-tools` starts none either. A server that fails to start is named (`mcp_start_failed`) and the chat or the run
  goes on without it. `tongs run -p` and `tongs run --script` have no tools, so they start no server. Details,
  including how the servers are ended, are in `docs/mcp.md`.

## Sessions on disk

Everything tongs keeps is under one state directory: `--state-dir DIR`, else `$XDG_DATA_HOME/tongs`, else
`$HOME/.local/share/tongs` on Linux, and `$HOME/Library/Application Support/tongs` on macOS (a variable that is unset,
empty or not an absolute path is skipped).

```
STATE/sessions/ID/journal.jsonl   the session: one JSON object a line, only ever appended to
STATE/sessions/ID/lock            held while a chat or a run has the session open
STATE/sessions/history/           the prompt history, a file for each work folder
STATE/memory/user.md              the notes for every folder (plain text, yours to edit)
STATE/memory/projects/KEY.md      the notes of one work folder; KEY names the folder as its prompt history's does
STATE/tmp/                        the files of your editor while Ctrl-G or /edit has it
```

- The journal is the truth: every request is made from it, a branch is a path in it, and `tongs chat --session ID`
  reads it back. Its first line records the folder the session was started in. A journal line carries its format
  version `v`; this build reads v1 and refuses another by name (`unknown_version`).
- A session is open in one chat or run at a time. A second one is refused as `locked`. `tongs sessions` reads the
  journals without taking their locks, so it works beside an open chat.
- `tongs sessions` prints one line for each session, in the order they were made: `ID LAST-ACTIVITY (UTC) TURNS HEADS
  LAST-VERDICT FOLDER TITLE`. A journal that cannot be read is listed with the reason.
- The journals hold every message, every file the model read and the output of every command, as plain text; so does
  the history, and so do the notes files. `SECURITY.md` says who can read them and what that means.

## What does not exist yet

An ACP or RPC mode, the adapter that uses what a server offers beyond the OpenAI API (forked and saved cache
states), background jobs, Windows. Tool calls that change files are not undone when you switch branches: a branch is a
branch of the conversation, not of the folder. The journal format is v1, and before 1.0 a minor version may change it
(`CHANGELOG.md`). `docs/ideas.md` holds what is planned and not built.

## Compared

Two result files hold measurements of tongs beside other agent programs installed on the same machine. The tables below
copy their numbers without change. Each names the date, the machine, tongs's commit and every program's version as the
file gives them, and the conditions follow it. A newer tongs build and newer versions of the others will differ. The
files are the record: `tools/bench/results/2026-12-11-gb10-linux.md` and `tools/bench/results/2026-12-10-m4pro.md`.
The Apple table was made with `tools/bench/startup.py` (size and `--version`) and `tools/bench/tui.py` (first screen
and idle); the Linux file writes its own method and no script in this tree runs it. A program with no version in its
file is left out of the table. What the binary's bytes are is in `docs/size.md`.

### Linux, 2026-12-11

tongs commit `46991c0`, a GB10 (10 X925 cores at 3.9 GHz and 10 A725 cores at 2.8 GHz, 121 GiB), Linux 7.0 aarch64.

- Every command ran pinned to the X925 cores, in an empty network namespace with only loopback up, with a warm page
  cache and no account or API key. Cold start was not measured.
- **install bytes** is the bytes of the install prefix (`du -sb`), a hard-linked binary counted once; the node runtime a
  JS tool needs is in its own column. Package caches and each tool's state folder are left out. The tongs build here is
  the default cargo release profile at that commit, before the repository had a release profile; with the profile of
  0.1.0 the same target is 7.2 to 7.4 MB (`docs/size.md`). That commit is also before the workspace version moved from
  0.0.0 to 0.1.0, so the version column says `tongs 0.0.0`, which is what that binary printed; a build of 0.1.0 prints
  `tongs 0.1.0`.
- **--version** and **--help** times are from hyperfine 2.0.0, 3 warm-up runs and 30 runs, the sd over the runs' wall
  time. **Peak RSS** is `/usr/bin/time -v`, median of 5.
- **Idle** columns: the program started in a 120x40 pseudo-terminal; first byte is from just before the fork to the
  first output byte, quiet to the last output byte; RSS is the sum over the process tree two seconds after the output
  stopped, median of 10. The idle screens are not the same state: tongs sits in its chat composer attached to a local
  fake server; the others sit on a login, trust or provider screen, because none can reach a chat without an account.
- claude's idle screen could not be measured: offline it prints a notice and exits (`n/m`). opencode 2.5.1 starts a
  background service that outlives its terminal UI; its idle row counts both.
- The machine was shared: CPU pressure (some, avg10) was at most 0.72 during the start rows and 2.13 during the RSS
  rows, and two other processes at about 100 % ran throughout.

| tool | version | install kind | install bytes | node bin bytes | --version ms mean ± sd (min) | --help ms | peak RSS --version MiB |
|---|---|---|---|---|---|---|---|
| tongs | tongs 0.0.0 | cargo build --release (default profile), unstripped | 12474408 | - | 0.59 ± 0.05 (0.52) | 0.64 ± 0.14 (0.53) | 3.5 |
| tongs-stripped | tongs 0.0.0 | same binary after strip(1) | 9115856 | - | 0.69 ± 0.15 (0.58) | 0.69 ± 0.11 (0.55) | 4.7 |
| claude | 2.1.341 (Claude Code) | npm i -g @anthropic-ai/claude-code (one native binary, hard-linked twice, counted once) | 322117665 | - | 8.27 ± 0.74 (7.25) | 44.4 ± 0.8 (43.5) | 33.3 |
| codex | codex-cli 0.177.0 | GitHub release binary (musl) | 296758304 | - | 2.19 ± 0.14 (1.98) | 3.16 ± 0.56 (2.39) | 14.3 |
| opencode | opencode v2.5.1 | GitHub release binary (latest release; npm lags) | 267832312 | - | 69.0 ± 15.0 (49.8) | 91.5 ± 4.7 (79.8) | 86.4 |
| opencode-npm | 1.19.6 | npm i -g opencode-ai (native binary, hard-linked twice, counted once) | 212658562 | - | 264.1 ± 34.5 (242.6) | 246.9 ± 2.8 (242.5) | 132.6 |
| gemini | 0.73.0 | npm i -g @google/gemini-cli (JS bundle, needs node) | 102789262 | 153185128 | 749.9 ± 5.8 (738.4) | 748.5 ± 7.8 (731.1) | 213.3 |
| pi | 0.73.1 | npm i -g @mariozechner/pi-coding-agent (JS, needs node) | 150288707 | 153185128 | 312.9 ± 23.8 (290.5) | 311.3 ± 5.6 (295.6) | 145.2 |
| aider | aider 0.86.2 | pip into a venv (python 3.12) | 639853526 | - | 336.3 ± 17.7 (318.0) | 343.0 ± 13.2 (323.3) | 70.8 |
| crush | crush version v1.0.0 | GitHub release binary | 104464544 | - | 16.3 ± 0.9 (15.4) | 19.6 ± 2.6 (17.0) | 56.2 |
| goose | 1.63.0 | GitHub release binary | 201024008 | - | 3.69 ± 0.40 (3.34) | 4.02 ± 0.18 (3.77) | 26.7 |

| tool | version | idle RSS MiB (tree, median) | first byte ms | quiet ms | idle screen |
|---|---|---|---|---|---|
| tongs | tongs 0.0.0 | 9.2 | 25.6 | 44.2 | 10/10 reached |
| tongs-stripped | tongs 0.0.0 | 9.5 | 25.5 | 44.2 | 10/10 reached |
| claude | 2.1.341 (Claude Code) | n/m | 50.0 | n/m | 0/10 reached |
| codex | codex-cli 0.177.0 | 110.4 | 258.4 | 322.6 | 10/10 reached |
| opencode | opencode v2.5.1 | 436.8 | 53.0 | 559.5 | 10/10 reached |
| opencode-npm | 1.19.6 | 763.1 | 336.7 | 1452.7 | 10/10 reached |
| gemini | 0.73.0 | 448.0 | 790.0 | 1143.8 | 10/10 reached |
| pi | 0.73.1 | 150.2 | 303.1 | 320.1 | 10/10 reached |
| aider | aider 0.86.2 | 183.3 | 286.8 | 404.4 | 10/10 reached |
| crush | crush version v1.0.0 | 85.8 | 52.5 | 69.5 | 10/10 reached |
| goose | 1.63.0 | 31.2 | 5.8 | 5.8 | 10/10 reached |

### Apple, 2026-12-10

tongs commit `89e81c0`, an Apple M4 Pro, Darwin 27.2.0; that commit is before the workspace version moved from 0.0.0 to
0.1.0, so the version column says `tongs 0.0.0`, which is what that binary printed. The first table is `--version`,
median of 20 warm runs (max in brackets). The second is a 100x30 pseudo-terminal with a scratch HOME and 20 s idle,
median of 3 runs; its file gives no version column, so the versions here are those of the same file's first table. In
the second table each program shows whatever it shows a person on a fresh machine: for most a sign-in or first-run
screen, and tongs, which has no sign-in, is pointed at a server on the machine that answers only the model list and
shows its chat. The `--version` runs are warm: that machine cannot drop its file cache without root, so no run there is
a cold start. opencode did not start on this machine and has no version in the file, so it is not in these tables.

| harness | version | installed | counted | wall | CPU | peak memory |
|---|---|---:|---|---:|---:|---:|
| tongs | tongs 0.0.0 | 9.2 MB | one binary | 3.5 ms [4] | 2.5 ms | 6.7 MB |
| codex | codex-cli 0.166.0 | 426.7 MB | release folder | 9.5 ms [11] | 7.2 ms | 19.3 MB |
| grok | grok 1.0.94 (49fbe53cca3a) | 191.8 MB | one binary | 9.6 ms [11] | 7.8 ms | 21.2 MB |
| claude | 2.1.341 (Claude Code) | 313.7 MB | one binary | 10.3 ms [11] | 8.9 ms | 26.0 MB |
| crush | crush version v0.89.0 | 92.7 MB | one binary | 23.6 ms [30] | 26.2 ms | 55.6 MB |
| agy | 1.5.27 | 266.0 MB | one binary | 57.7 ms [60] | 81.7 ms | 137.1 MB |
| pi | 1.9.0 | 246.5 MB | packages + node | 121.2 ms [129] | 142.3 ms | 120.5 MB |
| aider | aider 0.85.1 | 773.6 MB | packages + python | 319.7 ms [344] | 312.7 ms | 69.3 MB |
| gemini | 0.38.2 | 237.8 MB | packages + node | 387.3 ms [418] | 437.2 ms | 241.3 MB |

| harness | version | first output | first screen drawn | idle memory | processes | idle CPU | drawn while idle |
|---|---|---:|---:|---:|---:|---:|---:|
| tongs | tongs 0.0.0 | 21 ms | 40 ms | 11.4 MB | 1 | 0 ms | 0 bytes |
| codex | codex-cli 0.166.0 | 9 ms | 316 ms | 76.9 MB | 1 | 10 ms | 0 bytes |
| crush | crush version v0.89.0 | 1515 ms | 1550 ms | 92.1 MB | 1 | 40 ms | 28 bytes |
| grok | grok 1.0.94 (49fbe53cca3a) | 96 ms | 593 ms | 93.8 MB | 1 | 10 ms | 0 bytes |
| agy | 1.5.27 | 99 ms | 99 ms | 201.5 MB | 1 | 60 ms | 1353 bytes |
| claude | 2.1.341 (Claude Code) | 63 ms | 298 ms | 148.2 MB | 1 | 20 ms | 0 bytes |
| gemini | 0.38.2 | 862 ms | 862 ms | 559.6 MB | 2 | 300 ms | 12696 bytes |
| pi | 1.9.0 | 147 ms | 286 ms | 168.4 MB | 1 | 30 ms | 0 bytes |
| aider | aider 0.85.1 | 294 ms | 296 ms | 69.6 MB | 1 | 0 ms | 273 bytes |

These tables measure start-up, size and idle cost. They say nothing about how well any of the programs does a task.

## Build

```
cargo build --release --locked -p tongs-cli
./target/release/tongs chat --endpoint http://127.0.0.1:8080
./target/release/tongs chat --help
```

Rust 1.93 or newer is needed, and `rust-toolchain.toml` pins 1.93.1, which rustup installs by itself. The tests run in
CI on Linux (x86_64 and aarch64) and on macOS (arm64).

## The shape

- `tongs-core` is the library: the journal tree, the run loop, tools and their approval gate, the reuse arithmetic,
  and events as the one contract a front end reads. A desktop app links it.
- `tongs-tui` is the terminal UI as a pure crate: events in, frames out, its own renderer.
- `tongs-cli` is the `tongs` command over both.

The design is in `docs/design.md`. The working contract is `AGENTS.md`; the code-shape rules are
`docs/rust-quality.md`. What the binary's bytes are, and what was and was not cut to make it smaller, is in
`docs/size.md`. What tongs does not protect you from, and what it keeps on disk, is in `SECURITY.md`.

## Reporting and contributing

- A bug or a request: open an issue; the templates ask for the version (`tongs --version`), the platform, the server and
  the steps that show it.
- A security report does not go in a public issue: `SECURITY.md` says where it goes.
- A change: `CONTRIBUTING.md` says how one is checked and what a pull request must show. `CODE_OF_CONDUCT.md` says how
  we treat each other.

Written with AI help (Claude), reviewed and directed by the maintainer.

MIT.
