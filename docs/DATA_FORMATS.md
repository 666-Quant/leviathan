# Data Formats

## Sierra `.scid` (L1)

- 56-byte header: `"SCID"`, `u32 header_size`, `u32 record_size=40` (or 0
  legacy), `u32 version`.
- 40-byte little-endian records:
  - `i64 ts_us` — microseconds since 1899-12-30 UTC
  - `f32 open, high, low, close`
  - `u32 num_trades, total_vol, bid_vol, ask_vol`
- Timestamp conversion: `ts_ns = (ts_us - 2_209_161_600_000_000) * 1000`.
- Validation: bad signature, file too small, header-only, unsupported record
  size, trailing partial record, non-positive/invalid close, non-increasing
  timestamps fail closed.
- Bar repair: invalid/non-positive open falls back to previous close; high/low
  are expanded to include open/close (Stage 2 data contract).
- Readers: `ScidFile` (mmap, random access used by inspect/tick iterator) and
  `stream_scid` / `load_scid_bars` (chunked sequential read, memory-bounded).

## Sierra `.depth` (L2)

- 64-byte header, then 24-byte little-endian records:
  - `i64 ts_us`
  - `u8 command` — 0 no-op, 1 clear, 2 add bid, 3 add ask, 4 modify bid,
    5 modify ask, 6 delete bid, 7 delete ask
  - `u8 flags`
  - `u16 num_orders`
  - `f32 price_raw`
  - `u32 quantity`
  - `u32 reserved`
- Validation: missing file, file too small, truncated record, zero records,
  unknown command, invalid price on non-clear events, non-positive or
  non-monotonic timestamps fail closed.
- `price_raw * price_multiplier` (from real instrument metadata / CLI
  `--price-multiplier`) produces instrument prices. No synthetic depth is ever
  generated.

## Parquet bars

Required columns:

| Column | Type | Notes |
|---|---|---|
| `ts_event` | Int64 | Unix ns, strictly increasing, unique |
| `open/high/low/close` | Float64 | finite, positive, OHLC-consistent |
| `volume` | Float64 | optional; defaults to 0 |
| `buy_vol`, `sell_vol`, `num_trades` | Float64 | optional; default 0 |

Any additional `Float64` columns (e.g. `mid`, `microprice`, `obi`,
`depth_imbalance`, `ofi`, precomputed indicators) are loaded into the feature
table untouched. Row count must be non-empty; column lengths must agree.

## Strategy spec JSON v1

Strict schema: every struct uses `deny_unknown_fields`; unknown fields, wrong
types, non-finite numbers, unknown symbols without metadata, invalid timeframe
or unsupported execution mode fail with exit code 3. Full JSON Schema:
`leviathan schema --kind spec`.

Example:

```json
{
  "spec_version": 1,
  "id": "mnq-example",
  "symbols": ["MNQ"],
  "timeframe": "1s",
  "features": ["microprice_dev", "obi"],
  "params": {"thr": 0.5, "stop_ticks": 20, "rr": 1.5},
  "rules": {
    "long_entry": "microprice_dev > thr",
    "short_entry": "microprice_dev < -thr",
    "long_exit": "microprice_dev < 0",
    "short_exit": "microprice_dev > 0"
  },
  "costs": {"fee_per_side_usd": 0.94, "slippage_ticks": 1},
  "risk": {
    "stop_ticks": "stop_ticks",
    "rr": "rr",
    "sizing": {"mode": "risk_pct", "value": 0.2, "contracts": 1, "max_contracts": 100}
  },
  "execution": {"mode": "bar", "latency_ms": 2.0, "tick_execution": false},
  "backtest": {"init_cash": 100000.0, "start": 0, "end": null, "full_sample": false, "oos_fraction": 0.3},
  "validation": {
    "objective": "net_sharpe",
    "walk_forward": {"windows": 4, "anchored": false, "min_train_frac": 0.5},
    "stress": {"fee_multiplier": 2.0, "slippage_multiplier": 2},
    "mc": {"paths": 200, "block_days": 5, "seed": 42},
    "dsr": {"n_trials": 1, "sr_variance": null},
    "pbo": {"max_combos": 1000, "seed": 42},
    "gate_a": {"min_trades": 30, "min_profit_factor": 1.2},
    "gate_b": {"min_trades": 30, "min_net_sharpe": 1.0, "max_drawdown_pct": 25.0, "min_oos_sharpe": 0.5}
  }
}
```

Notes:
- Numeric fields must be finite; `risk.stop_ticks`/`target_ticks`/`rr` may be
  literal numbers or parameter names; `target_ticks = rr * stop_ticks` when
  absent.
- `execution.mode`: `bar` | `tick` | `l2` | `options`; `bar` +
  `tick_execution: true` selects tick execution; `tick` mode requires `.scid`.
- `backtest.full_sample: true` disables OOS split and sets OOS metrics equal to
  full-sample metrics.
- Built-in instrument presets: MES, MNQ, ES, NQ, MYM, M2K, RTY, YM, CL, MCL,
  NG, GC, MGC, SI, ZB, ZN. Unknown symbols require `instruments.<SYM>`
  (`tick_size`, `tick_value`, `multiplier`, `price_precision`, optional
  `fee_per_side_usd`).
- `risk.sizing.value` for `risk_pct` is percent of the per-symbol equity sleeve.

## Outputs

