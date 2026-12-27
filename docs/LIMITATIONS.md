# Limitations & Scope

## Implemented and validated

- Pure-Rust Stage 2 bar engine with **bit-exact single-symbol parity** against
  oracle fixtures (latency 0/1500 ms, no brackets, fee/slippage, `risk_pct`,
  delayed stop rejection, bracket high/low, same-bar flip, TP/SL tie, end-of-data
  synthetic close) and real `MESZ24-CME.scid` 20k bars (274/274 trades + equity
  hash).
- Multi-symbol deterministic shared-equity loop; golden multi-symbol fixture
  matches the legacy Rust Stage 2 oracle.
- `.scid` / `.depth` / Parquet parsers fail closed; CME calendar DST + 17:00 roll.
- Tick execution engine over real `.scid` records (bucket-aligned bars, latency,
  brackets, stop rejection, end-of-data); tested on synthetic `.scid`; data
  supports real `.scid` files.
- Feature registry + rule DSL/bytecode; metrics; Gate A/B; walk-forward; stress;
  Monte Carlo; DSR; PBO/CSCV.
- L2 book replay + features + depth-VWAP primitives + CLI `l2` mode feature
  replay; options metadata/Greeks/settlement + `options` mode settlement.

## Known limits (v0.1.0)

### Execution / parity

- Tick execution has not yet been dual-run trade-by-trade against the legacy
  `orderflow-rs` tick worker on real `.scid` data; only unit/CLI tests and
  synthetic `.scid` integration tests cover it today. Do not claim real-tick
  bit-exact parity until that dual-run is added.
- Multi-symbol bar semantics follow the legacy Rust bridge loop; Nautilus v2
  bar-group ordering can differ from the legacy Python per-symbol quirk (the
  golden multi-symbol fixture is generated from the legacy Rust oracle).
- Pipeline walk-forward reuses globally computed feature columns (all features
  are causal, so no lookahead, but session/day features in a test window can use
  prior train history); it does not perform parameter selection
  (`selection_source: fixed_params`). Train metrics are reported for each fold;
  test metrics are not selected/optimized.
- OOS cut uses floor of in-sample days with `oos_fraction` clamp [0.05, 0.5];
  exact day-boundary selection may differ by one day from the old Python worker
  in edge cases.

### L2 / `.depth`

- CLI `l2` mode replays real `.depth` into per-bar L2 feature columns
  (`obi`, `depth_imbalance`, `ofi`, `spread_ticks`, `microprice_dev`, BBO
  columns) and runs the bar execution engine for fills. Intrabar depth-VWAP
  market fills and queue-position/liquidity-consumption simulation are **not**
  wired into the pipeline yet; `--queue-position` and
  `--liquidity-consumption` are accepted opt-in flags reserved for that work.
- Core `L2Book::depth_vwap` / `execute_market_order` / marketable-limit
  primitives and tests exist, but no real `.depth` file was available in the
  research workspace, so real-data L2 backtests were not validated.
- No synthetic depth is generated; missing `.depth` fails closed.

### Options

- Contract metadata, Black-Scholes-Merton European price/Greeks, intrinsic and
  cash-settlement value, position expiry PnL are implemented and tested.
- There is no option quote/trade chain replay, implied-vol surface, American
  exercise solver, futures-style option settlement, or real option data test.
  `options` mode currently settles positions against the last real underlying
  close from `--data`. Greeks are not fabricated in the CLI.

### Data / accounting

- Engine arithmetic follows the oracle's exact `f64` ordering for parity;
  integer `Money`/`Px` helpers exist but the hot engine does not use pure
  integer accounting.
- `.scid` loader repairs invalid open and expands high/low to include open/close
  (Stage 2 contract); original raw values are not preserved in bars.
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

- The private `orderflow-backtest` desk keeps its current `nautilus-v2`
  production backend; Leviathan is integrated through the adapter/CLI contract (see
  `docs/INTEGRATION.md`) and dual-run cutover is not yet forced.
- `orderflow-backtest` raw `.scid`/`.depth` files are not committed to this
  public repo; `tests/real_data/` contains only oracle summaries and a spec.

### Performance

- Benchmark numbers are machine-specific (Intel i7-5500U, 7.6 GB RAM) and use
  the deterministic bench signal pattern; cold-disk first run is slower (page
  cache). No claims are made for other machines/patterns before measurement.
- CLI `run` with full validation and Parquet output is heavier than `bench`
  (position/cash series, JSON trades, validation extras).
