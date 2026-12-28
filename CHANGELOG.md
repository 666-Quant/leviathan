# Changelog

## [0.3.2] — 2026-12-28

### Added

- Continuous futures stitching (`leviathan stitch`, `leviathan_data::stitch_contracts`): ratio/difference/none back-adjustment with explicit CME trading-day roll dates, timestamp/segment validation and Parquet output.
- Optional `spec.accounting` financing/short-borrow/initial-margin/maintenance-margin overlay with deterministic margin-call liquidation (`exit_reason=margin_call`) and trading halt; defaults preserve bit-exact outputs.
- CME product-group holiday/early-close schedule (`cme_session_status`, `cme_early_close_days`): full closures, early halts, Good Friday short sessions and early closes for equity index, rates, energy, metals, FX, grains and livestock.
- L2 intrabar bracket replay (`execution.intrabar_l2_replay`): chronological in-bar `.depth` snapshot path for bracket targets/stops, depth-VWAP stop fills, snapshot-level target liquidity gate; bar OHLC remains the default/fallback.
- Tests for continuous stitching, accounting/margin, CME half-day calendar and intrabar L2 depth-VWAP stop fills.

## [0.3.1] — 2026-12-28

### Validation

- Real CME Globex validation with ESZ5 data from public Databento GLBX.MDP3 free samples: real MBP-10 top-10 book snapshots converted to `.depth` (237,447 records / 262 one-second bars, 49 L2 trades, equity 98,992.50, PASS) and real ESZ5 options MBP-1 quotes (4 contracts, futures-style European Black-76, IV 0.1313–0.1502, model mid error <= 1e-6). Optional env-gated CLI tests under `LEVIATHAN_REAL_CME_*`; see `docs/REAL_DATA_VALIDATION.md`. Official CME DataMine Market Depth FIX samples were located on the CME Client Systems Wiki, but cmegroup.com returns HTTP 403 to scripted downloads from this host.

### Performance (bit-exact outputs unchanged)

- Parallel block `.scid` decode with small per-worker buffers + memory-light OHLC bench loader; parallel chunked OHLC rounding inside the engine; hoisted per-symbol price scale; unchecked bitset reads after validation; preallocated trades buffer.
- Auto-PBO grid evaluation and walk-forward train-fold grid scoring parallelized with `--threads > 1` (deterministic order/tie-breaking).
- 4M bar warm benchmark: ~246–254 ms portable / ~230–232 ms native vs 466–631 ms baseline (same equity SHA-256, 4,654 trades); peak RSS ~216 MB. Signal-loop counters and overlapped OHLC pre-rounding producer; see `docs/BENCHMARKS.md`.
- Real strategy comparison vs official Python `nautilus_trader==2.0.0rc12`: MNQ 5s Bollinger+RSI, full 304,024 bars, 4,843/4,843 trades exact, equity exact (max diff 0), 0.162 s vs 4.424 s (~27× faster). See `docs/NAUTILUS_COMPARISON.md`.

## [0.3.0] — 2026-12-27

### Added / fixed

- Options: `--options-chain` (CSV/JSON/JSONL) and `--options-trades` (CSV/JSON/JSONL netting) file adapters; deterministic exercise/assignment engine (ITM auto-exercise/OTM expiry, cash + physical settlement, American early-exercise policy, per-position action/cash-flow/delivery output). Core + CLI tests.
- Extended real dual-run matrix across all desk strategy cards (MNQH27-CME 5s, 304,024 bars) vs clean canonical oracle.

## [0.2.0] — 2026-12-27

### Added / fixed

- Real-data validation for L2 `.depth` and options quote replay using public
  Binance market data (L2: 216 real BTCUSDT snapshots / 76 1s bars / 8,856
  depth records → 15 trades, PASS; options: 4 real BTC option contracts × 10
  bid/ask quotes, IV within exchange bid/ask IV, delta error <= 0.0003 vs
  Binance mark). See `docs/REAL_DATA_VALIDATION.md`; optional env-gated CLI
  tests and derived fixtures under `tests/real_data/`.
- Automatic PBO/CSCV matrix from `walk_forward.param_grid` when `--pbo-matrix`
  is not supplied (full-sample daily returns per grid config; result reports
  `source = walk_forward_param_grid`).
- CI: nightly fuzz-smoke job for `.scid`/`.depth`/rule parser targets; coverage
  line gate (`--fail-under-lines 70`).

