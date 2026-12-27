# Benchmarks

Repeatable benchmark runner for `leviathan bench` on real Sierra `.scid` data:

```bash
cargo build --release
bash benches/run_benchmarks.sh /path/MESZ24-CME.scid 20000 1000000 4000000
```

Each size runs in a fresh process (caller loop) so `peak_rss_mb` is isolated.
Results are appended as JSON lines to `benches/results/<timestamp>.jsonl`
(gitignored). Recorded measurements for the reference machine are in
`docs/BENCHMARKS.md`.

Benchmarks are never run on synthetic data for research/performance claims.
Tests may create small synthetic `.scid`/`.depth` files only for parser/timing
correctness.
