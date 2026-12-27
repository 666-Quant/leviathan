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
  applies a snapshot-level liquidity gate to bracket target exits. Depth-VWAP
  and snapshot primitives are unit tested; no real `.depth` file was available
  for a real-data L2 backtest.
- Options: metadata, Black-Scholes European price/Greeks, Black-76 futures-style
  options, American CRR binomial price, implied-volatility solver, expiry
  settlement and **real option quote replay** (`quotes` + `pricing` in the
  options JSON) with IV/Greeks/mid-PnL output.
- Fuzz targets in `fuzz/` for `.scid`, `.depth` and rule parsing.

## Known limits

### Execution / parity

- Tick-mode parity is verified for the legacy `rust-ticks` convention on
  one-second buckets (bucket-aligned mid OHLC + real tick stream). Continuous
  multi-contract stitching is not implemented in Leviathan; pass the real
  contract `.scid` or a pre-adjusted file.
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
- PBO requires an explicit returns matrix JSON via `--pbo-matrix`; automatic
  matrix generation from a stage-1 parameter sweep is desk-side work.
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
- Bracket stop/target trigger ordering still uses bar OHLC high-first semantics;
  intrabar depth path replay for bracket triggers and depth-VWAP stop fills is
  not implemented.
- No real `.depth` file was available in the research workspace; real-data L2
  backtests are unvalidated. No synthetic depth is generated; missing `.depth`
  fails closed.

### Options

- Quote replay consumes externally supplied real option quotes (`quotes` JSON);
  there is no built-in option chain/trade file adapter, futures-style settlement
  workflow, or exchange exercise/assignment engine.
- `futures_style` selects Black-76 pricing; settlement remains cash intrinsic
  based on the underlying close. American prices use a CRR tree; Greeks for
  American positions are European Black-Scholes Greeks at the implied vol (not
  tree finite-difference Greeks).
- Real option data was not available; option quote/IV/Greeks tests use synthetic
  test fixtures only. Greeks are not fabricated in the CLI when inputs are
  missing.

### Data / accounting

- Engine arithmetic follows the oracle's exact `f64` ordering for parity;
  integer `Money`/`Px` helpers exist but the hot engine does not use pure
  integer accounting.
- `.scid` loader repairs invalid open and expands high/low to include open/close
  (Stage 2 contract); tick-mode bar aggregation follows the legacy L1 quote/mid
  contract.
- CME calendar implements America/Chicago DST and 17:00 roll; exchange holidays
  and half-days are not modelled, and no roll/back-adjust logic is included for
  continuous contracts.
- No margin/borrow/financing, corporate actions, multi-currency conversion or
  partial-fill/queue modelling in bar/tick modes.
- `read_bars_parquet` requires all base OHLC columns; slicing parquet uses
  in-memory column slices.
- L1 cache is disposable and keyed on path/size/mtime/start/limit; it does not
  validate cached content against `.scid` bytes beyond the fingerprint.

### Integration

- `orderflow-backtest` now uses `leviathan-bridge` as its Stage 2 backend
  (`stage2_backend = "leviathan"`; CLI tick path remains `rust-ticks`). The old
  `crates/nautilus-bridge` and `crates/nautilus-patches` were removed from the
  desk repo. A full one-week dual-run across all desk strategy cards is still
  an operational acceptance step owned by the desk; only the real MNQ 5s
  strategy dual-run (304,024 bars, 4,073/4,073 trades vs the clean oracle) is
  recorded so far in `docs/DUAL_RUN_REPORT.md`.
- Raw `.scid`/`.depth` files are not committed to this public repo;
  `tests/real_data/` contains only oracle summaries/specs. Tests activate with
  `LEVIATHAN_REAL_SCID`.
- The latest GitHub release is `v0.1.0` (older than the post-release commits
  adding `leviathan-bridge`, parity fixes and real dual-run); a new release tag
  (`v0.2.0`) and crates.io publication are pending. Release assets currently
  package the `leviathan` binary only, not `libleviathan_bridge`.
- Fuzz targets are provided but not run in regular CI (run manually/nightly).
- Coverage is measured and uploaded as a CI artifact, but no hard fail-under
  threshold is enforced yet.
- `chrono` (transitive via Arrow/Parquet) has an upstream unmaintained advisory
  ignored in `deny.toml` with a documented reason; revisit when upgrading Arrow.

### Performance

- Benchmark numbers are machine-specific (Intel i7-5500U, 7.6 GB RAM) and use
  the deterministic bench signal pattern; cold-disk first run is slower.
- 4M bar warm runs vary ~0.47–0.63 s on the reference machine (≤1 s target met,
  0.5 s stretch not guaranteed). Tick benchmark mode exists (`bench --mode tick`)
  but no large-scale tick throughput claim is made here.
