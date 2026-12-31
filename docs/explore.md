# The explorer: every short order of events, with no model

`tools/explore/explore.py` runs `tongs run PROMPT` against a scripted server that plays the model, once for every order of a
fixed list of events up to a depth, and judges each run by rules that must always hold. It asks one question: is there an
order of answers, tool results and server failures after which tongs loses an answer, hangs, refuses a good call or ends for no
reason? It needs Linux (it reads `/proc`), Python 3 and the standard library; no model, no GPU, no network.

```
tools/explore/run.sh target/release/tongs                                        # the four standard explorations
python3 tools/explore/explore.py --binary PATH --events core --depth 3           # 19,683 orders
python3 tools/explore/explore.py --binary PATH --order 'cut > callCut > read' --dump /tmp/run.json
python3 tools/explore/explore.py --self-test                                     # the rules, on runs it makes up
```

A broken rule is printed with how many orders break it and the shortest of them, as the `--order` that runs it again.

## The events

An order names what each request in turn is answered with; when it is used up, the model answers well, so a run that can go on
ends with an answer. The list was made from the shapes of model turns, tool results, bad arguments and run ends counted in
2,553 recorded runs of tongs on Terminal-Bench and other benchmarks (2026-12-31), plus `shell` with every subset of its
optional arguments. No recorded text is in it.

| `--events` | orders | default depth |
|---|---|---|
| `all` | every event | 1 (97 orders) |
| `core` | 27 events: answers, silence, thoughts, cuts, good and bad calls, jobs, server failures | 2 (729) |
| `window` | small and large rounds that fill a window of 14,000 tokens, with a summary that works, is a call, is empty or is cut (the first two times it is asked for) | 4 (1,024) |

`--no-cached` makes a server whose `usage` names no cached count.

## The rules

They are at the head of the script. Two of them hold a list of what is right by design:

- `ALLOWED_ENDS`: an end other than `ok` is allowed only where the order holds what causes it. `slip_limit` needs two calls in
  a row that cannot be used, `context_full` a full window and a server whose first two summaries are empty.
- `refused_by_design`: `shell` with neither a command nor a stop, and `keep` on a job that is not in the background, fit the
  schema and are refused.

A change of the design changes these lists in the same commit.

## What it has found

Run on 0.1.9, the four standard explorations find the defects that benchmark runs had found one at a time: the
final answer lost after a job's end was told (#117), a thought that fills the window (#113), a `stop` with a command refused, a
summary that failed and was not asked for again (#111). They were known when the explorer was written, so this shows that it can see
such defects, not how many it misses. In 0.1.12 it found two that were not known (#124) and one that was a rule of the design, a cut
connection that ended the run.

## What a clean run does not show

- **Nothing about scores.** The model's next step is fixed by the order, so the effect of a prompt or of a tool's wording is not
  here. That takes a model.
- **Not every path.** Orders are complete only up to the depth, and only over the listed events. A defect in what the machine
  has or lacks (an unset `GOPATH`, say) is found only if an event looks for it.
- **Not how often.** A rare failure is played as often as a common answer: the share of orders that end badly says nothing about
  real runs.
- **Not covered yet**: the chat, `tongs run -c`, a cancel or a time limit in the middle, MCP servers, hooks, images.
