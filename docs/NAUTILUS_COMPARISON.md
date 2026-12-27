# Leviathan vs Nautilus (official Python v2) — real strategy comparison

Date: 2026-12-27.

## Setup

- Strategy: `2026-12-26-mnq5s-bollinger-mean-reversion` (MNQ 5s Bollinger band
  + RSI mean reversion; stop 20 ticks / target 40 ticks, fixed 1 contract,
  fee 0.94 USD/side, slippage 2 ticks, latency 2 ms, init cash 100k USD).
- Data: real cached MNQH27-CME 5s feature bars
  (`data/cache/l1_bars/MNQ/5s/MNQH27-CME_d9c6c198eeaf3bbf6e51224e.parquet`).
- Leviathan side: `libleviathan_bridge.so` from this repo (`stage2_rust.py`
  C ABI, v0.3.0+performance optimizations).
- Nautilus side: official unmodified Python **`nautilus_trader==2.0.0rc12`**
  BacktestEngine with the matching `VanillaStage2` strategy/fill/fee/latency
  models from `orderflow-backtest/tools/compare_vanilla_nautilus.py`.
- Signals are generated identically on both sides from the same real bars/rules.

## Results

| Slice | Engine | Trades | Equity end | Runtime | Exact? |
|---|---:|---:|---:|---:|---|
| 20,000 bars | Leviathan bridge | 137 | 103,268.60 | **0.013 s** | trades exact, equity exact (max diff 0) |
| 20,000 bars | Nautilus Python 2.0.0rc12 | 137 | 103,268.60 | 0.658 s | reference (~50× slower) |
| **304,024 bars (full)** | **Leviathan bridge** | **4,843** | **84,595.94** | **0.162 s** | **trades exact, equity exact (max diff 0)** |
| **304,024 bars (full)** | **Nautilus Python 2.0.0rc12** | **4,843** | **84,595.94** | **4.424 s** | reference (~27× slower; 40,795 events) |

- Full sample: entries long=3,016 / short=3,160; both engines agree on all
  4,843 trades, every field, and the full equity curve bit-for-bit (max abs
  diff `0.0`).
- Runtime is engine runtime after signals/data are prepared; Python Nautilus
  additionally carries Python strategy callback overhead while Leviathan is a
  native Rust C-ABI bridge.
- On the earlier pure-bar momentum strategy, the removed old Nautilus v2 Rust
  bridge diverged on a stale-exit/bracket overlap edge case (3,826 vs clean
  4,073 trades); this Bollinger strategy exercises no such divergence and
  vanilla Nautilus agrees with Leviathan exactly.
- Leviathan standalone 4M-bar bar benchmark (same host): ~0.25 s portable /
  ~0.23 s native, bit-exact hashes unchanged (see `docs/BENCHMARKS.md`).

## Reproduce

```bash
cd /home/alperen/orderflow-backtest
/home/alperen/.venvs/nautilus-v2/bin/python tools/compare_vanilla_nautilus.py \
  --parquet data/cache/l1_bars/MNQ/5s/MNQH27-CME_d9c6c198eeaf3bbf6e51224e.parquet \
  --strategy strategies/2026-12-26-mnq5s-bollinger-mean-reversion/strategy.yaml \
  --bars 304024 --out /tmp/lev_vs_nautilus_full.json
```

Note: the comparison script lives in the desk repo (`orderflow-backtest`) and
loads Leviathan's `libleviathan_bridge.so` through `stage2_rust.py`; Nautilus is
the official Python package in the separate `~/.venvs/nautilus-v2` environment.
