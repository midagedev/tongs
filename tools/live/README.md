# tools/live — the live lane

Real servers for the opt-in live tests (design §15.4), and the real response shapes the fake server (`tongs-fake`) and the
adapter are checked against. Nothing here runs in CI or in `cargo test`.

| script | does |
|---|---|
| `serve.sh` | starts, stops and watches one local server, `bloomery` or `llama` (llama-server), on loopback |
| `capture.sh` | sends a fixed list of requests to a running server and keeps each request, its response headers and its raw response bytes as fixtures in `tests/shapes/` |
| `shapes.sh` | reads captured sets: the token counts of each chat step (from `usage` and from `timings`) and the JSON fields two sets do not share |
| `selftest.sh` | checks the three scripts against a fake server (python3), with no model and no GPU |

Needs `bash` 3.2 or newer (macOS's own is enough), `curl` and `jq`; `selftest.sh` also needs `python3`.

## serve.sh

    export TONGS_LIVE_BLOOMERY_BIN=/path/to/bloomery-serve  TONGS_LIVE_LLAMA_BIN=/path/to/llama-server
    export TONGS_LIVE_MODEL=/path/to/model.gguf             # the first shard of a split set
    tools/live/serve.sh bloomery start        # background; pid file and log in the state dir
    tools/live/serve.sh bloomery wait         # polls GET /health until 200
    tools/live/serve.sh bloomery status       # running pid and /health's status, or stopped
    tools/live/serve.sh bloomery stop         # SIGTERM the recorded pid, wait for it to exit
    tools/live/serve.sh llama start -- --cache-ram 0     # words after -- go to the server's command line

| variable | default | |
|---|---|---|
| `TONGS_LIVE_BLOOMERY_BIN`, `TONGS_LIVE_LLAMA_BIN` | | the server binaries |
| `TONGS_LIVE_MODEL` | | the model file |
| `TONGS_LIVE_HOST` | `127.0.0.1` | the address both servers bind and the scripts call |
| `TONGS_LIVE_BLOOMERY_PORT`, `TONGS_LIVE_LLAMA_PORT` | `18431`, `18432` | |
| `TONGS_LIVE_CTX` | `16384` | one slot of this many positions on both servers |
| `TONGS_LIVE_WAIT_S`, `TONGS_LIVE_STOP_S` | `600`, `60` | the timeouts of `wait` and `stop` |
| `TONGS_LIVE_HOME` | `$XDG_STATE_HOME/tongs-live` or `~/.local/state/tongs-live` | pid files, logs and `cache-files/` |

bloomery is started with `--parallel 1 --slot-save-path <state>/cache-files`, so the cache routes that write files have a
folder; llama-server with `-np 1 --no-webui`. Everything else is the server's default. A pid is signalled only while its
command line holds the binary's path: a reused pid is refused (`pid-not-ours`), never killed. `stop` never uses SIGKILL.

| exit | name | when |
|---|---|---|
| 64 | `usage` | no or unknown server or command |
| 65 | `no-binary` | the binary variable is unset or not an executable file (for `stop` and `status` of a live pid too: it cannot be told from a reused pid without the path) |
| 66 | `no-model` | `TONGS_LIVE_MODEL` is unset or not a file |
| 67 | `already-running` | the server's pid file names a live process |
| 68 | `port-busy` | something already accepts connections on the port |
| 69 | `start-failed` | the server exited within two seconds of its start, or before `wait` saw it ready (the log's last lines are printed) |
| 70 | `not-running` | `status` or `wait` with no running server |
| 71 | `wait-timeout` | `/health` was not 200 in `TONGS_LIVE_WAIT_S`; the server is left running |
| 72 | `stop-timeout` | the pid did not exit in `TONGS_LIVE_STOP_S` after SIGTERM; it is left running |
| 73 | `bad-pid-file`, `pid-not-ours`, `no-state-dir` | the state dir or a pid file is wrong |
| 74 | `no-curl` | `curl` is not on `PATH` |

## capture.sh

    tools/live/serve.sh bloomery start && tools/live/serve.sh bloomery wait
    tools/live/capture.sh bloomery [OUT-DIR]       # default tests/shapes/bloomery

Start the server just before: step 10 is a cold request only on a fresh server (bloomery's cache is emptied by the script
itself, llama-server's is not). The script writes the whole set into `OUT-DIR.partial`, scrubs it, checks it and only then
replaces `OUT-DIR`. For each step `NN-name` it keeps `NN-name.request.json` (the body as sent), `NN-name.headers` (as
received) and `NN-name.body` (as received: a stream is the bytes the server sent, `data:` lines and the final
`data: [DONE]`), plus `index.tsv` (step, method, path, status, wall and first-byte milliseconds, bytes) and `meta.txt` (build, model file name, context, step count, and a `lever` line for each `BLOOMERY_*` or `LLAMA_*` variable the capture's shell holds: run `serve.sh` and `capture.sh` from one shell, so they are the server's).

The steps (the same prompts on both servers, short, neutral, English):

| steps | what |
|---|---|
| 01–04 | `GET /health`, `/v1/models`, `/props`, `/slots` |
| 10 | chat, one answer, a cold server |
| 11 | chat, streamed: the messages of 10, its answer as received and a new user message (the cached count counts the predecessor) |
| 12 | the same request again (an exact repeat) |
| 13 | chat, one answer: 11's messages, its streamed answer as received, a new user message |
| 14 | chat, streamed, a different first (system) message |
| 20–22 | one function tool: the call as one answer, as a stream, and the stream's call answered with a tool message (22 is skipped, and `meta.txt` says so, when the model made no call) |
| 30–31 | a thinking turn (`enable_thinking: true`), streamed and as one answer |
| 40–41 | two bad requests, both 400: `messages` that is no array, a body that is no JSON |
| 50–70 | bloomery only: `GET /cache`, `POST /cache/fork` and a chat naming the fork (`cache` field), a second fork of the name, a chat naming a cache that is not there, `GET /cache`, two forks that end on an assistant turn with reasoning (in `reasoning_content`, in a think block of the content); then a chat, `POST /cache/save` of the slot, a second save of the file, `GET /cache/files`, `POST /cache/clear`, `POST /cache/load`, `GET /cache`, a chat that extends the saved sequence, a load of a missing file, `POST /cache/files/delete`, `POST /cache/clear` by name |

Every chat step is `temperature: 0` with `stream_options.include_usage` where it streams. The cache steps accept any
status: a server that lacks a route, or a seat that runs no prompt cache, is recorded as it answers (`index.tsv` says
what each step got). Before the files are kept, the model's path and folder, the state dir, both binary paths, the home
directory, the machine's names and every comma-separated string of `TONGS_LIVE_SCRUB` are replaced as literals (the model
path by `<model-path>`), a rewritten body's `Content-Length` is corrected, and a last scan for absolute paths and
non-loopback addresses must find nothing.

| exit | name | when |
|---|---|---|
| 64 | `usage` | bad arguments |
| 65 | `no-curl`, `no-jq` | a tool is missing |
| 66 | `server-down` | `GET /health` is not 200 |
| 67 | `request-failed` | a request did not complete (connection, timeout) |
| 68 | `unexpected-status` | a chat or read step answered another status than 200 (400 for the bad ones); the partial files stay in `OUT-DIR.partial` |
| 69 | `machine-text` | the scan found a path or an address; the files stay in `OUT-DIR.partial` |

Variables: `TONGS_LIVE_MODEL` (its file name goes in `meta.txt`, its path is scrubbed), `TONGS_LIVE_HOME`,
`TONGS_LIVE_BLOOMERY_BIN`, `TONGS_LIVE_LLAMA_BIN` (scrubbed when set), `TONGS_LIVE_SCRUB`, `TONGS_LIVE_HOST`, the two ports,
`TONGS_LIVE_REQUEST_TIMEOUT_S` (300).

## shapes.sh

    tools/live/shapes.sh counts tests/shapes/bloomery tests/shapes/llama
    tools/live/shapes.sh fields tests/shapes/bloomery tests/shapes/llama

`counts` prints, for each chat step that answered 200, the prompt tokens and cached tokens from `usage`, `prompt_n` and
`cache_n` from `timings`, their sum and the wall milliseconds (`-` where an answer does not carry a field). `fields` prints,
per step both sets hold, each JSON field path (array positions written `[]`) only one of them has.

## selftest.sh

    bash tools/live/selftest.sh

Runs in about half a minute: `serve.sh`'s exit codes and its refusal to signal a stranger's pid, `capture.sh`'s series
(each request extends the previous one and its answer as sent, checked by a prefix model in the fake server), scrub,
the two refusals and the step list, and `shapes.sh`'s tables. It uses ports 18451 and up (`TONGS_LIVE_SELFTEST_PORT`).
