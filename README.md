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
- **Crates:** `leviathan-core`, `leviathan-data`, `leviathan-strategy`, `leviathan-metrics`, `leviathan-cli`, `leviathan-ffi`
- **License:** MIT (copyright 2026 666-Quant; see `LICENSE` and `THIRD_PARTY_NOTICES.md`)
- **Version:** `0.1.0`

> **Attribution note:** Leviathan contains no source code copied from RaptorBT,
> NautilusTrader, hftbacktest or any other backtester. Those projects were used
> only as behavioral/feature references; all implementation here is original and
> MIT-licensed. NautilusTrader v2 / `stage2_exact.py` / legacy `stage2-rs` from the
> private `orderflow-backtest` desk were used only as *parity oracles* while
> producing golden fixtures.

## Features

| Area | v0.1.0 status |
|---|---|
| Language / packaging | 100% Rust workspace; single `leviathan` binary; optional C ABI cdylib (`leviathan_stage2`) |
| Python | None (no Python files, PyO3, NumPy, pandas or Jupyter in this repo) |
| L1 bars | Sierra `.scid` (mmap / streaming) and Parquet feature bars; CME trading calendar (America/Chicago, 17:00 roll, DST) |
| Bar execution | Stage 2 bit-exact single-symbol semantics; multi-symbol shared equity; `latency_ms` queue; brackets; stop rejection; synthetic end-of-data close |
| Tick execution | `.scid` tick stream execution (bucket-aligned bars + real ticks); market/stop/limit semantics; delayed bracket rejection |
| L2 | `.depth` reader + stateful top-N book replay; L2 features (`obi`, `depth_imbalance`, `ofi`, `spread_ticks`, `microprice_dev`, ...); depth-VWAP primitives; CLI `l2` mode uses L2 features with bar execution (see `docs/LIMITATIONS.md`) |
| Options | Contract metadata, Black-Scholes price/Greeks, intrinsic/cash-settlement and position expiry PnL; `options` mode settles positions against real underlying close |
| Strategy engine | Strict JSON spec v1; feature registry; rolling/session/day features; rule parser -> AST -> stack bytecode VM; `and/or/not`, chained comparisons, ternary, whitelisted functions |
| Validation | Metrics, monthly returns, drawdown episodes, Gate A/B, walk-forward (rolling/anchored, parallel folds), stress, Monte Carlo circular block bootstrap, DSR, PBO/CSCV |
| Outputs | `result.json`, `equity.parquet`, `trades.parquet`, `log.txt`; legacy-compatible `trades` array in `result.json` |
| Quality | fmt, clippy `-D warnings`, unit/integration/golden/property tests, parser fail-closed tests, CI matrix, release workflow, `cargo-deny` config |

## Measured performance (real `.scid`, no synthetic claims)

Benchmark machine: **Intel Core i7-5500U @ 2.40 GHz, 4 threads, 7.6 GB RAM, Linux 6.12 x86_64**.
Input: real **`MESZ24-CME.scid`** (27,949,516 records), `leviathan bench` deterministic
signal pattern, single-threaded engine.

| Slice | Time (warm cache) | Timings | Peak RSS | Trades |
|---:|---:|---|---:|---:|
| 20,000 bars | **5.0 ms** | load 2.1 ms / signals 0.2 ms / simulate 2.7 ms | 5.3 MB | 274 |
| 1,000,000 bars | **148 ms** | load 43.5 ms / signals 5.3 ms / simulate 99.3 ms | 50.7 MB | 1,786 |
| 4,000,000 bars | **466–631 ms** (recent final runs 485–578 ms) | load 176–208 ms / signals 21–32 ms / simulate 244–398 ms | 190–195 MB | 4,654 |

First cold-disk 4M run took 1.99 s (load 1.64 s, page cache cold); repeated warm
runs are 0.47–0.50 s. Targets: 4M bar warm ≤ 1.0 s (stretch ≤ 0.5 s; best observed 0.466 s, not
consistent on every run), RSS ≤ 256 MB, 20k bar parity ≤ 10 ms. Full numbers
and commands: `docs/BENCHMARKS.md`.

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
optional real-data MESZ24 slice (`LEVIATHAN_REAL_SCID`).

## Scope / limitations (short)

- Bar/tick execution is validated to be Stage 2 parity; real-data tick parity
  against the legacy tick worker is not yet wired into CI.
- L2 `.depth` replay produces real book features and exposes depth-VWAP
  primitives, but CLI `l2` mode currently fills orders with the bar engine (no
  intrabar depth-VWAP fill wiring or queue/liquidity-consumption simulation yet).
  Queue/liquidity flags are accepted but not simulated; no synthetic depth is
  ever generated.
- Options mode covers metadata/Greeks/expiry settlement; there is no option
  quote/trade chain replay yet (no real option data was available).
- No live/paper trading, broker gateway, margin/borrow/financing, corporate
  actions, holiday calendar beyond US DST/17:00 roll. Full list:
  `docs/LIMITATIONS.md`.

## License

MIT © 2026 666-Quant. Third-party dependencies are permissive and attributed in
`THIRD_PARTY_NOTICES.md`.
