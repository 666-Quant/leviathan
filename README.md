<div align="center">
  <img src="assets/banner.png" alt="Leviathan — deterministic, ultra-fast pure-Rust Stage 2 engine" width="100%">
</div>

# Leviathan

**Leviathan — deterministic, ultra-fast, pure-Rust execution / Stage 2 backtest engine.**

Leviathan is a standalone, dependency-light Rust workspace for Stage 2 validation of
systematic futures strategies. It is built from scratch (no Python, no PyO3, no
runtime layer) and freezes the Stage 2 execution contract: bar-close market fills
through a latency queue, high-first intrabar bracket stops/targets, n-tick slippage,
fixed USD fees booked to the cent, shared-equity `risk_pct` sizing, tick execution,
multi-symbol alignment, Gate A/B, walk-forward, stress, Monte Carlo, DSR and
PBO/CSCV.

- **Repo:** `666-Quant/leviathan`
- **Binary:** `leviathan`
- **Crates:** `leviathan-core`, `leviathan-data`, `leviathan-strategy`, `leviathan-metrics`, `leviathan-cli`, `leviathan-ffi`, `leviathan-bridge`
- **License:** MIT (copyright 2026 666-Quant; see `LICENSE` and `THIRD_PARTY_NOTICES.md`)
- **Version:** `0.3.2`

## Features

| Area | v0.3.2 status |
|---|---|
| Language / packaging | 100% Rust workspace; single `leviathan` binary; optional C ABI cdylib (`leviathan_stage2`) |
| Python | None (no Python files, PyO3, NumPy, pandas or Jupyter in this repo) |
| L1 bars | Sierra `.scid` (mmap / streaming) and Parquet feature bars; CME trading calendar (America/Chicago, 17:00 roll, DST, product-group early-close helpers); `leviathan stitch` continuous contract back-adjustment |
| Bar execution | Stage 2 bit-exact single-symbol semantics; multi-symbol shared equity; `latency_ms` queue; brackets; stop rejection; synthetic end-of-data close; optional `spec.accounting` financing/borrow/margin-call overlay |
| Tick execution | `.scid` tick stream execution (legacy-compatible bucket-aligned mid bars + real ticks); real `MESZ24` 20k-record parity vs `rust-ticks`: 3,705/3,705 trades + identical metrics; synthetic golden fixture |
| L2 | `.depth` reader + stateful top-N book replay; L2 features + per-bar top-10 snapshots; depth-VWAP market fills wired in `l2` mode; `--liquidity-consumption` depth requirement; snapshot liquidity gate for `--queue-position`; optional `execution.intrabar_l2_replay` chronological bracket replay with depth-VWAP stop fills (see limitations) |
| Options | Metadata, Black-Scholes/Black-76, American CRR price, implied vol, Greeks, expiry settlement; `options` mode supports real quote replay (`quotes` + `pricing`) with IV/Greeks/mid-PnL |
| Strategy engine | Strict JSON spec v1; feature registry; rolling/session/day features; rule parser -> AST -> stack bytecode VM; `and/or/not`, chained comparisons, ternary, whitelisted functions |
| Validation | Metrics parity vs desk oracle (27 fields), drawdown episodes, Gate A/B, walk-forward + train-fold `param_grid` selection, stress, MC block bootstrap, DSR/PBO parity goldens, PBO/CSCV |
| Outputs | `result.json`, `equity.parquet`, `trades.parquet`, `log.txt`; legacy-compatible `trades` array in `result.json` |
| Quality | fmt, clippy `-D warnings`, unit/integration/golden/property tests, parser fail-closed tests, CI matrix, release workflow, `cargo-deny` config |

## Measured performance (real `.scid`, no synthetic claims)

Benchmark machine: **Intel Core i7-5500U @ 2.40 GHz, 4 threads, 7.6 GB RAM, Linux 6.12 x86_64**.
Input: real **`MESZ24-CME.scid`** (27,949,516 records), `leviathan bench` deterministic
signal pattern, single-threaded engine.

| Slice | Time (warm cache) | Timings | Peak RSS | Trades |
|---:|---:|---|---:|---:|
| 20,000 bars | **3.5 ms** | load 1.6 ms / signals 0.2 ms / simulate 1.75 ms | 6.1 MB | 274 |
| 1,000,000 bars | **65–71 ms** | load 22–23 ms / signals 4.7–5.2 ms / simulate 39–42 ms | 75 MB | 1,786 |
| 4,000,000 bars | **246–254 ms** | load 80–87 ms / signals 17–20 ms / simulate 132–148 ms | 216 MB | 4,654 |

After the 2026-12-27 optimization passes (parallel block `.scid` decode +
chunked OHLC pre-rounding overlapped with the sequential state machine; state
machine remains sequential and outputs are bit-exact, same equity SHA-256
hashes; native `target-cpu` variant: 4M ~230 ms / 1M ~65 ms). Earlier baseline
was 466–631 ms at 4M bars. See `docs/BENCHMARKS.md` and
`docs/NAUTILUS_COMPARISON.md` (real strategy vs official Python Nautilus: 4,843
trades exact, 0.162 s vs 4.424 s ≈ 27× faster).

Targets: 4M bar warm ≤ 1.0 s (stretch ≤ 0.5 s; best observed ~0.23–0.25 s
after the optimization passes), RSS ≤ 256 MB, 20k bar parity ≤ 10 ms. Full
numbers and commands: `docs/BENCHMARKS.md`.

