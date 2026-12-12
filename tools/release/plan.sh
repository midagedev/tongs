#!/usr/bin/env bash
# The first step of `.github/workflows/release.yml`: what version this run builds, and whether a tag may build it.
# Prints `version=<x.y.z>` (to $GITHUB_OUTPUT when that is set). On a tag run it also refuses, by name, a tag that is
# not `v<version>` of Cargo.toml and a version CHANGELOG.md has no section for. It refuses version 0.0.0 on any run.
#
#   tools/release/plan.sh
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
[ -n "$version" ] || { echo "plan: no version in Cargo.toml" >&2; exit 65; }
# 0.0.0 is the version of a tree that has never been released: a binary built from it would print `tongs 0.0.0`.
[ "$version" != "0.0.0" ] || { echo "plan: Cargo.toml says 0.0.0, the version of an unreleased tree: set the version this release carries" >&2; exit 65; }

if [ "${GITHUB_REF_TYPE:-}" = "tag" ]; then
    if [ "${GITHUB_REF_NAME:-}" != "v$version" ]; then
        echo "plan: the tag is ${GITHUB_REF_NAME:-}, Cargo.toml says $version: tag v$version or change the version" >&2
        exit 65
    fi
    tools/release/changelog-section.sh "$version" > /dev/null
fi

echo "version=$version"
if [ -n "${GITHUB_OUTPUT:-}" ]; then
    echo "version=$version" >> "$GITHUB_OUTPUT"
fi
