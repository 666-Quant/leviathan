# CLI Reference

Binary: `novate` (`novate --help`, `novate --version`).

## Commands

### `novate run`

```bash
novate run --spec strategy.json --data data.scid [--out out/] [flags]
```

Flags:

| Flag | Meaning |
|---|---|
| `--spec <path>` | strategy spec JSON (required) |
| `--data <path>` | `.scid` or `.parquet`; repeat once per symbol for multi-symbol specs (required) |
| `--out <dir>` | write `result.json`, `equity.parquet`, `trades.parquet`, `log.txt` |
| `--depth <path>` | real `.depth` file required for `execution.mode=l2` |
| `--options <path>` | options positions JSON required for `execution.mode=options` |
| `--pbo-matrix <path>` | JSON 2D returns matrix or `{"returns": [[...], ...]}` for PBO/CSCV |
| `--price-multiplier <f64>` | L2 raw price multiplier (default 1.0) |
| `--queue-position` | L2 queue-position opt-in flag (reserved; see LIMITATIONS) |
| `--liquidity-consumption` | L2 liquidity-consumption opt-in flag (reserved) |
| `--no-cache` | disable disposable L1 bar cache |
| `--threads <n>` | Rayon threads for independent walk-forward folds (default 1) |
| `--fail-fast` | skip validation extras after a failed gate and exit 2 |
| `--quiet` | suppress stdout/progress |
| `--json-log` | progress log lines as JSON on stderr |
| `--dry-run` | parse/validate inputs, build signals, no simulation |
| `--start <row>` / `--limit <n>` | override data slice (also works for `.scid`; parquet is sliced in memory) |

Without `--out`, prints the full result JSON to stdout (unless `--quiet`).

### `novate validate`

Same arguments and behavior as `run`; sets `validate_mode: true` in
`result.json`. Intended for full validation runs (walk-forward, stress, MC,
DSR/PBO, Gate A/B). Exit code 2 when Gate A or Gate B fails.

### `novate bench`

```bash
novate bench --scid /path/MESZ24-CME.scid [--bars 4000000] [--start 0] [--json] [--out file.json]
```

- Requires a real `.scid` file (no synthetic data).
- Deterministic signal pattern identical to the reference benchmark
  (`close > prev` & `idx % 17 == 0`, etc.); MES instrument metadata; fixed
  contracts; stop 16 ticks / target 32 ticks; fee 0.94 USD/side; slippage 1 tick;
  latency 2 ms.
- Outputs one JSON line: `bars`, `trades`, `equity_end`, `equity_sha256`,
  `timings_ms` (`load`, `signals`, `simulate`, `total`), `peak_rss_mb`.

### `novate inspect`

```bash
novate inspect --data file.scid --records 5 [--json]
novate inspect --data file.depth --records 5
novate inspect --data bars.parquet --json
```

Prints header/count/first/last/sample for `.scid`, count + validated sample for
`.depth`, and rows/validation info for `.parquet` (bar schemas validated; other
Parquet outputs report row count and columns).

### `novate schema`

```bash
novate schema --kind spec
novate schema --kind output
novate schema --kind trade
novate schema --kind option
```

## Exit codes

| Code | Meaning |
|---:|---|
| 0 | Success |
| 2 | Gate/verdict FAIL |
| 3 | Spec/data/validation error (fail-closed) |
| 4 | Runtime/I/O error |

## Environment variables

| Variable | Effect |
|---|---|
| `NOVATE_NO_CACHE=1` | disable L1 bar cache |
| `NOVATE_CACHE_DIR` | override cache directory (default `.novate-cache`) |
| `NOVATE_REAL_SCID` | path used by optional real-data parity test |

## Example output files

```text
out/
├── result.json       # metrics, gates, validation, trades, timings, hashes
├── equity.parquet    # ts_ns, equity, drawdown_pct, position, cash
├── trades.parquet    # trade_id, symbol, side, ts, prices, qty, fees, pnl, reason
└── log.txt
```