`result.json` (schema: `leviathan schema --kind output`) top-level keys:
`engine`, `engine_version`, `spec_id`, `spec_hash`, `data_fingerprint`,
`backend`, `execution`, `symbols`, `bars`, `n_trades`,
`initial_cash_total_usd`, `net_pnl_usd`, `equity_end`, `equity_sha256`,
`metrics`, `per_symbol`, `gate_a`, `gate_b`, `verdict`, `walk_forward`,
`stress`, `mc`, `dsr`, `pbo`, `monthly_returns`, `drawdown_episodes`,
`trades` (legacy-compatible field names plus `fees_usd`, `exit_reason`,
`bars_held`), `timings_ms`, `validate_mode`, `full_sample`, `oos_cut_idx`,
`params`.

`equity.parquet` columns:

| Column | Type | Notes |
|---|---|---|
| `ts_ns` | Int64 | bar timestamp |
| `equity` | Float64 | normalized equity (`raw equity / total_init`, starts 1.0) |
| `drawdown_pct` | Float64 | `(equity / running_peak - 1) * 100` (<= 0) |
| `position` | Int8 | sign of net position (-1/0/+1) |
| `cash` | Float64 | balance normalized by `total_init` |

`trades.parquet` columns: `trade_id` Int64, `symbol` Utf8, `side` Utf8
(`LONG`/`SHORT`), `entry_ts_ns` Int64, `exit_ts_ns` Int64, `entry_price`
Float64, `exit_price` Float64, `qty` Float64, `fees` Float64, `pnl` Float64,
`exit_reason` Utf8 (`signal`/`stop`/`target`/`end_of_data`), `bars_held` Int64.

`log.txt`: one-line run summary.

## Options positions JSON (`leviathan schema --kind option`)

```json
{
  "positions": [
    {
      "contract": {
        "symbol": "MNQ_C_105", "underlying": "MNQ", "strike": 105.0,
        "expiry_ns": 1700000000000000000, "right": "call", "multiplier": 2.0,
        "exercise_style": "european", "settlement_type": "cash",
        "futures_style": false
      },
      "qty": 2.0, "avg_price": 1.25
    }
  ],
  "pricing": {"rate": 0.04, "dividend_yield": 0.0, "use_american": false},
  "quotes": [
    {"ts_ns": 1700000000500000000, "symbol": "MNQ_C_105", "bid": 4.6, "ask": 4.8, "underlying_price": 102.0}
  ]
}
```

`quotes` and `pricing` are optional; when present, each position's real quotes
are replayed, mid-PnL/IV/model price/Greeks are reported, and missing quotes for
a position fail closed. `futures_style: true` selects Black-76 pricing.

Used by `leviathan run` with `execution.mode = "options"` and `--options <file>`;
settlement underlying price is the last real close of `--data`.

### Option chain file (`--options-chain`)

CSV or JSON/JSONL rows with real contract metadata + real bid/ask quote. CSV
header columns (order irrelevant):

`ts_ns,symbol,underlying,strike,expiry_ns,right,multiplier,exercise_style,settlement_type,bid,ask`

Optional columns: `futures_style`, `underlying_price`, `qty`, `avg_price`.
When `qty` and `avg_price` are both present on a row, the row also creates an
`OptionPosition` (duplicate position symbols across sources fail closed).
JSON can be an array, JSONL lines, or `{"chain": [...]}` / `{"rows": [...]}`.
Every row is validated (`row.validate()`); invalid bids/asks, crossed quotes,
bad enums, unknown fields or inconsistent metadata for one symbol fail closed.
Example:

```csv
ts_ns,symbol,underlying,strike,expiry_ns,right,multiplier,exercise_style,settlement_type,bid,ask,underlying_price,qty,avg_price
1700000000500000000,BTC-270108-50000-C,BTCUSDT,50000,1800000000000000000,call,1.0,european,cash,2055,2080,50131.1,1.0,2067.5
```

### Option trades file (`--options-trades`)

CSV/JSON/JSONL rows: `ts_ns,symbol,price,quantity,side` (`side` = `buy`/`sell`,
case-insensitive; JSON accepts `{"trades":[...]}` / `{"rows":[...]}` / array).
Trades are netted into positions using contract metadata from `--options-chain`
or `--options`: buys add, sells reduce, weighted-average entry price is kept on
same-side adds, resets on flips, zero net positions are omitted, and trades
after contract expiry fail closed.

### Exercise / assignment

Options mode auto-exercises ITM / expires OTM positions at the settlement
underlying close for both long and short positions:

- cash settlement: `cash_flow = intrinsic * multiplier * qty` (signed qty);
- physical settlement: long call receives underlying/pays strike, long put
  delivers underlying/receives strike; short positions are assigned with
  mirrored signs (`underlying_delivery_qty`, `settlement_cash_flow_usd`);
- per-position output adds `exercise_action` (`expired`, `exercised`,
  `assigned`, `exercised_early`, `assigned_early`), `cash_settled`,
  `settlement_cash_flow_usd`, `underlying_delivery_qty`.

Optional `"exercise": {"early_exercise": true, "vol": 0.2, "steps": 200}` in the
options JSON enables American early-exercise decisions at the settlement
timestamp (intrinsic >= optimal American continuation value; requires `vol` or
quote-implied volatility; European contracts never exercise early).

## Disposable L1 bar cache

- Enabled for `.scid` bar loads unless `--no-cache` or `LEVIATHAN_NO_CACHE=1`.
- Cache directory: `.leviathan-cache` (override `LEVIATHAN_CACHE_DIR`).
- Key: SHA-256 of source path, byte size, mtime ns, slice start/limit and cache
  schema version (`NVCACHE1`).
- Atomic write (`tmp` + rename); corrupt/mismatched cache is a miss and is
  regenerated from `.scid`. Tick execution never uses the cache.

## Data fingerprints

`data_fingerprint.digest` is SHA-256 of a canonical JSON list of per-symbol
metadata (symbol, path, size, mtime, start/end, rows, first/last timestamp).
Raw `.scid` bytes are not re-hashed on every run.
