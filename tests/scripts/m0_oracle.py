# The paper derivation behind the expected lines of crates/tongs-cli/tests/m0.rs: the five outcome lines of
# tests/scripts/m0.txt for each reuse model, from the script's meaning and two documents, never from a request body
# tongs sent.
#
#   - the fake's prefix model (crates/tongs-fake): a request is rendered into units, one a message, each its canonical
#     JSON (compact, keys sorted) at one token a four bytes rounded up; the server holds the last prompt and its
#     answer as sent, and reuses what the model makes of the units the new prompt shares with it;
#   - design section 4.3: the floor is computed from c, the largest earlier request prompt that is a whole-message
#     prefix of the new list, per model.
#
# The five answers are the replies of crates/tongs-cli/tests/m0_fixture/mod.rs; the third is cancelled, so no counts
# and nothing of it is ever sent back. Run: python3 -I tests/scripts/m0_oracle.py
#
import json, math, sys

def canon(o): return json.dumps(o, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
def tok(u): return math.ceil(len(canon(u).encode()) / 4)
def cost(units): return sum(tok(u) for u in units)
def common(a, b):
    n = 0
    for x, y in zip(a, b):
        if canon(x) != canon(y): break
        n += 1
    return n

system = {"role": "system", "content": "You are terse. Answer in one sentence."}
u = lambda t: {"role": "user", "content": t}
a = lambda t: {"role": "assistant", "content": t}
R = ["Red is a primary colour.", "Blue is a second one.", None, "The sea is wide, blue and deep, and it never rests.", "You are welcome."]
U = [u("Name one primary colour."), u("Name a second one."), u("Describe the sea in three sentences."), None, u("Thank you.")]
req = [
    [system, U[0]],
    [system, U[0], a(R[0]), U[1]],
    [system, U[0], a(R[0]), U[1], a(R[1]), U[2]],
]
req.append(list(req[2]))
req.append(req[2] + [a(R[3]), U[4]])
partial = a("PARTIAL-NEVER-SHARED")
answer = [a(R[0]), a(R[1]), partial, a(R[3]), a(R[4])]
P = [cost(q) for q in req]

def largest_cp(first, limit):
    best, nxt = 0, first
    while nxt <= limit:
        best = nxt; nxt *= 2
    return best

def cached(model, shared, p, holds_all):
    kind = model[0]
    if kind == "live": return min(shared, p - model[1])
    if kind == "starts": return min(shared, p - 1)
    if kind == "doubling": return largest_cp(model[1], min(shared, p - 1))
    if kind == "whole": return shared if holds_all else 0
    if kind == "granular":
        mn, st = model[1], model[2]
        r = min(shared, p)
        return 0 if r < mn else mn + st * ((r - mn) // st)

def floor(model, fact, c, p, n):
    kind = fact[0]
    if kind == "live": return min(c, p - fact[1])
    if kind == "starts": return min(c, p - 1)
    if kind == "doubling": return largest_cp(fact[1], min(c, p - 1))
    if kind == "whole":
        # c when the qualifying request is L, short_by 0 and N's list holds L's answer, else 0
        L = n - 1
        holds = common(req[n], req[L] + [answer[L]]) == len(req[L]) + 1 if L != 2 else False
        return c if holds else 0
    if kind == "granular":
        mn, st = fact[1], fact[2]
        r = min(c, p)
        return 0 if r < mn else mn + st * ((r - mn) // st)

def run(server, fact):
    out = []
    held = []                      # units the server holds: last prompt + answer as sent
    for n in range(5):
        if n == 2:                 # cancelled: no counts
            out.append("3 - - - - not_reported cancelled")
            held = req[n] + [answer[n]]
            continue
        shared_units = common(req[n], held)
        shared = cost(req[n][:shared_units])
        holds_all = shared_units == len(held)
        c_ = cached(server, shared, P[n], holds_all) if held else 0
        if n == 0:
            line = f"1 {P[0]} 0 {P[0]} - no_floor stop" if fact else f"1 {P[0]} 0 {P[0]} - no_floor stop"
        elif fact is None:
            line = f"{n+1} {P[n]} {c_} {P[n]-c_} - no_floor stop"
        else:
            # c: largest earlier request prompt (counts known, or the cancelled one equal to N's) whose list is a prefix
            # of N's list; cancelled request 3 counts as P only when N's list equals it
            qual = []
            for j in range(n):
                if common(req[n], req[j]) == len(req[j]):
                    if j == 2 and req[n] != req[j]:
                        continue  # a cancelled request without counts, not equal to N's: does not back a floor
                    qual.append(P[j])
            c = max(qual)
            f = floor(server, fact, c, P[n], n)
            verdict = "met" if c_ >= f else "missed"
            line = f"{n+1} {P[n]} {c_} {P[n]-c_} {f} {verdict} stop"
        out.append(line)
        held = req[n] + [answer[n]]
    return out

models = {
    "live-append:4": ("live", 4), "live-append:1": ("live", 1), "message-starts": ("starts",),
    "doubling:8": ("doubling", 8), "whole": ("whole",), "granular:16:8": ("granular", 16, 8),
}
print("P =", P)
for name, m in models.items():
    print(f"--- {name}")
    print("\n".join(run(m, m)))
print("--- no fact (server live-append:1)")
print("\n".join(run(("live", 1), None)))
print("--- fact live-append:1 on a Whole server")
print("\n".join(run(("whole",), ("live", 1))))
