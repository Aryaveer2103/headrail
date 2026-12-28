#!/bin/sh
# Builds the headrail-core tests once, then runs the groups side by side.
set -eu
cd "$(dirname "$0")/.."
bins=$(cargo test -p headrail-core --lib --tests --no-run --message-format=json 2>/dev/null |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
[ -n "$bins" ] || { echo "no test programs were built"; exit 1; }
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
cd crates/headrail-core
n=0
for b in $bins; do
    n=$((n + 1))
    ( "$b" >"$out/$n" 2>&1 || touch "$out/$n.failed" ) &
done
wait
grep -hE 'panicked|FAILED|test result|^  (left|right)' "$out"/[0-9]* || true
! ls "$out" | grep -q failed
