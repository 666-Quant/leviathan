# Dual-run report: Leviathan vs Nautilus v2 (real strategy)

Date: 2026-12-27

## Setup

- Strategy: `2026-12-26-mnq5s-pure-bar-momentum`
  (`orderflow-backtest/strategies/2026-12-26-mnq5s-pure-bar-momentum/strategy.yaml`)
- Params: `wick_frac=0.55`, `min_range=0.5`, `min_volume=80`, `min_trades=5`,
  `max_spread=2`
- Data: real cached L1 feature bars
  `data/cache/l1_bars/MNQ/5s/MNQH27-CME_d9c6c198eeaf3bbf6e51224e.parquet`
  (304,024 bars, MNQ 5s, MNQH27-CME)
- Execution: bar mode, latency 2 ms, slippage 1 tick, fees 0.94 USD/side,
  stop 16 ticks, target 32 ticks, fixed 1 contract, init cash 100,000 USD,
  full sample.
- Signals: identical Python-evaluated masks (`long_entry=21330`,
  `long_exit=149833`, `short_entry=21630`, `short_exit=147932`); Leviathan
  internal signal counts match exactly.

## Result: difference found

| Engine | Trades | Equity end | Net return % | Net Sharpe | Profit factor | Win rate |
|---|---:|---:|---:|---:|---:|---:|
| Nautilus v2 bridge (`crates/nautilus-bridge`) | 3,826 | 82,758.86 | -17.2411 | -2.3521 | 0.4964 | 0.3492 |
| Leviathan (`leviathan run`) | 4,073 | 82,944.46 | -17.0555 | -2.3515 | 0.4535 | 0.3472 |
| Legacy `stage2_exact.py` | 4,073 | 82,944.46 | -17.0555 | -2.3515 | 0.4535 | 0.3472 |

- **Leviathan == `stage2_exact.py`:** 4,073/4,073 trades identical (all legacy
  fields), metric dictionary identical; equity max abs diff `1.46e-11` (only
  normalized-parquet round-trip) — trades and metrics match the legacy oracle.
- **Nautilus v2 bridge differs** from both on this real strategy.

## First divergence

First difference at trade index **69** (bar ts `1797209110000000000`,
2026-12-14 03:11:50 UTC):

- Nautilus v2: LONG qty 2, entry 26724.75, exit 26743.12, `pnl_usd = 69.72`
- Legacy/Leviathan: LONG qty 2, entry 26724.75, exit 26743.12, `pnl_usd = 34.86`
- Legacy/Leviathan then records a second trade for the remaining 1 contract at
  26734.13 (`pnl_usd = 16.88`); Nautilus aggregates the position close and
  reports one trade with full-position PnL.

Triggering sequence: a bracket stop closes a position on the same bar where a
stale pending exit order and a new entry order overlap; both orders fill on the
same side and the position grows to qty 2. NautilusTrader's execution engine
fills/cancels overlapping bracket/exit orders and aggregates position closes
differently from the legacy Stage 2 state machine (`stage2_exact` /
legacy `stage2-rs` / Leviathan).

## Implication for cutover

- Leviathan currently satisfies its documented parity contract against the
  legacy Stage 2 oracle (`stage2_exact.py`) and synthetic golden fixtures.
- Strict zero-difference dual-run against the **production Nautilus v2 bridge**
  fails on this real strategy until either:
  1. the desk decides legacy `stage2_exact` semantics are canonical and fixes the
     Nautilus v2 bridge/strategy to match, or
  2. Leviathan replicates NautilusTrader's overlapping-order/position-close
     semantics (and golden tests are extended with this scenario).
- A desk-side decision is required; no engine change was made to hide the
  difference.
