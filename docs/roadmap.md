# Roadmap

What comes after 0.1.0, in the order it is meant to land. `docs/ideas.md` holds the larger ideas that are not scheduled;
the README and `docs/features.md` say what exists. A line here is a plan, not a promise: it moves when a measurement
says it should.

## 0.1.1

**Compaction that does not fail on a tool call.** Measured on 2026-12-13 with a local model: asked for a summary, the
model answered with a tool call in 6 of 10 tries. The fix, written and not yet landed:

- When the summary request comes back as a tool call, ask once more with tools turned off (`tool_choice: none`). In the
  same measurement that second request gave a summary 6 times of 6, and the server's prompt cache was kept.
- Do not accept a summary that is tool-call markup in text: after removing such blocks, fewer than 40 characters that
  are not white space, or a text that starts with a block, is refused. On 36 recorded answers that rule refused 2 and
  refused nothing it should have kept.
- Send the reasoning budget with the summary request too, so the model does not spend the window thinking.
- A retry shows one row on screen; if both requests fail, the run ends with a named outcome, and no summary is made up.

**A task list the model keeps (`todo`).** In 0.1.1, on by default:

- One tool, one argument: the whole list each time; three states (`pending`, `doing`, `done`), at most one `doing`, at
  most 20 items of 120 characters. The model gets back one line of counts, `unchanged: …` for a list it already sent. No
  approval: it changes nothing outside the session, `plan` included.
- No file of its own: the list is rebuilt from the session's record, so a reopened or branched session has the list of
  its own path. After compaction the current list is written back in a short block, at the summary's end.
- On screen, the list is drawn only while a run is going and the model has written or confirmed it in this run: at most
  five rows above the status line, done items folded into one row, the doing row the one bright row. When the run ends,
  the list leaves the screen in the same frame and one record row stays: `✓ todo 4/4 done`, `todo: 2 left`, or, for a
  run that was stopped, `todo: stopped at "…" · 2 left`. A list from an earlier run is never drawn as live; it shows as
  one dim row until the model takes it up again.
- `/todo` shows it; `/todo add`, `done`, `drop` and `clear` change it, and the model is told once. `todo: off` takes the
  tool out of every request, and the request bytes are then the same as without the feature.
- `todo_nudge: once` asks the model once more when it ends a run with items left; off until measured.
- Whether it helps a local model is not measured. **The todo list on and off** (below) is the run that would turn it
  off: if it costs requests without passes, a later release ships it off by default.

**Known defects of 0.1.0** (from the changelog):

- On Windows, a path that starts with `~` is refused as `no_home` unless `HOME` is set.
- A reopened session shows no reason rows and no wrapped check lines.
- A `!` line with a job in its background (`!… &`) ends the job as a model's call does, and the person is told nothing:
  the line that says a job was stopped is in the model's result only (issue #19, 2026-12-13).

**Docs:** shorten the longest table cells.

## 0.1.2

- **Size back under 10 MB & bounded session memory (landed).** Brought the x86_64 Linux release binary from 10,129,248
  bytes down to 6,868,304 bytes (−32.2 %, 3.13 MB under the 10 MB gate) via `panic = "abort"` with weak panic-hook MCP
  cleanup, `opt-level = "s"` with `memchr`/`serde_json` at 3 and `tongs-cli` at `"z"`, internal replacements for
  `pulldown-cmark` and `ignore`/`globset`, de-monomorphized tokio spawns, and type-erased heapsort; added bounded
  session memory via entry shedding and on-demand byte-range reload (80-byte slots, 1.21 MiB accounted heap over 2,000
  compacted turns); and sped up `grep` (2.17×), `edit8` CPU (2.69×), and `Session::prices` (5.27×).
  `tools/check-size.sh` is back to 10,000,000 bytes.

## Measurements next

- **Same conditions for every harness.** tongs, Pi and OpenCode on the same local server, the same browser for every
  arm, more than one run a task. Request counts are reported as a median and a range with the number of runs, because
  one build gave 3 to 84 requests on the same task. The benchmark figure waits for this run.
- **Requests against Pi.** At parity on passes, tongs sent more requests. Where the extra requests go is the next
  efficiency question.
- **The page tool's browser on a graphics card** (`browser_gpu`): on by default only after repeated runs agree.
- **Memory over hours of use.** Hours of turns against a scripted server, the chat with and without new sessions and
  left idle, sampling memory, threads and open files every 10 seconds, with the rule for "leak" written before the run.
  A run on the released 0.1.0 started on 2026-12-13.
- **The todo list on and off** (`todo`), over the same tasks; and the reminder when a run ends with items left
  (`todo_nudge: once`), the same way.

## Later

- A Windows build and a musl build.
- The tap's formula written by the release workflow instead of by hand (`docs/releasing.md` §6).
- The ideas in `docs/ideas.md`: files that follow the branch, learning a hosted API's cache rule, racing branches.
