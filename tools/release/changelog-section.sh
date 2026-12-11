#!/usr/bin/env bash
# Prints the section of CHANGELOG.md for one version: the lines after its `## <version>` heading up to the next `## `
# heading. Refuses, by name, a version with no section or an empty one.
#
#   tools/release/changelog-section.sh 0.1.0
set -euo pipefail

version="${1:?usage: tools/release/changelog-section.sh <version>}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

section="$(awk -v want="$version" '
    /^## / {
        title = $2
        sub(/^\[/, "", title); sub(/\]$/, "", title)
        inside = (title == want)
        next
    }
    inside { print }
' "$root/CHANGELOG.md")"
if [ -z "$(printf '%s' "$section" | tr -d '[:space:]')" ]; then
    echo "changelog-section: CHANGELOG.md has no text under a \`## $version\` heading" >&2
    exit 65
fi
printf '%s\n' "$section"
