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
| Clean canonical oracle (`stage2_exact` + closed-qty fix) | 4,073 | 82,944.46 | -17.0555 | -2.3515 | 0.4535 | 0.3472 |

- **Leviathan == clean canonical oracle:** 4,073/4,073 trades identical (including
  the closed-quantity fix), metric dictionary identical; equity max abs diff
  `1.46e-11` (only normalized-parquet round-trip).
- **Nautilus v2 bridge differs** from both on this real strategy.
- Canonical decision (selected 2026-12-27): **clean Stage 2 semantics** =
  legacy state machine + trade `quantity` records the **actually closed**
  quantity (partial close) + clean bracket/partial-close accounting; Nautilus v2
  bridge is not treated as a bug-for-bug oracle. It must be repaired to the clean
  contract or removed from the cutover acceptance oracle.

## First divergence

First difference at trade index **69** (bar ts `1797209110000000000`,
2026-12-14 03:11:50 UTC):

- Nautilus v2: LONG qty 2, entry 26724.75, exit 26743.12, `pnl_usd = 69.72`
- Clean/Leviathan: closed partial LONG qty 1 at 26743.12, `pnl_usd = 34.86`,
  then the remaining 1 contract at 26734.13 (`pnl_usd = 16.88`).
- The clean quantity fix is locked by `tests/golden/partial_close_qty/`.

Triggering sequence: a bracket stop closes a position on the same bar where a
stale pending exit order and a new entry order overlap; both orders fill on the
same side and the position grows to qty 2. NautilusTrader's execution engine
fills/cancels overlapping bracket/exit orders and aggregates position closes
differently from the legacy Stage 2 state machine (`stage2_exact` /
legacy `stage2-rs` / Leviathan).

## Implication for cutover

- Leviathan satisfies the **clean canonical Stage 2 contract** and golden
  fixtures; the closed-quantity/partial-close fix is implemented and tested.
- Strict zero-difference against the current Nautilus v2 bridge is no longer
  the cutover oracle criterion for this edge case; the bridge must either be
  repaired to match the clean contract (candidate path) or be retired in favor
  of Leviathan after dual-run validation against the clean oracle.
- No engine behavior beyond the documented clean contract was changed to hide
  the difference.

## Extended real dual-run matrix (2026-12-27, Leviathan v0.2.0)

All runs compare `leviathan run` via the desk adapter against the clean
canonical oracle (`stage2_exact` with the closed-quantity fix), using real cached
MNQ 5s feature bars, bar mode, latency 2 ms, slippage 1 tick, fees 0.94 USD/side,
stop 16 / target 32 ticks, fixed 1 contract, 100k USD init cash:

| Strategy | Data | Bars | Trades (both) | Trade-by-trade | Max equity abs diff |
|---|---|---:|---:|---|---:|
| `2026-12-26-mnq5s-pure-bar-momentum` (`wick_frac=0.55,min_range=0.5,min_volume=80,min_trades=5,max_spread=2`) | MNQH27-CME 5s | 304,024 | 4,073 | exact | 1.46e-11 |
| `2026-12-26-mnq5s-pure-bar-reversal` (`wick_frac=0.55,min_range=0.5,min_volume=80,max_spread=2`) | MNQH27-CME 5s | 304,024 | 5,454 | exact | 1.46e-11 |
| `2026-12-26-mnq5s-pure-bar-momentum` (same params) | MNQZ26-CME 5s | 1,177,834 | 61,673 | exact | 1.46e-11 |

All three runs have identical trade lists, metrics and ending equity (the only
equity difference is normalized-parquet round-trip ~1.5e-11). The removed
Nautilus v2 bridge diverged on the first case at trade #69; the clean canonical
oracle and Leviathan agree across all three real slices.

## Wide dual-run: all 41 desk strategy cards (2026-12-27)

Full artifact: `docs/WIDE_DUAL_RUN_2026-12-27.json`.

- Data: real cached **MNQH27-CME 5s** bars (`304,024` rows, SHA-256
  `8f5a538ff26203c01532de265962034ca06372ac096bd10a87dd17ef9f8f7577`).
- Oracle: clean canonical Stage 2 (`stage2_exact` + closed-quantity fix).
- Engine: Leviathan v0.2.0 `leviathan run` through the desk adapter.
- Config: card rules/params (existing Stage 2 params where present, otherwise
  first card grid values), card stop/target risk, fixed contracts from card
  sizing, fee 0.94 USD/side, latency 2 ms, slippage 1 tick, init cash 100k.
- **Result: 41/41 cards exact trade-by-trade, 0 errors, 0 mismatches;
  78,023/78,023 total trades; max equity abs diff `1.46e-11`** (normalized
  Parquet round-trip only).
