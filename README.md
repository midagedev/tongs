# tongs

An agent harness in Rust that knows what your inference engine remembers.

A local model reads its whole prompt again whenever the server's cache does not hold it. Most harnesses hide that:
they rewrite the prompt, switch branches or resume a session, and the wait that follows is a surprise. `tongs` keeps
the request's prefix stable, records what the server reported, and shows the cost of a move before you make it.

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

## What works today

- **`tongs chat`**: a terminal chat with tools in the work folder (`read`, `list`, `grep`, `edit`, `write`, `mv`, `shell`) against any
  OpenAI-compatible `/v1/chat/completions` server. It draws inline, so the conversation stays in your scrollback.
- **Approval before effect.** A write shows the diff it would make and a command shows itself; `y` allows once, `a`
  allows that kind for the branch, `n` rejects. Nothing is written or run before the answer.
- **The reuse meter.** After every run: how many prompt tokens the server reused and how many it read again, as the
  server reported them. With a stated reuse rule (`--reuse`), each request also gets a verdict: `met`, `missed`,
  `displaced`, `unknown`.
- **The conversation is a tree.** `Ctrl-T` opens it. Edit an earlier message and the conversation branches there;
  `r` asks for an answer again; `Enter` switches to another branch. Each place shows the most the next request would
  read again ("re-read up to 889"), and the meter of the next run shows what it really was.
- **Sessions.** Every session is an append-only journal on disk. `Ctrl-O` or `tongs sessions` lists them,
  `tongs chat --session ID` opens one again where it stopped.
- **Stop anywhere.** `Esc` stops a run; the partial answer stays in the journal and the next message goes on from it.
- **`tongs run`**: the same loop from a script file, one line of counts and a verdict per model turn, for checking
  a server's cache behaviour.

Checked against llama.cpp's `llama-server` and [bloomery](https://github.com/midagedev/bloomery)'s `bloomery-serve`.

## What does not exist yet

Compaction, an ACP/RPC mode, the adapter that uses what a server offers beyond the OpenAI API (forked cache states,
saved states), background jobs, Windows. Tool calls that change files are not undone when you switch branches: a
branch is a branch of the conversation, not of the folder. The journal format is v1 and may still change before a
release. There is no published crate or binary; build from source.

## Build

```
cargo build --release -p tongs-cli
./target/release/tongs chat --endpoint http://127.0.0.1:8080
./target/release/tongs chat --help
```

Rust's stable toolchain is pinned in `rust-toolchain.toml`. macOS and Linux are tested in CI.

## The shape

- `tongs-core` is the library: the journal tree, the run loop, tools and their approval gate, the reuse arithmetic,
  and events as the one contract a front end reads. A desktop app links it.
- `tongs-tui` is the terminal UI as a pure crate: events in, frames out, its own renderer.
- `tongs-cli` is the `tongs` command over both.

The design is in `docs/design.md`. The working contract is `AGENTS.md`; the code-shape rules are
`docs/rust-quality.md`.

Written with AI help (Claude), reviewed and directed by the maintainer.

MIT.
