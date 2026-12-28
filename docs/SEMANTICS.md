# Semantics (frozen Stage 2 contract) — v1

This document is the single source of truth for execution behavior. The
single-symbol bar engine is bit-exact with the Stage 2 oracle (`stage2_exact.py`
/ legacy `stage2-rs` / Nautilus v2 single-symbol contract) for all golden
fixtures in `tests/golden/`.

## 1. Numbers and rounding

- Prices are rounded to instrument `price_precision` using the Stage 2 bar
  rounding algorithm (`round_bar_value`: nearest, ties-to-even at scale, with
  Python scalar round fix-up on decimal ties).
- Market/stop fill prices: `py_round(price, precision)` matching CPython
  `round(float, ndigits)` (shortest decimal round-half-even).
- Fees/PnL booked to cents via `py_round(value + 0.0, 2)`.
- Bracket levels anchored to the actual fill price and snapped with tick
  rounding (`round_ties_even` to tick, then `py_round` to precision).
- `Money(i64)` (cents), `Px(i64)` (scaled price) helpers exist for fixed-point
  consumers; the engine's arithmetic and rounding follow the oracle's exact
  `f64` operation order to preserve bit-exact parity.
- Slice/bar values are validated: positive finite OHLC, `high >= max(open,close)`,
  `low <= min(open,close)`, strictly increasing timestamps. `.scid` loader
  repairs invalid/non-positive open from previous close and expands high/low to
  include open/close (matching the Stage 2 data contract).

## 2. Bar execution

1. Each bar is processed as `open → high → low → close` for delivered bracket
   evaluation (**high-first**).
2. Orders/signals are evaluated at bar close after the OHLC phases:
   - flat and no pending entry:
     - `long_entry && !short_entry` -> market BUY entry, qty from sizing;
     - `short_entry && !long_entry` -> market SELL entry;
     - if both signals fire they cancel (no entry).
   - position open and no pending exit:
     - long: `long_exit`; short: `short_exit` -> market exit for full position;
     - if a bracket exists, a cancel event is queued at `ts + latency_ns`.
3. Event timing: every order/event carries `ready_ts = bar_ts + latency_ns` and
   a monotonically increasing sequence; settlement selects the smallest
   `(ready_ts, seq)` with `ready_ts <= bar_ts`. Thus `latency_ms == 0` fills at
   the same bar close, `latency_ms > 0` fills at the close of the first eligible
   bar.
4. Market fill price: `book_close ± slippage_ticks * tick_size` (buy +, sell −),
   rounded to precision. `book_close` is the latest rounded bar close.
5. Order fill fee: `fee_per_side_usd * fee_multiplier * qty`, cents-rounded.
6. Entry opens/extends position; same-direction adds average entry price and
   accumulate fee; opposite side closes `min(qty, pos.qty)` and flips remainder
   if any. Closing full position resets pending flags/entry ids/child
   bracket/bracket/open info.
7. Bracket creation: after an entry fill, target/stop levels are derived from
   the actual fill price (`fill ± ticks*tick_size`) and sent with
   `ready_ts = fill_ts + latency_ns`. Bracket qty is the entry order qty;
   same-side adds average into the position. Partial closes record a trade with
   the **actually closed quantity `q`** (entry fee allocated by `q/pos.qty`),
   not the pre-close position quantity. Stale pending orders remain in the
   pending-order queue until filled/cancelled under the legacy Stage 2 state
   machine (clean canonical semantics v1.1).
8. Bracket delivery:
   - at delivery, if the stop is already through the market at book close
     (long `close <= stop`, short `close >= stop`) the stop is rejected and
     removed; the target remains;
   - if the target is already crossed at delivery, it fills at `py_round(close,
     precision)` with no slippage and a cents-rounded fee.
9. Bracket trigger order on delivered bars (ticks):
   - long checks target before stop; short checks stop before target;
   - target fill: trigger price, no slippage;
   - stop fill: trigger price ± `slippage_ticks` (long −, short +), rounded;
   - evaluation walks open/high/low/close with last-price progression, using
     the previous bar's raw close as the first reference.
