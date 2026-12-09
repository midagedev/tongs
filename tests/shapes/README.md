# tests/shapes — what two real servers answered

Responses of bloomery and of llama-server to the same short, synthetic requests, kept byte for byte so the adapter's
reading of an answer (design §4.1, §4.3) and the fake server's shapes are checked against what a server really sends.
Nothing in `cargo test` reaches a server; these files are read from disk.

## The sets

| directory | server | model | steps |
|---|---|---|---|
| `bloomery/` | bloomery-serve 0.4.6, release build, `/props` `build_info`: `bloomery-serve 0.4.6 (9572620802ce)` | Qwen4-35B-A3B, `UD-Q4_K_XL`, two shards, first shard `Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf` | 35 |
| `llama/` | llama-server, llama.cpp commit `79fb307792c43ed312ca512b27d16d77305c3a5f` (`/props` `build_info`: `b13129-79fb30779`) | the same file | 16 |
| `bloomery-inkling2/` | the same bloomery build | Inkling 2 Mini, `Inkling-2-Mini-UD-Q4_K_XL.gguf` | 35 |

Both servers ran one slot of 16,384 positions (`serve.sh`: bloomery `--ctx-size 16384 --parallel 1 --slot-save-path DIR`,
llama-server `-c 16384 -np 1 --no-webui`; every other flag at its default). llama-server was built from that commit as a
CUDA build (`cmake -G Ninja -DCMAKE_BUILD_TYPE=Release -DGGML_CUDA=ON -DLLAMA_OPENSSL=OFF -DLLAMA_BUILD_TESTS=OFF
-DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_SERVER=ON -DBUILD_SHARED_LIBS=OFF`, target `llama-server`, no package installed
for it). The machine and its card are not named here: read the `wall_ms` column as one run on one machine, not as a
published number.

**Both bloomery sets ran with `BLOOMERY_DRAFT=off`** (the `lever` line of their `meta.txt`). With the MTP draft file beside
the Qwen4 model and no lever set, bloomery-serve 0.4.6 stopped at load: `Weights::insert_derived: "blk.40.attn_q.weight" is
not a "derived." name` (exit 1, `code: refused`). The shapes here are the plain path's: one token a step, no draft. The
Inkling file has no draft file, so the lever changes nothing there.

Which seat has the cache routes, measured:

- **The Qwen3.8 seat, which serves the Qwen4 file, has all of them.** `bloomery/` holds `GET /cache`, `POST /cache/fork`
  (51: `tokens` 40, `appended_tokens` 40, `bytes` 259543968), a chat that names the fork (52: 40 of 56 prompt tokens cached),
  a second fork of the name (53: 409 `cache_exists`), a chat that names a cache nothing holds (54: 404 `cache_not_found`),
  save, files, clear, load, a chat after the load, a load of a missing file (404) and the delete and clear by name.
- **The Inkling 2 Mini seat runs no prompt cache and answers 501 `cache_unsupported`** to every fork (51, 53, 56, 57), every
  chat that names a cache (52, 54), `/cache/save` (61, 62), `/cache/load` (65, 68). `GET /cache` still answers 200, with
  `ram.limit_bytes` 0, and `/cache/files/delete` and a clear by name answer 404 for a name nothing holds (69, 70).

What the sets do not hold:

- **`cache_prefix_unstable` was not provoked.** The documented refusal is a fork whose last turn the template writes
  differently once a message follows it. The two forks that end on an assistant turn with reasoning (56: in
  `reasoning_content`; 57: a think block in the content) were both accepted, 200, on the Qwen4 file.
- **llama-server at this commit cannot load the Inkling file** (`check_tensor_dims: tensor 'blk.24.attn_q.weight' not
  found`), so there is no `llama-inkling2/`. llama-server has no cache routes, so `llama/` stops at step 41.

## Files

A step `NN-name` is one HTTP exchange; the number orders it and groups it (README of `tools/live`):

| file | holds |
|---|---|
| `NN-name.request.json` | the request body as sent, with `<model-path>` where a llama request names its model by path (absent for a `GET`) |
| `NN-name.headers` | the response's status line and headers, as received (CRLF line ends) |
| `NN-name.body` | the response's bytes after HTTP framing: a JSON text, or for a stream the `data:` lines as sent, ending `data: [DONE]` |
| `index.tsv` | per step: method, path, HTTP status, wall and first-byte milliseconds, bytes (one run each) |
| `meta.txt` | server build, model file name, context, step count, the `BLOOMERY_*` and `LLAMA_*` environment of the capture (`lever` lines), and any step skipped with its reason |

Steps 01–04 are the read routes, 10–14 the chat series (a cold request; a streamed one that extends it and its answer; its
exact repeat; a non-streamed extension; a streamed request whose first message differs), 20–22 the tool call and its result,
30–31 the thinking turn, 40–41 the two bad requests; 50–70 are bloomery's cache routes (fork, item request, refused and
unknown names, two forks that end on a reasoning turn, save, load). `tools/live/README.md` lists every
step.

`tools/live/shapes.sh counts tests/shapes/bloomery tests/shapes/llama` prints each chat step's token counts from `usage`
and from `timings`; `shapes.sh fields tests/shapes/bloomery tests/shapes/llama` prints the JSON fields only one of two sets
has.

## How they were made, and what was scrubbed

`tools/live/serve.sh SERVER start`, `serve.sh SERVER wait`, then `tools/live/capture.sh SERVER` on a freshly started server,
the files replaced as a whole, then a second `capture.sh` run into another directory whose file list was the same. The wall
times in `index.tsv` and the ids and `created` stamps in the bodies differ from run to run. The file lists and the token counts
were the same across two fresh starts of each set. A second pass on the same llama-server is not a fresh start: its prompt
cache holds the first pass's prompts, so step 10 is no longer cold (41 of 45 tokens cached in the second pass, 0 in the
first). Make a set on a fresh start.

Prompts are fixed, short English sentences (`capture.sh` holds them). Before a file is kept, the model's path and folder,
the state folder, both binary paths, the home folder and the machine's names are replaced as literals (the model's path by
`<model-path>`) in the files that hold them, the `Content-Length` of a body so rewritten is corrected, and a last scan fails
the capture on any absolute path or non-loopback address. Every other file is the bytes received.
`<model-path>` therefore stands where llama-server names its model by path
(`/v1/models` `id`, `/props` `model_alias` and `model_path`, the `model` of every chat answer). Nothing else was changed:
ids, timings, `created` stamps and `server_pid` are as the servers sent them.

To make a set again: start the server fresh (`serve.sh`), `capture.sh SERVER`, stop it. A new model or server goes in a
directory of its own: `capture.sh SERVER tests/shapes/NAME`.
