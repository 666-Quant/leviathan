# Limitations & Scope

## Implemented and validated

- Pure-Rust Stage 2 bar engine with **bit-exact single-symbol parity** against
  oracle fixtures and real `MESZ24-CME.scid` 20k bars (274/274 trades + equity
  hash).
- **Real tick parity** validated against the legacy `orderflow-rs` `rust-ticks`
  kernel on real `MESZ24-CME.scid` first 20,000 records (13,240 one-second bars,
  3,705/3,705 trades, identical metric dictionary and ending equity) plus a
  portable synthetic `.scid` golden fixture (11 trades, 320 bars).
- Metrics dictionary parity against the desk `metrics.py` / `validate.py` oracle:
  all 27 metric fields match on bar and tick oracle runs; DSR and PBO/CSCV match
  golden Python values; monthly returns/drawdown episodes are implemented.
- `.scid` / `.depth` / Parquet parsers fail closed; CME calendar DST + 17:00 roll.
- Multi-symbol deterministic shared-equity loop; golden multi-symbol fixture
  matches the legacy Rust Stage 2 oracle.
- Feature registry + rule DSL/bytecode; Gate A/B; walk-forward (rolling/anchored,
  optional train-fold parameter-grid selection via `walk_forward.param_grid`);
  stress; Monte Carlo circular block bootstrap; DSR; PBO/CSCV (`--pbo-matrix`).
- L2 `.depth` replay produces real book features, per-bar top-10 book snapshots,
  and wires **depth-VWAP market fills** into the execution engine; optional
  `--liquidity-consumption` requires full displayed depth and `--queue-position`
  applies a snapshot-level liquidity gate to bracket target exits. Validated on
  real Binance SPOT BTCUSDT 100-level snapshots converted to Sierra `.depth`
  (216 snapshots, 76 1s bars, 8,856 records; 15 trades, PASS) — see
  `docs/REAL_DATA_VALIDATION.md`.
- Options: metadata, Black-Scholes European price/Greeks, Black-76 futures-style
  options, American CRR binomial price, implied-volatility solver, expiry
  settlement and **real option quote replay** (`quotes` + `pricing` in the
  options JSON) with IV/Greeks/mid-PnL output. Validated on real Binance
  BTC options bid/ask quotes + underlying bars (4 contracts, 10 quotes each;
  IV within exchange bid/ask IV, delta error <= 0.0003 vs Binance mark).
- Built-in **option chain** (`--options-chain`, CSV/JSON/JSONL) and **option
  trades** (`--options-trades`, CSV/JSON/JSONL netting) file adapters.
- Local **exercise/assignment engine**: ITM auto-exercise/OTM expiry, cash and
  physical settlement for long/short calls/puts, American early-exercise
  decision (`intrinsic >= American continuation`), per-position action/cash-flow
  /underlying-delivery output; locked by core and CLI tests.
- Fuzz targets in `fuzz/` for `.scid`, `.depth` and rule parsing, with a
  nightly fuzz-smoke CI job (`scid_parse`, `depth_parse`, `rule_parse`).
- Automatic PBO matrix from `validation.walk_forward.param_grid` when
  `--pbo-matrix` is not supplied (full-sample daily returns per grid config).
- Coverage gate: CI fails below 70% line coverage (measured ~76% at 2026-12-27).

## Known limits

### Execution / parity

- Tick-mode parity is verified for the legacy `rust-ticks` convention on
  one-second buckets (bucket-aligned mid OHLC + real tick stream).
  `leviathan stitch --leg A.scid --leg B.scid --roll-date YYYY-MM-DD` (or
  `leviathan_data::stitch_contracts`) builds ratio/difference/none continuous
  series from explicit CME trading-day roll dates; automatic volume/OI roll
  detection and exchange calendar spreads are not modelled.
- Multi-symbol bar semantics follow the legacy Rust bridge loop and clean
  `stage2_exact` semantics; locked by the golden multi-symbol fixture
  (`tests/golden/multi_symbol`).
- Walk-forward without `param_grid` uses fixed params (`selection_source =
  fixed_params`); with `param_grid` it selects the best config on each train
  fold by `validation.objective` (maximized; `max_drawdown_pct` minimized) and
  reports `selected_params` and `selection_source = train_fold_grid`.
- OOS cut uses floor of in-sample days with `oos_fraction` clamp [0.05, 0.5];
  exact day-boundary selection may differ by one day from the old Python worker
  in edge cases.
- PBO accepts an explicit returns matrix JSON via `--pbo-matrix`; without it,
  when `walk_forward.param_grid` is configured, Leviathan automatically builds
  the matrix from full-sample daily returns of every grid config. Stage-1
  parameter sweeps that are not expressed as `param_grid` still need an
  explicit matrix from the desk.
- Monte Carlo uses the same circular block-bootstrap statistical method but a
  deterministic SplitMix64 PRNG (Rust), not NumPy PCG64; paths are not expected
  to be byte-identical across implementations, only deterministic per seed.

### L2 / `.depth`

- Market fills in `execution.mode=l2` use real replayed top-10 depth-VWAP when
  a book snapshot exists for the bar; if the book is empty:
  - `--liquidity-consumption` rejects the order (no synthetic liquidity);
  - without it, the engine falls back to the bar close ± slippage model.
