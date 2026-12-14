<!-- Read CONTRIBUTING.md first. Delete the lines that do not apply. -->

## What and why

<!-- What the change does, and the problem it solves. Link the issue. -->

## What I ran

<!-- Paste the output (the last lines are enough) of each command that CONTRIBUTING.md lists: -->

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
tools/check-asserts.sh
tools/check-comments.sh
tools/strip-comments.py --self-test
tools/check-text.sh
tools/check-shape.sh
tools/check-size.sh --self-test
```

<!-- A change to the engine adapter or to the reuse verdicts: the lines the live scripts print, and the server and build. -->

## Checklist

- [ ] A test fails without this change and passes with it.
- [ ] One axis: a refactor and a behaviour change are not in one commit.
- [ ] A change to what a request sends bumps the wire version, adds a `PREFIX_MOVES` entry and re-records the goldens.
- [ ] A new dependency: its licence and the reason are in this description.
- [ ] No fixture holds a local path, a user or machine name, a credential or a real conversation.
- [ ] A number I wrote in a document or a comment was measured, and says where from.
- [ ] If I made this change with AI help, I say so here.
