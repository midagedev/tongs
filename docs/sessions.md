# Sessions on disk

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
  version `v`; this build reads v1 and refuses another by name (`unknown_version`). A reopened session can carry a
  reasoning budget the first run did not send (when the server declares or saved facts record one and the session was
  not started with thinking off); that changes a top-level request field, not the message prefix.
- A session is open in one chat or run at a time. A second one is refused as `locked`. `tongs sessions` reads the
  journals without taking their locks, so it works beside an open chat.
- `tongs sessions` prints one line for each session, in the order they were made: `ID LAST-ACTIVITY (UTC) TURNS HEADS
  LAST-VERDICT FOLDER TITLE`. A journal that cannot be read is listed with the reason.
- `tongs sessions export ID` writes one session out instead: the path of one head (the active one, or the one `--head`
  names), as a Markdown document (`--format md`, the default) or as one JSON object (`--format json`). It reads the
  journal the way the list does, without its lock, and writes nothing to the state directory, so it works beside an open
  chat. `docs/cli.md` has the flags.
- The journals hold every message, every file the model read and the output of every command, as plain text; so does
  the history, and so do the notes files. `SECURITY.md` says who can read them and what that means.