**Real-data parity:** on the 20,000-bar `MESZ24-CME.scid` slice, Leviathan matches the
frozen Stage 2 oracle: **274/274 trades** and **bit-exact equity** (SHA-256 of the
f64 little-endian equity curve: `4b5deba7e41a1768ac405b49b517b30d5beba5a5ec459408fc43791d81e8a7d4`).

## Quick start

```bash
# Build
cargo build --release

# Inspect a real Sierra file
./target/release/leviathan inspect --data /path/to/MESZ24-CME.scid --records 3

# Run a backtest
./target/release/leviathan run \
  --spec examples/strategy.json \
  --data /path/to/MESZ24-CME.scid \
  --out results/ \
  --no-cache

# Full validation (Gate A/B, walk-forward, stress, MC, DSR/PBO)
./target/release/leviathan validate \
  --spec examples/strategy.json \
  --data /path/to/MESZ24-CME.scid \
  --pbo-matrix /path/to/pbo_matrix.json \
  --out results/

# Benchmark on a real .scid
./target/release/leviathan bench --scid /path/to/MESZ24-CME.scid --bars 4000000

# JSON schemas
./target/release/leviathan schema --kind spec
./target/release/leviathan schema --kind output
./target/release/leviathan schema --kind trade
./target/release/leviathan schema --kind option
```

Quick start data requirement: `run`/`validate`/`bench` operate on **real** `.scid`
or Parquet data. Synthetic data is used only inside tests and parser fixtures,
never for research/performance claims.

## Architecture

```
strategy.json ──► leviathan-strategy ──► bytecode + feature plans + signal bitsets
                                           │
.scid/.depth/.parquet ──► leviathan-data ─────┤ (mmap / streaming / calendar / cache)
                                           ▼
                                     leviathan-core
                              bar & tick execution engine,
                              order state machine, latency,
                              brackets, shared portfolio, risk
                                           │
                                           ▼
                                    leviathan-metrics
                         metrics, Gate A/B, walk-forward, stress,
                         Monte Carlo, DSR, PBO/CSCV
                                           │
                                           ▼
                                      leviathan-cli
                         result.json + equity.parquet + trades.parquet
```

Workspace layout:

```text
crates/leviathan-core/      engine, tick, L2 book, options primitives, types
crates/leviathan-data/      .scid, .depth, Parquet I/O, CME calendar, cache
crates/leviathan-strategy/  spec, features, rule parser/bytecode VM
crates/leviathan-metrics/   statistics, gates, validation algorithms
crates/leviathan-cli/       binary `leviathan` (run/validate/bench/inspect/schema)
crates/leviathan-ffi/       optional C ABI cdylib
crates/leviathan-bridge/    Stage 2 bridge (Rust + C ABI) for orderflow-backtest
docs/                    architecture, semantics, formats, CLI, metrics, limits
tests/golden/            oracle-generated parity fixtures + rule CLI fixture
tests/real_data/         MESZ24 20k oracle summary + spec (no raw market data)
benches/                 repeatable benchmark runner + results
examples/                example spec/options/scripts
```

## Parity contract

`docs/SEMANTICS.md` is the frozen contract. Golden tests in
`crates/leviathan-core/tests/golden_parity.rs` verify bit-exact equity and
trade-by-trade equality against oracle fixtures covering: latency 0 and 1500 ms,
no brackets, fee/slippage, `risk_pct`, delayed stop rejection, bracket high/low
equity, same-bar flip, end-of-data synthetic close, TP/SL tie, and multi-symbol.
`crates/leviathan-cli/tests/golden_cli.rs` verifies rule-engine CLI output, exit
codes, schemas, tick execution, L2 feature mode, options settlement and the
optional real-data MESZ24 bar + tick parity tests (`LEVIATHAN_REAL_SCID`).

## Scope / limitations (short)

- Bar and tick execution are Stage 2 parity validated (real MESZ24 20k bar and
  20k-record tick oracle tests; synthetic tick golden fixture in CI). Continuous
  multi-contract stitching is available via `leviathan stitch` /
  `leviathan_data::stitch_contracts` (explicit roll dates, ratio/difference/none),
  and optional `spec.accounting` adds financing/short-borrow/margin accounting.
- L2 `l2` mode wires depth-VWAP market fills and optional liquidity/queue gates;
  validated on real Binance SPOT BTCUSDT and real CME ESZ5 MBP-10 snapshots
  converted to `.depth` (`docs/REAL_DATA_VALIDATION.md`); default brackets use
  bar OHLC high-first, with optional `execution.intrabar_l2_replay` chronological
  snapshot path + depth-VWAP stop fills; MBO queue replay remains out of scope
  (no synthetic depth is ever generated). CME product-group early-close helpers
  live in `leviathan_data::calendar`.
- Options support real quote replay + IV/Greeks + American/Black-76 pricing;
  validated on real Binance BTC options quotes + underlying bars
  (`docs/REAL_DATA_VALIDATION.md`); CSV/JSON/JSONL option chain & trade
  adapters and a local cash/physical exercise-assignment engine are included.
- No live/paper trading, broker gateway, margin/borrow/financing, corporate
  actions, holiday calendar beyond US DST/17:00 roll. Full list:
  `docs/LIMITATIONS.md`.

## License

MIT © 2026 666-Quant. Third-party dependencies are permissive and attributed in
`THIRD_PARTY_NOTICES.md`.