10. Bar-end equity is recorded **after** `on_bar` signal handling and **before**
    bar-end settlements.
11. End-of-data: any open position produces a synthetic trade at last close ∓
    slippage with `exit_reason = end_of_data` and commission
    `2 * fee_base * fee_multiplier * qty`; the bar equity series is not mutated
    by this synthetic close.
12. Non-finite equity values are replaced by the previous finite equity value.

## 3. Sizing

- `fixed_contracts`: fixed `contracts` (min 1).
- `risk_pct`: at each entry,
  `per_contract = stop_ticks * tick_value`;
  `sleeve = shared_equity / n_symbols`;
  `risk_usd = sleeve * risk_per_trade_pct / 100`;
  `qty = floor(risk_usd / per_contract)`, clamped to `[1, max_contracts]`.
  If `stop_ticks` is absent/<=0 or `risk_usd<=0`, falls back to fixed contracts.
- `risk_per_trade_pct` is in **percent** (0.2 = 0.2% of sleeve), matching the
  legacy Stage 2 `risk_per_trade_pct`.

## 4. Multi-symbol

- Symbols share one account/equity; initial total capital is
  `init_cash * n_symbols`.
- Timestamps must align on the common calendar; the pipeline intersects symbol
  timestamp sets and fails closed on empty intersection or invalid/duplicate
  timestamps.
- Within a bar timestamp group, symbols are processed in spec order; bracket and
  order settlements use global `(ready_ts, seq)` ordering. Equity is recorded
  once per bar group after the symbol loop finishes (legacy per-symbol loop
  effect preserved in `engine.rs` for exact legacy Rust-bridge multi-symbol
  behavior).

## 5. Tick execution

- Input: bucket-aligned bars/signals plus the real `.scid` record stream.
- A tick is valid when `low > 0`, `high > low`, `spread = round((high-low)/tick)
  >= 1`, with `mid = (low+high)/2`.
- Ticks are assigned to `bucket = ts_ns.div_euclid(timeframe_ns)*timeframe_ns`.
  When the bucket changes, all bars with `bar_ts < bucket` receive their close
  signal evaluation (equity snapshot before signal enqueue; close timestamp
  `bar_ts + timeframe_ns`).
- Pending market orders become active on the first tick with `ts_ns >=
  ready_ts`; entry fills at `mid ± slippage_ticks*tick`, exits at `mid ∓
  slippage_ticks*tick`.
- Bracket activation occurs on the first tick with `ts_ns >= bracket ready_ts`;
  a stop already crossed at activation is rejected. Delivered brackets trigger
  target (target price, no slippage) or stop (triggering tick mid ± slippage)
  with long target-before-stop and short stop-before-target order.
- Open position at end of stream is synthetically closed at last mid ± slippage
  with `end_of_data`.

## 6. L2 / options

- `.depth` replay applies real commands (`clear/add bid/ask/modify/delete`) to a
  `BTreeMap` book; invalid command/price/non-monotonic timestamp fails closed.
- Features computed from the book: BBO, mid, microprice, spread, spread ticks,
  top-N imbalance/OBI, OFI, bid/ask quantities; aligned to bar buckets.
- Depth-VWAP market execution primitive fills across real book levels (no
  synthetic liquidity); unfilled remainder is reported, not invented.
- Options: contract validation, intrinsic/cash settlement value, Black-Scholes
  European price/Greeks (Abe-Stegun erf approximation), position expiry PnL,
  exercise/assignment engine (`settle_exercise`, `settle_positions`,
  `early_exercise_optimal`), chain/trade file adapters (`--options-chain`,
  `--options-trades`).
- No synthetic depth, option chain or option Greeks are ever generated by the
  data layer.

## 7. L2 execution wiring (v0.1+)

- `execution.mode=l2` replays real `.depth` records into per-bar feature
  columns and a top-10 `L2BarSnapshot` per bar.
