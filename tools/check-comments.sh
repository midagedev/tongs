#!/usr/bin/env bash
# R44 (docs/rust-quality.md): comments are minimal, and clippy has no lint for that, so this is the lint. The policy file
# tools/comments.policy selects the mode: `ratchet` (per-crate ceilings of comment lines outside tests, which may only
# fall) or `strict` (no comment but a `WHY:`, `PIN(` or `SAFETY:` one, no doc comment, anywhere under crates/).
#
#   tools/check-comments.sh              check the repository against tools/comments.policy
#   tools/check-comments.sh ROOT         the same for another tree
#   tools/check-comments.sh --record     write the policy file's ceilings from today's counts (any direction)
#   tools/check-comments.sh --lower      lower the ceilings to today's counts; refuses when a count is above its ceiling
#   tools/check-comments.sh --self-test  plant each case in a scratch tree and see the check judge it as the rule says
#
# The logic is tools/check-comments.py over the tokenizer in tools/rustscan.py (not a grep: a `//` in a string, a raw
# string or a char literal is not a comment). Python 3.8 or newer, standard library only; exit 0 clean, 1 on a finding,
# 2 on misuse.

set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if ! command -v python3 >/dev/null 2>&1; then
    echo "check-comments: python3 (3.8 or newer) is needed" >&2
    exit 2
fi
exec python3 -I "$here/check-comments.py" "$@"
