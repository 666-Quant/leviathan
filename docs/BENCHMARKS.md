# Benchmarks

## Machine and data

- CPU: Intel(R) Core(TM) i7-5500U @ 2.40 GHz (4 logical CPUs)
- RAM: 7.6 GB (MemTotal 7,997,436 kB)
- OS: Debian Linux 6.12.122 x86_64
- Build: `cargo build --release` (opt-level 3, LTO fat, codegen-units 1, panic abort, strip symbols)
- Data: real `MESZ24-CME.scid` (27,949,516 records, 1,117,980,696 bytes), records from start of file
- Command: `./target/release/leviathan bench --scid /path/MESZ24-CME.scid --bars N`
  (single-threaded engine, deterministic reference signal pattern, MES metadata)

## Results (warm page cache, repeated runs)

| Bars | load_ms | signals_ms | simulate_ms | total_ms | Peak RSS | Trades | Equity end |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 20,000 | 2.0–2.1 | 0.2 | 2.7–3.4 | **5.0–5.7** | 5.3–5.4 MB | 274 | 98,087.07 |
| 1,000,000 | 43–61 | 5–8 | 89–99 | **146–163** | 50.7–51.9 MB | 1,786 | 91,037.01 |
| 4,000,000 (runs 1–4) | 176–208 | 21–32 | 244–398 | **466–631** | 190–195 MB | 4,654 | 78,245.17 |

Both 4M runs produce the same deterministic output (equity hash
`996a8dea12aa14291daac84072e6def0f2dde122b0fdd520c4e7099ee23e7420`); 1M hash
`92db0f5b8a8865599f1c1a33667346a653c3da704872ec5dc9ccd0a050025325`; 20k hash
`4b5deba7e41a1768ac405b49b517b30d5beba5a5ec459408fc43791d81e8a7d4`.

Cold-disk first 4M run (before page cache warmed): **1.994 s** total (load
1,644 ms, signals 21 ms, simulate 329 ms, RSS 190.3 MB). Cold 1M first run:
0.640 s (load 543 ms). Warm numbers above are the steady-state benchmark.

## Targets vs measured

| Budget | Target | Stretch | Measured (4M warm) | Status |
|---|---:|---:|---:|---|
| 20k bar parity run | ≤ 10 ms | ≤ 5 ms | 5.0 ms | met (stretch met) |
| 4M bar L1 bar run (warm) | ≤ 1.0 s | ≤ 0.5 s | 0.466–0.631 s (best 0.466 s, final 0.485–0.578 s) | target met; stretch not consistently |
| 4M bar cold `.scid` decode + run | ≤ 2.0 s | ≤ 1.0 s | 1.994 s | met (cold disk) |
| 4M bar peak RSS | ≤ 256 MB | ≤ 128 MB | 193–194 MB | met target |
| CLI startup | ≤ 20 ms | ≤ 10 ms | not separately profiled | — |
| 10M tick execution / 1M tick | measured, no claim | — | not yet benchmarked on real ticks | — |

RSS on 4M reflects `f64` OHLC + timestamp columns (160 MB), equity (32 MB),
bitsets (~2 MB) and engine state; the streaming `.scid` loader avoids mapping
the 1.1 GB file into the process address space.

## Parity measurements

Real `MESZ24-CME.scid`, 20,000 bars, MES metadata (tick 0.25, tick_value 1.25,
multiplier 5.0, precision 2), stop 16 / target 32 ticks, fee 0.94 USD/side,
slippage 1 tick, latency 2 ms, fixed 1 contract, init cash 100,000 USD:

- Leviathan: 274 trades, raw equity SHA-256
  `4b5deba7e41a1768ac405b49b517b30d5beba5a5ec459408fc43791d81e8a7d4`.
- Oracle (`stage2_exact.py`): 274 trades, same equity SHA-256; every trade field
  matches (`tests/real_data/mesz24_20k_expected.json`).
- CLI `leviathan run` with rule spec (`tests/real_data/mesz24_spec.json`):
  274 trades, same equity hash, verified by the optional test
  `LEVIATHAN_REAL_SCID=/path/MESZ24-CME.scid cargo test -p leviathan-cli --test golden_cli real_mesz24`.

## Reproducible runner

```bash
bash benches/run_benchmarks.sh /path/to/MESZ24-CME.scid
```

Outputs one JSON line per size and writes `benches/results/<timestamp>.jsonl`.
Run each size in a fresh process (the script does this) so peak RSS is isolated.

## Optimization pass (2026-12-27): deterministic, bit-exact

Implemented implementation-level optimizations (same f64 operations, event
order, rounding and outputs; all golden/real parity hashes unchanged):

- Parallel block `.scid` decode (Rayon, 64K-record blocks, small per-worker
  read buffers; no full mmap body residency) and a memory-light OHLC bench
  loader (volume columns skipped).
- Background OHLC-rounding producer: chunked parallel rounding (131K-bar
  chunks) overlaps with the sequential simulation of the previous chunk; the
  state machine order and per-bar values are identical.
- Signal loop uses modulo counters instead of repeated `%`; per-symbol
  `10^precision` scale hoisted out of the per-bar loop; unchecked bitset reads
  after length validation; preallocated trades buffer.
- Parallel auto-PBO grid evaluation and walk-forward train-fold grid scoring
  when `--threads > 1` (deterministic ordered collection/tie-breaking).
- Native build variant (`RUSTFLAGS="-C target-cpu=native"`); portable release
  build remains default.

Measured on the same machine (i7-5500U, 4 logical CPUs, warm page cache,
real `MESZ24-CME.scid`), portable default 4 Rayon threads:

| Bars | Before total | After portable | After native | Load | Signals | Simulate | Peak RSS |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 20,000 | 5.0–5.7 ms | **3.5 ms** | — | 1.6 ms | 0.17 ms | 1.75 ms | 6.1 MB |
| 1,000,000 | 146–163 ms | **65–71 ms** | **65 ms** | 22–23 ms | 4.7–5.2 ms | 39–42 ms | 75 MB |
| 4,000,000 | 466–631 ms | **246–254 ms** | **230–232 ms** | 80–87 ms | 17–20 ms | 132–148 ms | 216 MB |

Bit-exact outputs are unchanged: 20k equity hash
`4b5deba7e41a1768ac405b49b517b30d5beba5a5ec459408fc43791d81e8a7d4`,
1M `92db0f5b8a8865599f1c1a33667346a653c3da704872ec5dc9ccd0a050025325`,
4M `996a8dea12aa14291daac84072e6def0f2dde122b0fdd520c4e7099ee23e7420`
(all 274 / 1,786 / 4,654 trades identical). Tick bench 20k records: 7.0 ms
(208 trades). `RYON`/PGO/BOLT tools were not installed on the benchmark host;
native `target-cpu` was measured separately.

## Leviathan vs vanilla Python Nautilus (real strategy)

Strategy `2026-12-26-mnq5s-bollinger-mean-reversion` on real cached MNQH27-CME
5s bars, stop 20 / target 40 ticks, fee 0.94/side, slip 2 ticks, latency 2 ms,
fixed 1 contract, official `nautilus_trader==2.0.0rc12`:
see `docs/NAUTILUS_COMPARISON.md`. Result on full 304,024 bars:
4,843/4,843 trades exact, bit-exact equity, 0.162 s (Leviathan bridge) vs
4.424 s (vanilla Python Nautilus) — ~27× faster.
