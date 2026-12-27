# Metrics & Validation

## Trade and equity statistics

All formulas follow the existing Stage 2 metric contract; undefined statistics
are `null` and Gate checks treat `null` as FAIL (no clipping/capping).

- **Daily returns**: from CME trading-day-end normalized equity values
  (`base=1.0`), `r_i = eq_day_i / prev - 1`.
- **net_sharpe**: mean(r) / std_ddof1(r) * sqrt(252); NaN with zero mean -> 0.0;
  zero volatility with non-zero mean -> undefined (`null`).
- **sharpe_daily_raw**: mean(r) / std_ddof1(r), no annualization.
- **sortino**: mean(r) * 252 / (sqrt(mean(min(r,0)^2)) * sqrt(252)); zero
  downside -> 0 if mean 0 else `null`.
- **calmar**: annualized return from compounded daily returns
  `end^(252/n)-1` / abs(max daily-return drawdown); undefined if no drawdown
  and non-zero mean.
- **max_drawdown_pct / max_drawdown_duration_bars**: bar-level equity path;
  duration is the longest run of bars below the running peak plus one (peak bar).
- **trade stats**: trades, win rate (pnl > 0 / n), profit factor (gross win /
  abs(gross loss); 0 when both zero, `null` if only wins), average/expectancy,
  avg win/loss, gross win/loss, net trade PnL, top trade PnL fraction (only when
  net > 0).
- **period concentration**: months when the sample spans >= 60 trading days,
  else trading days; `positive_periods`, `top_period_pnl_frac` only when total
  return > 0.
- **trades_per_month**: trades / (n_days / 21).
- **OOS**: cut at the first bar of the OOS trading day (`oos_fraction` clamped
  to [0.05, 0.5], default 0.30); `oos_sharpe`/`oos_pnl_pct` computed on the OOS
  segment from the last in-sample equity. `full_sample: true` sets OOS fields
  equal to full-sample metrics.
- **monthly_returns**: last day-end equity per calendar month -> percent return.
- **drawdown_episodes**: start/end peak/trough indices, depth %, duration bars.

Equity passed to metrics is normalized by `total_init = init_cash * n_symbols`.

## Gate A / Gate B

Thresholds are optional fields under `validation.gate_a` / `validation.gate_b`:
`min_trades`, `min_net_sharpe`, `min_profit_factor`, `max_drawdown_pct`,
`min_net_return_pct`, `min_win_rate`, `min_oos_sharpe`, `min_calmar`,
`max_top_trade_frac`, `min_dsr`, `max_pbo`.

Each configured check records `{name, value, threshold, op, passed, reason}`.
`status` is `PASS` iff no check failed; reasons list all failures. A `null`
metric fails. Overall `verdict = PASS` iff Gate A and Gate B both pass.

## Walk-forward

`validation.walk_forward = {windows, anchored, min_train_frac, param_grid?}`:

- Splits CME trading days: `min_train = ceil(n_days * min_train_frac clamp
  [0.05,0.95])`; remaining days split into `windows` contiguous test folds.
- Rolling folds keep the preceding `min_train` window; anchored folds always
  start at day 0.
- Without `param_grid`, each fold re-runs the engine on train and test bar
  slices with fixed strategy params (`selection_source = "fixed_params"`).
  With `param_grid` (map param -> value list, <=5000 combos), each fold selects
  the config maximizing `validation.objective` on the train slice (supported:
  `net_sharpe`, `net_return_pct`, `profit_factor`, `calmar`, `expectancy_usd`,
  `win_rate`; `max_drawdown_pct` is minimized), runs it on the test slice, and
  reports `selected_params` per fold (`selection_source = "train_fold_grid"`).
- Combined OOS metrics chain test-fold normalized equity curves and aggregate
  test trade PnLs.
- Folds run in parallel with `--threads N`; output order is deterministic.

## Stress

`validation.stress = {fee_multiplier, slippage_multiplier}`: re-runs the engine
with `fee_multiplier` and `slippage_ticks = round(base_slippage *
slippage_multiplier)`. Reports stressed metrics and Gate B evaluation; `pass`
is true when stressed net trade PnL > 0 and stressed net Sharpe >= 0.

## Monte Carlo

`validation.mc = {paths, block_days, seed}`: circular block bootstrap over
daily returns using a deterministic SplitMix64 PRNG. Reports mean, p05, p50,
p95 total return %, mean/p05/p95 Sharpe, mean/p95 max drawdown %, and
probability of negative return.

## DSR (Deflated Sharpe Ratio)

`validation.dsr = {n_trials, sr_variance}` (or computed when Gate B sets
`min_dsr` with defaults `n_trials=1`): Bailey/Lopez de Prado DSR from the daily
return series, matched to the desk `validate.py` oracle: `SR = mean/std(ddof=1)`,
sample skewness `m3/m2^1.5`, raw kurtosis `m4/m2^2`, expected maximum Sharpe
threshold from `n_trials` / `sr_variance` (Euler-Mascheroni + Acklam inverse
normal), and variance term `1 - skew*SR + (kurtosis-1)/4*SR^2`. Zero
volatility or < 3 observations => `null`. Golden test:
`tests/golden/validation_stats.json`.

## PBO / CSCV

`leviathan run --pbo-matrix matrix.json` (or automatically from
`validation.walk_forward.param_grid` when `--pbo-matrix` is omitted: every grid
config is run over the full sample and its daily returns form the T x N matrix;
`pbo.source = "walk_forward_param_grid"`) with
`validation.pbo = {max_combos, seed}`: matrix is T observations x N strategies
(rows equal length, finite). CSCV splits T into S even blocks (prefer 8; largest
even <= min(8, T)), enumerates/samples up to `max_combos` balanced in-sample
block sets (S/2 blocks), selects best IS strategy by total return, ranks its
OOS total return among strategies; `pbo = fraction(rank/N <= 0.5)`. Reports
`pbo`, `n_strategies`, `n_observations`, `n_blocks`, `n_combinations`,
`max_combos`. Without `--pbo-matrix` and without a non-empty `walk_forward.param_grid`,
`pbo` is `null` and a Gate B `max_pbo` check fails.

## Timings

`timings_ms` contains `load_ms`, `features_ms`, `simulate_ms`, `metrics_ms`,
`total_ms` (plus stress simulate time inside `stress.simulate_ms`).
