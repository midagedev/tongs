# Ideas not built yet

What tongs could do that other harnesses do not, in the order they would be built. None of this exists; the README
and `docs/features.md` say what does.

The two things only tongs has are the conversation as a tree and what it knows about the engine's memory. Each idea
below comes from one of them.

## 1. Files follow the branch

Today a branch switch moves the conversation and leaves the files where they are. Each node would keep a snapshot of
the work folder, and going to a node would restore it. "Try the fix three ways and keep one" then becomes a way to
work, with the price of every move on screen.

Open decision: snapshots through git (a shadow ref per node) or a store of tongs's own.

## 2. Learn a hosted API's cache rule

`tongs doctor --save` measures one rule today: `live-append`, from a base request, its exact repeat and one extension,
on a server that reports cached tokens. Hosted APIs report cached tokens too, but their rule is another shape, and
without it every verdict is `no_floor`. More probe requests, diverging at set depths and waiting between, would measure
the shortest prefix a server reuses, its step and how long it keeps it, and store that as the engine's reuse fact. Then a
local server and a hosted API both get `met`/`missed` and a quoted price, and on a hosted API the price is money: what
this turn saved, and how long until the cache goes cold.

## 3. Racing branches

From one node, several branches run at once (other models, other instructions) and are shown side by side to pick
from. They share the prefix, so the extra cost starts where they part. Needs 1, so their files do not collide. Also
connects directly to the DuoDiscover (`arXiv:2610.17184`) bottom-up fleet track in `docs/roadmap.md`, where parallel
workers explore distinct optimization targets, hill-climb cheap fidelity-tested yardsticks, and combine confirmed gains.

## Later

- **Compaction that keeps the cache.** Compaction as a branch: the original stays, and the cost is quoted before it
  is paid.
- **Holding up with weak models.** A layer that accepts and repairs the tool calls small local and free models get
  slightly wrong (an empty string for an argument left out, for one).
- **Replay.** Run a journal again against another engine or model and show what changed; `tongs run` is half of it.
