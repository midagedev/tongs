# tongs

An agent harness in Rust. Nothing runs yet: this repository holds the design first.

Three goals:

1. **A library a desktop app links.** The loop, the session tree and the tools are a crate (`tongs-core`); a CLI
   (`tongs-cli`, the `tongs` command) and an RPC mode sit on the same core.
2. **Any OpenAI-compatible endpoint.** The harness keeps a request's prefix stable and appends, which is all a plain
   server's or a hosted API's prompt cache needs.
3. **More from a server that offers more.** A server states what it can do (fork a named cache state, cut back to a
   prefix, save a state to a file, score an option, run slots in parallel) and the same user-visible action (branch back to an earlier point, resume a session, classify many items) takes the cheaper path. [bloomery](https://github.com/midagedev/bloomery)
   is the first such server.

The design is in `docs/design.md` (a draft under review). The working contract is `AGENTS.md`; the code-shape rules
are `docs/rust-quality.md`.

MIT.