- `--queue-position` is a conservative **snapshot-level liquidity gate** on
  target exits (requires displayed liquidity at/through target price with the
  exit-side snapshot); it is not a full event-by-event MBO queue simulator.
- Default bracket trigger ordering remains bar OHLC high-first. Setting
  `execution.intrabar_l2_replay=true` evaluates delivered brackets on
  chronological in-bar `.depth` snapshots with target price fills and real
  depth-VWAP stop fills (bars without in-bar snapshots fall back to OHLC).
  MBO order-by-order queue replay is still out of scope.
- Real-data L2 validation was done on Binance SPOT crypto snapshots and real
  CME ESZ5 MBP-10 Databento sample snapshots converted to `.depth`; official CME
  DataMine FIX files remain blocked from this host. No synthetic depth is
  generated; missing `.depth` fails closed.

### Options

- Exercise/assignment is a deterministic local engine driven by the supplied
  settlement underlying close and optional early-exercise policy; there is no
  exchange assignment-report reconciliation, margin netting or futures-style
  daily mark-to-market settlement workflow beyond cash/physical delivery
  accounting.
- `futures_style` selects Black-76 pricing; cash settlement uses intrinsic on
  the underlying close and physical settlement tracks underlying delivery qty +
  strike cash flow. American prices use a CRR tree; Greeks for American
  positions are European Black-Scholes Greeks at the implied vol (not tree
  finite-difference Greeks).
- Real-data option validation was done on Binance BTC options quotes + SPOT
  underlying bars (European cash-settled crypto options); CME futures options
  and exchange-specific assignment reports remain desk-data pending. Greeks
  are not fabricated in the CLI when inputs are missing. Theta is annualized
  Black-Scholes theta (Binance mark reports per-day theta).

### Data / accounting

- Engine arithmetic follows the oracle's exact `f64` ordering for parity;
  integer `Money`/`Px` helpers exist but the hot engine does not use pure
  integer accounting.
- `.scid` loader repairs invalid open and expands high/low to include open/close
  (Stage 2 contract); tick-mode bar aggregation follows the legacy L1 quote/mid
  contract.
- CME calendar implements America/Chicago DST, 17:00 roll and product-group
  holiday/early-close helpers (`cme_session_status`, `cme_early_close_days`)
  encoding the published 2026 pattern for equity index, rates, energy, metals,
  FX, grains and livestock; exchange announcements near holidays can override
  the pattern, and intraday session breaks are not modelled.
- Optional `spec.accounting` applies deterministic bar-time financing on long
  notional, short borrow and initial/maintenance margin (margin-call liquidation
  and trading halt) without changing default outputs; corporate actions,
  multi-currency conversion and partial-fill/queue modelling in bar/tick modes
  remain out of scope.
- `read_bars_parquet` requires all base OHLC columns; slicing parquet uses
  in-memory column slices.
- L1 cache is disposable and keyed on path/size/mtime/start/limit; it does not
  validate cached content against `.scid` bytes beyond the fingerprint.

### Integration

- `orderflow-backtest` now uses `leviathan-bridge` as its Stage 2 backend
  (`stage2_backend = "leviathan"`; CLI tick path remains `rust-ticks`). The old
  `crates/nautilus-bridge` and `crates/nautilus-patches` were removed from the
  desk repo. The extended real dual-run matrix over all desk strategy cards
  (MNQH27-CME 5s, 304,024 bars, signal parity vs clean canonical oracle) is
  recorded in `docs/DUAL_RUN_REPORT.md`; a one-week live desk acceptance run
  remains an operational step owned by the desk.
- Raw `.scid`/`.depth` files are not committed to this public repo;
  `tests/real_data/` contains only oracle summaries/specs. Tests activate with
  `LEVIATHAN_REAL_SCID`.
- Release `v0.3.2` packages the `leviathan` binary plus the
  `libleviathan_bridge` and `libleviathan_stage2` shared libraries; crates.io
  publication is still pending (manual token/owner step).
- Fuzz targets run as a bounded nightly-fuzzer smoke job in CI (200 runs per
  target); deeper multi-hour fuzzing remains manual.
- Coverage is measured/uploaded as a CI artifact with a 70% line fail-under
  gate; branch coverage is not gated.
- `chrono` (transitive via Arrow/Parquet) has an upstream unmaintained advisory
  ignored in `deny.toml` with a documented reason; revisit when upgrading Arrow.

### Performance

- Benchmark numbers are machine-specific (Intel i7-5500U, 7.6 GB RAM) and use
  the deterministic bench signal pattern; cold-disk first run is slower.
- After the deterministic optimization passes (parallel `.scid` block decode,
  chunked OHLC pre-rounding overlapped with the sequential state machine,
  hoisted scale, signal-loop counters, parallel `--threads` grid scoring) 4M
  bar warm runs are ~246–254 ms portable / ~230–232 ms native on the reference
  machine (4-thread Rayon; bit-exact hashes unchanged, ~216 MB peak RSS). Tick
  benchmark mode exists (`bench --mode tick`) but no large-scale tick
  throughput claim is made here.
- The sequential state machine still processes one bar symbol-loop at a time;
  load/pre-rounding/extras parallelism does not change event ordering. Full
  disk-read/simulation overlap is not implemented (`.scid` decode is parallel
  blocks and OHLC pre-rounding overlaps simulation); PGO/BOLT tooling was not
  available on the benchmark host (native `target-cpu` was measured).
