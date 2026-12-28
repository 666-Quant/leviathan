# CLI Reference

Binary: `leviathan` (`leviathan --help`, `leviathan --version`).

## Commands

### `leviathan run`

```bash
leviathan run --spec strategy.json --data data.scid [--out out/] [flags]
```

Flags:

| Flag | Meaning |
|---|---|
| `--spec <path>` | strategy spec JSON (required) |
| `--data <path>` | `.scid` or `.parquet`; repeat once per symbol for multi-symbol specs (required) |
| `--out <dir>` | write `result.json`, `equity.parquet`, `trades.parquet`, `log.txt` |
| `--depth <path>` | real `.depth` file required for `execution.mode=l2` |
| `--options <path>` | options positions/config JSON for `execution.mode=options` (positions optional when chain/trades supply them); `quotes` + `pricing` enable real quote replay / IV / Greeks; optional `exercise` enables early-exercise policy |
| `--options-chain <path>` | real option chain CSV/JSON/JSONL (contract metadata + bid/ask quotes, optional `qty`/`avg_price` positions) |
| `--options-trades <path>` | real option trades CSV/JSON/JSONL to net positions against chain/options contract metadata |
| `--pbo-matrix <path>` | JSON 2D returns matrix or `{"returns": [[...], ...]}` for PBO/CSCV |
| `--price-multiplier <f64>` | L2 raw price multiplier (default 1.0) |
| `--queue-position` | L2 snapshot-level liquidity gate on bracket target exits |
| `--liquidity-consumption` | L2 market orders require full displayed depth (reject otherwise) |
| `--no-cache` | disable disposable L1 bar cache |
| `--threads <n>` | Rayon threads for independent walk-forward folds (default 1) |
| `--fail-fast` | skip validation extras after a failed gate and exit 2 |
| `--quiet` | suppress stdout/progress |
| `--json-log` | progress log lines as JSON on stderr |
| `--dry-run` | parse/validate inputs, build signals, no simulation |
| `--start <row>` / `--limit <n>` | override data slice (also works for `.scid`; parquet is sliced in memory) |

Without `--out`, prints the full result JSON to stdout (unless `--quiet`).

### `leviathan validate`

Same arguments and behavior as `run`; sets `validate_mode: true` in
`result.json`. Intended for full validation runs (walk-forward, stress, MC,
DSR/PBO, Gate A/B). Exit code 2 when Gate A or Gate B fails.

### `leviathan bench`

```bash
leviathan bench --scid /path/MESZ24-CME.scid [--bars 4000000] [--start 0] [--json] [--out file.json]
```

- Requires a real `.scid` file (no synthetic data).
- Deterministic signal pattern identical to the reference benchmark
  (`close > prev` & `idx % 17 == 0`, etc.); MES instrument metadata; fixed
  contracts; stop 16 ticks / target 32 ticks; fee 0.94 USD/side; slippage 1 tick;
  latency 2 ms.
- Outputs one JSON line: `bars`, `trades`, `equity_end`, `equity_sha256`
  (bar mode), `timings_ms` (`load`, `signals`, `simulate`, `total`),
  `peak_rss_mb`. `--mode tick` runs the tick engine on the real `.scid` record
  stream over legacy-compatible aggregated bars and reports `ticks`.

### `leviathan stitch`

```bash
leviathan stitch --leg MNQH27-CME.scid --leg MNQZ26-CME.scid \
  --roll-date 2026-09-18 --adjust ratio --roll-ref open \
  --out /tmp/MNQ_continuous.parquet
```

- Loads ordered `.scid` or `.parquet` contract legs, slices each leg by CME
  trading-day labels (`[previous roll date, next roll date)`), back-adjusts
  earlier legs by `ratio` (default), `difference` or `none`, validates
  monotonically increasing timestamps and writes a bar Parquet file.
- Prints a JSON summary (`ok`, `legs`, `bars`, `first_ts`, `last_ts`, `out`,
  `sha256`); `--roll-ref open|close` selects the next-leg reference price.
- `spec.execution.intrabar_l2_replay=true` enables chronological in-bar L2
  bracket replay (see `SEMANTICS.md`); `spec.accounting` configures optional
  financing/borrow/margin accounting.

### `leviathan inspect`

```bash
leviathan inspect --data file.scid --records 5 [--json]
leviathan inspect --data file.depth --records 5
leviathan inspect --data bars.parquet --json
```

Prints header/count/first/last/sample for `.scid`, count + validated sample for
`.depth`, and rows/validation info for `.parquet` (bar schemas validated; other
Parquet outputs report row count and columns).

### `leviathan schema`

```bash
leviathan schema --kind spec
leviathan schema --kind output
leviathan schema --kind trade
leviathan schema --kind option
leviathan schema --kind option-chain
leviathan schema --kind option-trades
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
| `LEVIATHAN_NO_CACHE=1` | disable L1 bar cache |
| `LEVIATHAN_CACHE_DIR` | override cache directory (default `.leviathan-cache`) |
| `LEVIATHAN_REAL_SCID` | path used by optional real-data parity test |
| `LEVIATHAN_REAL_L2_DEPTH` / `LEVIATHAN_REAL_L2_BARS` | optional real Binance L2 `.depth` + bars validation test |
| `LEVIATHAN_REAL_OPTIONS_JSON` / `LEVIATHAN_REAL_OPTIONS_BARS` | optional real Binance options quotes + bars validation test |

## Example output files

```text
out/
├── result.json       # metrics, gates, validation, trades, timings, hashes
├── equity.parquet    # ts_ns, equity, drawdown_pct, position, cash
├── trades.parquet    # trade_id, symbol, side, ts, prices, qty, fees, pnl, reason
└── log.txt
```
