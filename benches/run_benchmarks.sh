#!/usr/bin/env bash
# Repeatable benchmark runner for Leviathan on a real Sierra .scid file.
# Usage: bash benches/run_benchmarks.sh /path/MESZ24-CME.scid [bars...]
set -euo pipefail
SCID="${1:?usage: run_benchmarks.sh /path/MESZ24-CME.scid [bars...]}"
shift || true
SIZES=("$@")
if [ ${#SIZES[@]} -eq 0 ]; then
  SIZES=(20000 1000000 4000000)
fi
BIN="${LEVIATHAN_BIN:-./target/release/leviathan}"
if [ ! -x "$BIN" ]; then
  cargo build --release --bin leviathan
fi
if [ ! -f "$SCID" ]; then
  echo "real .scid not found: $SCID" >&2
  exit 1
fi
OUT_DIR="benches/results"
mkdir -p "$OUT_DIR"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
OUT="$OUT_DIR/$STAMP.jsonl"
: > "$OUT"
for n in "${SIZES[@]}"; do
  "$BIN" bench --scid "$SCID" --bars "$n" | tee -a "$OUT"
done
echo "results: $OUT"
