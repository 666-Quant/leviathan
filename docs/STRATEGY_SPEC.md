# Strategy Spec & Rule DSL

## Feature registry

Base columns (always available from bars): `open`, `high`, `low`, `close`,
`volume`, `buy_vol`, `sell_vol`, `num_trades`, `trade_count`, `mid`, `vwap`,
`microprice`, `microprice_dev`, `spread_ticks`, `delta_norm`, `trade_imbalance`,
`cvd`, `bar_index`.

L2/full-feature columns are read directly from Parquet extra columns when
present: `obi`, `depth_imbalance`, `ofi`, `mid`, `microprice`,
`spread_ticks`, `microprice_dev`, plus CLI L2 replay columns `l2_bid`, `l2_ask`,
`l2_mid`, `l2_spread`, `l2_bid_qty`, `l2_ask_qty`.

Derived features (computed causally in one pass, matching
`python/shared/features.py` formulas): `session_vwap`, `cum_delta_norm`,
`prior_day_high`, `prior_day_low`, `prior_day_close`, `session_open`,
`prev_high_20`, `prev_low_20`, `sma_20`, `atr_14`, `rel_volume_20`,
`rth_minute`, `or_high_30m`, `or_low_30m`, `ema_9`, `ema_21`, `rsi_14`,
`bb_std_20`, `bb_width_20`, `macd_hist`, `rth_open`, `on_high`, `on_low`,
`rth_gap_pts`.

- CME trading day grouping uses `America/Chicago` with 17:00 roll and US DST
  rules.
- Day/time windows use local Chicago minutes: opening range 08:30–08:59
  (`510..540`), RTH start 08:30, RTH end 14:59, overnight `>= 17:00` or `< 08:30`.
- Missing/NaN feature values propagate like NumPy; final rule evaluation converts
  NaN to false (0).

## Rule DSL

Supported syntax (Python-compatible precedence):

- literals (numbers, `True`/`False`), identifiers (feature columns or `params`)
- arithmetic: `+ - * / // % **`, unary `+ - ~`
- comparisons: `< <= > >= == !=`, chained (`a < b < c` -> `(a<b) and (b<c)`),
  NaN comparisons are false
- boolean: `and or not`, bitwise `& | ^`
- ternary: `value if cond else other`
- parentheses, positional function calls

Whitelisted functions:

| Function | Arity | Behavior |
|---|---|---|
| `abs`, `sqrt`, `log`, `sign`, `nan_to_num` | 1 | elementwise; `nan_to_num` maps NaN->0, ±inf -> f64 max/min |
| `round(x[, ndigits])` | 1–2 | elementwise round-ties-even |
| `min(a, b, ...)`, `max(a, b, ...)` | >=2 | elementwise |
| `clip(x, lo, hi)` | 3 | elementwise |
| `where(cond, a, b)` | 3 | elementwise select |
| `sma(x, n)`, `rolling_mean(x, n)` | 2 | rolling mean (NaN before window full) |
| `ema(x, n)` | 2 | recursive EMA seeded at first value |
| `rolling_std`, `rolling_min`, `rolling_max` | 2 | rolling window stats |
| `shift(x, n)`, `diff(x, n)` | 2 | lag / difference |
| `zscore(x, n)` | 2 | rolling z-score |
| `rsi(x, n)` | 2 | Wilder-style rolling RSI |
| `cross_above(a, b)`, `cross_below(a, b)` | 2 | boolean 0/1 series |

Compilation: tokenizer -> recursive-descent parser -> AST -> stack bytecode
(`Instr` enum in `leviathan-strategy::rules`). Evaluation resolves columns as
borrowed slices and treats constants/params as scalars; intermediate results are
owned `Vec<f64>`. Final masks are 0/1 bytes packed into `BitSet`s by the CLI.

Unknown identifiers, unsupported functions, malformed expressions and empty
expressions fail closed at compile/eval time with exit code 3.

## Risk resolution

- `risk.stop_ticks`, `risk.target_ticks`, `risk.rr` may be numbers or parameter
  names (params may be numbers/bools/strings; strings parse as numbers if not a
  param).
- If `target_ticks` is absent and `rr` is present: requires positive
  `stop_ticks`; `target_ticks = rr * stop_ticks`; `rr` must be > 0.
- `risk.sizing.mode`: `fixed_contracts` (default) or `risk_pct` (see
  `SEMANTICS.md`).

## Examples

MES bench parity rules (MESZ24 20k oracle test):

```json
{
  "long_entry": "close > shift(close, 1) and bar_index % 17 == 0",
  "short_entry": "close < shift(close, 1) and bar_index % 23 == 0",
  "long_exit": "bar_index % 97 == 0 and close < shift(close, 1)",
  "short_exit": "bar_index % 101 == 0 and close > shift(close, 1)"
}
```

L2 example:

```json
{
  "features": ["obi", "depth_imbalance", "ofi"],
  "rules": {
    "long_entry": "obi > 0.2 and spread_ticks <= 2",
    "short_entry": "obi < -0.2 and spread_ticks <= 2",
    "long_exit": "obi < 0",
    "short_exit": "obi > 0"
  }
}
```

## Walk-forward parameter grid

`validation.walk_forward.param_grid` is an optional object mapping param names
to arrays of candidate values (numbers, bools or numeric strings). Example:

```json
{"windows": 4, "anchored": false, "min_train_frac": 0.5,
 "param_grid": {"thr": [0.3, 0.5, 0.7], "stop_ticks": [10, 20]}}
```

Each combination overrides `spec.params`, re-evaluates the rule bytecode on the
cached feature tables (features are params-independent), and is scored on the
train slice with `validation.objective`; the selected combination is tested on
the fold test slice. Expanded grid is capped at 5000 configs.

## Accounting and L2 intrabar replay

Optional top-level `accounting` object (all defaults off):

```json
{
  "accounting": {
    "financing_annual_rate": 0.05,
    "short_borrow_rate": 0.02,
    "initial_margin_pct": 0.15,
    "maintenance_margin_pct": 0.10
  }
}
```

`execution.intrabar_l2_replay` (default `false`) switches delivered bracket
evaluation in `mode=l2` to chronological in-bar depth snapshots with real
depth-VWAP stop fills; bars without snapshots fall back to OHLC high-first.
`accounting` and `intrabar_l2_replay` leave default runs bit-identical.

## Determinism

Same spec + same data + same Leviathan version yields bit-identical `trades` and
raw equity (captured by `equity_sha256` in `result.json`).
