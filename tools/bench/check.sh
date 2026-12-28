#!/bin/sh
# Checks that the GBA core still makes the same pictures and sound, frame by frame, on every
# ROM of the suites below in .test-data, as when `check.sh --save` last ran: for changes meant only to be faster.
set -eu
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
GOLDEN="$ROOT/.test-data/fingerprints.txt"
FRAMES=${FRAMES:-600}
(cd "$ROOT" && cargo build -q --release -p intact-gba --example fingerprint)
BIN="$ROOT/target/release/examples/fingerprint"
now=$(mktemp)
trap 'rm -f "$now"' EXIT
find "$ROOT/.test-data/bench" "$ROOT/.test-data/tonc" "$ROOT/.test-data/gba-tests" "$ROOT/.test-data/mgba-suite" \
  -name '*.gba' 2>/dev/null | sort | xargs -P "$(getconf _NPROCESSORS_ONLN)" -n 4 "$BIN" "$FRAMES" | sort > "$now"
if [ "${1:-}" = --save ]; then
  cp "$now" "$GOLDEN"
  echo "saved $(wc -l < "$GOLDEN") fingerprints"
elif diff "$GOLDEN" "$now"; then
  echo "all $(wc -l < "$now") ROMs as before"
else
  echo "the lines above changed" >&2
  exit 1
fi