- Market entry/exit fills use the snapshot's depth-VWAP for the order quantity
  if the snapshot has enough displayed depth. If depth is insufficient/empty:
  - `--liquidity-consumption`: order is rejected (entry/exit pending state is
    cleared) and no synthetic liquidity is assumed;
  - default: falls back to bar close ± slippage.
- `--queue-position` applies a conservative snapshot-level liquidity gate to
  bracket target exits: the exit side must show `qty` at target price or better
  in the bar snapshot; otherwise the target trigger is skipped for that bar.
- Default bracket stop/target trigger ordering remains bar OHLC high-first;
  optional chronological intrabar L2 path replay is specified in section 7b
  (`execution.intrabar_l2_replay`).

## 7b. L2 intrabar bracket replay (`execution.intrabar_l2_replay`)

- When enabled in `execution.mode=l2`, `.depth` replay preserves chronological
  book snapshots inside each bar (all distinct snapshot timestamps in the bar
  bucket). The engine's per-bar top-10 snapshot is still used for depth-VWAP
  market fills; the intrabar path is used for delivered bracket evaluation.
- For bars with a non-empty intrabar path, the OHLC high-first trigger is
  replaced by chronological snapshot evaluation:
  - long: target triggers when best bid >= target; stop triggers when best bid
    <= stop (target checked before stop on the same snapshot);
  - short: stop triggers when best ask >= stop; target triggers when best ask
    <= target (stop checked before target on the same snapshot);
  - target fills at the target price with no slippage (and obeys the
    `--queue-position` snapshot liquidity gate when enabled);
  - stop fills at the snapshot's real depth-VWAP for the exit side when the
    displayed depth fills the full quantity, otherwise at stop ± slippage
    ticks rounded to instrument precision;
  - bars with no intrabar snapshots fall back to the bar OHLC high-first rule.
- Default `false` keeps existing bar-OHLC behavior bit-exact.

## 7c. Financing / borrow / margin accounting (`spec.accounting`)

- All zero/None defaults leave engine outputs bit-exact. `accounting` fields:
  `financing_annual_rate`, `short_borrow_rate`, `initial_margin_pct`,
  `maintenance_margin_pct` (annual decimal rates; margin fractions in `(0,1)`).
- Financing/borrow accrues at each bar end for the elapsed time since the
  previous bar on open position notional (`|qty| * last_close * multiplier`):
  long notional × financing rate × dt_years + short notional × borrow rate ×
  dt_years, deducted from cash (365.25-day year).
- `initial_margin_pct`: a new entry is skipped if current equity is below
  `(existing gross notional + proposed entry notional) * initial_margin_pct`.
- `maintenance_margin_pct`: when equity <= gross notional * maintenance pct,
  all positions are liquidated at the bar close ± slippage with exit fees,
  recorded as trade exit reason `margin_call`; trading is halted afterwards.
- Margin accounting affects equity and trades only when configured; bridge/Stage
  2 callers without `accounting` see unchanged outputs.

## 8. Options quote replay

- Options JSON may include `quotes` (`ts_ns, symbol, bid, ask`,
  optional `underlying_price`) and `pricing` (`rate`, `dividend_yield`,
  `use_american`). Quotes after expiry are ignored; missing/non-positive or
  crossed quotes fail closed.
- For each position, matched real quotes are replayed to the last quote <=
  expiry; mid-PnL = `(last_mid - avg_price) * multiplier * qty`. If an
  underlying price is available (quote field or real underlying bar close at
  that timestamp), implied volatility is solved from the mid price and
  model price/Greeks are reported (Black-Scholes, Black-76 when
  `futures_style`, American CRR price when `use_american`/American contract).
- Settlement fields continue to use the last real underlying close.
- Exercise/assignment ordering is deterministic per position: OTM expires;
  ITM long/short becomes exercised/assigned (cash flow `intrinsic*multiplier*
  qty`, or physical `underlying_delivery_qty` with strike cash flow); optional
  American early-exercise policy exercises when intrinsic >= continuation value
  at the settlement timestamp.
