# What is promised, and what holds it

One row a promise a person relies on, with what would fail if it broke. **Orders** are explorations that play every short order of events or acts
([explore.md](explore.md)); **cases** are tests of single situations; the last column is what neither of them has, so a fault there would be found by a person first.

A promise is not proved by this: an exploration holds for the orders it plays, up to its depth. `crates/tongs-cli/tests/docs.rs` fails when a file named here is gone.

| Promise | Orders | Cases | Not held |
|---|---|---|---|
| A run ends with the whole answer, and a cut or empty one is asked for again | `tools/explore/explore.py` (`all`, `core`) | `crates/tongs-cli/tests/retry.rs`, `crates/tongs-core/tests/run_api/empty.rs` | a real server's own faults (`crates/tongs-cli/tests/live.rs`, by hand) |
| A full window is summarized and the run goes on | `tools/explore/explore.py` (`window`) | `crates/tongs-cli/tests/window.rs`, `crates/tongs-core/tests/compaction.rs` | what a real model leaves out of its summary; a summary that is always empty ends the run `context_full` |
| A request repeats the one before it byte for byte, so the server's cache is used | `tools/explore/explore.py`, `tools/explore/chat.py` (`extends`) | `crates/tongs-cli/tests/prefix.rs` | how much a server really reuses (by hand, on real servers) |
| A stop ends the turn at once, leaves no process, and the session goes on | `tools/explore/explore.py` (`stop`), `tools/explore/chat.py` | `crates/tongs-core/tests/run_api/cancel.rs` | a process that leaves its group on purpose |
| A session is whole after a crash or a full disk, and opens again | `tools/explore/explore.py` (`torn`), `tools/explore/disk.py` | `crates/tongs-core/tests/journal.rs` | a loss of power; network folders |
| A session is open in one place at a time, and other tongs work beside it | `tools/explore/pair.py` (`held`, `race`, `chats`) | `crates/tongs-core/tests/store_lock.rs`, `crates/tongs-core/tests/store_holder.rs` | two machines over one folder |
| What is typed in the chat is sent once, or given back, or said to be unsent | `tools/explore/chat.py`, `crates/tongs-cli/src/chat/controller/tests/orders.rs`, `crates/tongs-tui/src/state/tests/keys.rs` | `crates/tongs-cli/tests/chat_pty.rs` | a letter and a job in one order |
| An answer is on the screen as it is in the journal, and drawn in parts as at once | `tools/explore/chat.py`, `crates/tongs-tui/src/stream/tests/pieces.rs` | `crates/tongs-tui/src/markdown.rs` | colours; how a given terminal draws it |
| The terminal is given back as it was | `tools/explore/chat.py` (`terminal`) | `crates/tongs-cli/src/chat/term/hold/tests.rs` | terminals other than the pseudo-terminal |
| A command or a write that needs a yes does not run without one | `tools/explore/chat.py` (`consent`) | `crates/tongs-core/tests/tools_suite/approval.rs`, `crates/tongs-core/tests/run_api/modes.rs`, `crates/tongs-cli/src/chat/controller/tests/modes.rs` | rules in every combination |
| A shell command writes only where it may | | `crates/tongs-core/tests/tools_suite/sandbox.rs` | a kernel without Landlock (said at the start); reads and the network are not limited |
| A file tool does not leave the granted folders, and never leaves half a file | `tools/explore/disk.py` | `crates/tongs-core/tests/tools_suite/workfolder.rs`, `crates/tongs-core/src/tools/files/atomic/tests.rs` | the renames of `write` and `edit` under a failing disk |
| A key or a variable of tongs reaches no command, hook or server | | `crates/tongs-cli/tests/environment.rs` | |
| A hook that denies, blocks or sends back is obeyed, and one that fails is told | `tools/explore/hooks.py`, `tools/explore/chat.py` (`hooks`) | `crates/tongs-cli/tests/hooks.rs`, `crates/tongs-core/tests/run_api/hooks.rs` | battle's hooks |
| What a repository brings runs only once it is trusted | `tools/explore/trust.py` | `crates/tongs-cli/src/hooks/project.rs` | `.claude/settings.local.json` in the orders |
| A stop check runs when it is due, and its findings go back at most twice | `tools/explore/checks.py` | `crates/tongs-core/tests/run_api/stop_check.rs`, `crates/tongs-cli/tests/stop_checks.rs` | checks beside hooks or MCP calls |
| A call to an MCP server ends in its result or a named failure, and no server is left | `tools/explore/explore.py` (`mcp`), `tools/explore/chat.py` (`mcp`) | `crates/tongs-core/tests/mcp.rs` | real servers; pictures from one |
| Pictures the model reads are sent, bounded, and let go | `tools/explore/images.py` | `crates/tongs-core/tests/images.rs`, `crates/tongs-core/tests/vision.rs` | a JPEG in the orders |
| A note that was said to be saved is in the file | `tools/explore/pair.py` (`notes`) | `crates/tongs-core/tests/tools_suite/notebook.rs` | |
| A change of the config file that was said to be written is there | `tools/explore/pair.py` (`config`) | `crates/tongs-cli/src/config/edit/tests.rs` | an editor that saves at the same instant |
| A letter from another session is read once, or said to be unread | `crates/tongs-cli/src/chat/controller/tests/orders.rs` | `crates/tongs-cli/tests/mail.rs`, `crates/tongs-core/tests/inbox_ledger.rs`, `crates/tongs-cli/src/chat/letters/tests.rs` | two letters in one order; battle itself |
| A background job is told of, and ended with the run unless it is kept | `tools/explore/explore.py` (`core`), `crates/tongs-cli/src/chat/controller/tests/orders.rs` | `crates/tongs-core/tests/run_api/jobs.rs` | two jobs in one order |
| The release binary stays under 10 MB | | `tools/check-size.sh` | |
| The installer and the signature check refuse what is not ours | | `tools/release/test-install.sh`, `tools/release/test-sign.sh` | a real download on macOS |