- New `leviathan-bridge` crate: safe `run_stage2` Rust API plus legacy-compatible
  Stage 2 C ABI (`stage2_run`, `stage2_free_trades`, `stage2_trade_size`,
  `stage2_version`) for `orderflow-backtest`, replacing its removed
  `nautilus-bridge` dependency. Golden-fixture parity test covers all fixtures.
- Clean Stage 2 canonical semantics: trade records now store the actually
  closed quantity on partial closes (entry fee allocated proportionally); locked
  by `tests/golden/partial_close_qty/` (the `same_bar_flip`/real MNQ overlap
  scenario). Dual-run report added at `docs/DUAL_RUN_REPORT.md` documenting the
  Nautilus v2 bridge divergence (`crates/nautilus-bridge` needs repair or
  retirement from the cutover oracle).

- Real-data tick parity: legacy-compatible `.scid` tick bar aggregation (mid
  OHLC per bucket) and optional real `MESZ24-CME.scid` first-20k-record test
  matching `rust-ticks` on 3,705/3,705 trades + metrics, plus a portable
  synthetic tick golden fixture (11 trades).
- Metrics parity tests vs desk oracle for bar/tick real data; DSR and PBO/CSCV
  aligned with `validate.py` and covered by golden `validation_stats.json`.
- Walk-forward train-fold parameter-grid selection (`walk_forward.param_grid`,
  `selection_source = train_fold_grid`, `selected_params` per fold).
- L2 execution wiring: per-bar top-10 book snapshots, depth-VWAP market fills,
  `--liquidity-consumption` rejection when depth is insufficient, and
  snapshot-level `--queue-position` liquidity gate for bracket targets.
- Options: Black-76 futures-style pricing, American CRR tree, implied-vol
  solver, real quote replay with IV/Greeks/mid-PnL (`quotes` + `pricing`).
- Tick benchmark mode (`leviathan bench --mode tick`); fuzz targets in `fuzz/`.
- `orderflow-backtest` uses `leviathan-bridge` as its default Stage 2 backend
  (Python `stage2_rust.py` + Rust `orderflow-cli`); the optional subprocess
  adapter remains for CLI-based dual-run/parity runs.

## [0.1.0] — 2026-12-27

Initial public release.

### Added

- Pure-Rust workspace: `leviathan-core`, `leviathan-data`, `leviathan-strategy`,
  `leviathan-metrics`, `leviathan-cli` (`leviathan` binary), `leviathan-ffi` (optional C ABI).
- Stage 2 bar engine: latency queue, high-first brackets, stop rejection,
  slippage/fee accounting, shared-equity `risk_pct` sizing, synthetic
  end-of-data close, multi-symbol shared account.
- Tick execution engine over real `.scid` records (bucket-aligned bars,
  latency/bracket semantics).
- Sierra `.scid` (mmap + streaming) and `.depth` readers, Parquet bars I/O and
  equity/trades Parquet output, CME trading calendar (DST + 17:00 roll),
  disposable L1 cache.
- Strict strategy spec v1, feature registry (L1/derived/L2 columns), rule parser
  -> AST -> stack bytecode VM.
- Metrics matching the Stage 2 schema, monthly returns, drawdown episodes,
  Gate A/B, walk-forward splits (parallel folds), stress, Monte Carlo block
  bootstrap, DSR, PBO/CSCV.
- L2 book replay with depth features and depth-VWAP primitives; options
  metadata, Black-Scholes European price/Greeks, expiry settlement.
- CLI: `run`, `validate`, `bench`, `inspect`, `schema`; JSON schemas; exit-code
  contract; `--dry-run`, `--fail-fast`, `--threads`, `--no-cache`, `--json-log`.
- Golden parity fixtures from the Stage 2 oracle (single/multi-symbol) and
  optional real `MESZ24-CME.scid` 20k slice test (274 trades, bit-exact equity).
- Parser fail-closed tests, property tests, FFI test, CI/release workflows,
  docs (architecture, semantics, formats, strategy spec, CLI, metrics,
  limitations, benchmarks, integration), examples and benchmark runner.

### Verified performance (real MESZ24-CME.scid, i7-5500U)

- 20k bars: ~5–6 ms; 1M bars: ~146–163 ms; 4M bars warm: 0.466–0.631 s
  (best 0.466 s; final runs 0.485–0.578 s), peak RSS ~190–195 MB. See
  `docs/BENCHMARKS.md`.
