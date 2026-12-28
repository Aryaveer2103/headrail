#!/bin/sh
# Everything that must pass before a commit. Independent parts run together.
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy -q --workspace --all-targets -- -D warnings
cargo build -q -p headrail
scripts/test-install.sh
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
(set +e; scripts/test-core.sh >"$out/core" 2>&1 && cargo test -q -p headrail >>"$out/core" 2>&1; echo $? >"$out/core.code") &
(set +e; JOBS="${JOBS:-6}" scripts/ui/run.py >"$out/ui" 2>&1; echo $? >"$out/ui.code") &
wait
grep -E 'test result|panicked|FAILED|error' "$out/core" || true
cat "$out/ui"
[ "$(cat "$out/core.code")$(cat "$out/ui.code")" = 00 ] || { echo "NOT OK"; exit 1; }
echo "all checks passed"
