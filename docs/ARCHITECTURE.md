# Architecture

## Workspace crates

| Crate | Modules | Responsibility |
|---|---|---|
| `leviathan-core` | `engine`, `tick`, `l2`, `options`, `types`, `bitset` | Deterministic Stage 2 bar engine, tick engine, L2 book/features/VWAP primitives, option metadata/Greeks/settlement, fixed-point helpers, signal bitsets |
| `leviathan-data` | `scid`, `depth`, `parquet_io`, `calendar`, `cache` | Zero-copy `.scid` header/record validation, `.depth` reader, Parquet bar/equity/trade I/O, CME trading calendar, disposable L1 cache |
| `leviathan-strategy` | `spec`, `features`, `rules` | Strict spec v1, CME instrument presets/resolution, risk `rr` resolution, feature registry/derived features, rule tokenizer/parser/AST/stack bytecode VM |
| `leviathan-metrics` | `lib` | Metrics, monthly returns, drawdown episodes, Gate A/B, walk-forward splits, deterministic PRNG, Monte Carlo block bootstrap, DSR, PBO/CSCV |
| `leviathan-cli` | `main`, `pipeline`, `bench`, `l2`, `schema` | `leviathan` binary and end-to-end orchestration |
| `leviathan-ffi` | `lib` | Optional C ABI (`leviathan_stage2_version`, `leviathan_stage2_run`, `leviathan_stage2_free`) |
| `leviathan-bridge` | `lib` | Stage 2 Rust API + C ABI bridge for `orderflow-backtest` (`run_stage2`, `stage2_run`, `stage2_free_trades`, `stage2_trade_size`, `stage2_version`) |

## Data flow

1. **Spec parse** (`leviathan-strategy::spec`): strict JSON with `deny_unknown_fields`
   on every struct; unknown fields, non-finite numbers, bad timeframe or unknown
   symbols without instrument metadata fail with exit code 3. Spec hash is
   `sha256(canonical_json(spec))`.
2. **Data load** (`leviathan-data`):
   - `.scid`: header validation (signature, record size, header size, trailing
     record), streaming read (`File` chunks) into columnar `f64` arrays for
     memory-bounded runs; `mmap` reader for inspect/random access.
   - `.parquet`: Arrow batches -> columnar `f64` arrays; all base columns
     validated; extra `Float64` columns are preserved as feature columns.
   - multi-symbol: per-symbol validation, strict calendar alignment via timestamp
     intersection; empty intersection fails closed.
3. **Feature/signal pass** (`leviathan-strategy`): only requested features plus
   identifiers referenced by rules are materialized. Base L1 columns are always
   present; rolling/session/day features are computed in one causal O(n) pass;
   rule bytecode is evaluated per symbol into 0/1 masks and packed into bitsets.
4. **Execution** (`leviathan-core`): the bar engine consumes shared timestamps,
   per-symbol OHLC slices and four signal bitsets. Tick mode aggregates `.scid`
   records into timeframe buckets for bars/signals and replays the raw records as
   ticks through the tick engine. L2 mode replays `.depth` records into per-bar
   L2 feature columns.
5. **Metrics/validation** (`leviathan-metrics`): normalized equity (`equity /
   total_init`), CME day-end indices, period ends, trade PnLs and OOS cut feed
   the metric dictionary; validation extras (stress, Monte Carlo, walk-forward,
   DSR, PBO) are optional per spec.
6. **Output** (`leviathan-cli`): `result.json`, `equity.parquet`,
   `trades.parquet`, `log.txt` (when `--out` is given); console summary or full
   JSON otherwise.

## Bar engine design

- State lives in `SymbolState`: instrument metadata, current rounded OHLC,
  position/open info, pending orders (`Vec<Order>`), bracket, pending child
  bracket, pending entry/exit flags, last raw/book close.
- A single shared account holds `balance`; equity marks open positions at each
  symbol's `last_close` (single-symbol fast path avoids the loop).
- Order/fill events settle through a priority scan over `(ready_ts, seq)` among
  pending orders, bracket deliveries and bracket cancels. At most 1000 events
  settle per bar.
- Signal flags are read from `BitSet` words (`O(1)` bit test).
- Hot loop performs no heap allocation once capacities are established; per-bar
  output vectors are preallocated. `collect_series=false` skips position/cash
  vectors (used by validation and benchmark runs).
- Single-symbol engine reproduces the oracle's exact ordering: component phases,
  per-symbol loop structure, equity snapshot timing, bracket trigger order,
  synthetic close at end-of-data.
- Performance pass: `.scid` loads decode fixed 64K-record blocks in parallel
  via Rayon (small per-worker buffers, deterministic block order); the engine
  pre-rounds OHLC chunks (131K bars) in parallel with the exact same
  `round_bar_value` function on a producer thread overlapped with sequential
  simulation of the previous chunk, while the state machine itself remains
  sequential and bit-exact. Auto-PBO/walk-forward grid scoring parallelizes
  independent configs with `--threads > 1` and preserves result order/tie-breaking.

## Tick engine design

`run_tick_engine` accepts an iterator of `Tick { ts_ns, low, high }` (from real
`.scid` records) and bucket-aligned bars. Ticks are filtered (positive
price/spread >= 1 tick), converted to `mid=(low+high)/2`, bucketed by
`ts_ns.div_euclid(timeframe_ns)*timeframe_ns`, and processed in file order. A
bar's signals are evaluated when the next bucket arrives (or at stream end); the
signal close timestamp is `bar_ts + timeframe_ns`, so `latency_ms` determines
the first eligible tick. Pending entries/exits, bracket activation/rejection and
stops/targets are processed per tick with deterministic ordering.

## Threading model

- One simulation state machine is deterministic and sequential; parallel
  pre-rounding/loading produces identical inputs (bit-exact output hashes).
- `.scid` block decode and per-chunk OHLC rounding use the Rayon pool
  (`RAYON_NUM_THREADS` controls it; default all logical CPUs).
- Independent walk-forward folds / param-grid configs are parallelized when
  `--threads N` with `N > 1`; results are collected in deterministic order with
  identical tie-breaking. Auto-PBO full-sample grid returns are also parallel
  with `--threads > 1`.
- No shared mutable state between folds/configs; each constructs its own engine.

## Memory budget

- Streaming `.scid` loader reads fixed 8192-record chunks; only the requested
  columns are stored.
- 4M bars benchmark: ~190 MB peak RSS (timestamps + 4 OHLC `f64` columns +
  equity + signals + small engine state). No tick/bar object graph.
- Full CLI run additionally stores position/cash series and writes Parquet in
  one batch; metrics allocate only a few length-n vectors.

## Error/exit contract

| Exit code | Meaning |
|---:|---|
| 0 | Success |
| 2 | Gate/verdict FAIL |
| 3 | Spec/data/validation error (fail-closed) |
| 4 | Runtime/I/O error |
