#!/usr/bin/env bash
# Fails unless the crate, debian/changelog and the AppStream metainfo name the same
# version, and, when a tag such as v0.1.0 is given, the tag names it too.
# Usage: tools/check-version.sh [tag]
set -euo pipefail
cd "$(dirname "$0")/.."

crate=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
changelog=$(sed -n '1s/^[^ ]* (\([^)]*\)).*/\1/p' debian/changelog)
metainfo=$(sed -n 's/.*<release version="\([^"]*\)".*/\1/p' res/*.metainfo.xml | head -1)

echo "crate $crate, changelog $changelog, metainfo $metainfo${1:+, tag $1}"
status=0
[ "$crate" = "$changelog" ] || { echo "Cargo.toml and debian/changelog differ"; status=1; }
[ "$crate" = "$metainfo" ] || { echo "Cargo.toml and the metainfo's newest release differ"; status=1; }
if [ -n "${1:-}" ] && [ "${1#v}" != "$crate" ]; then
    echo "tag $1 does not match version $crate"
    status=1
fi
exit $status
