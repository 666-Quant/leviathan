# Real-data validation: L2 `.depth` and options quote replay

Date: 2026-12-27. Data was fetched from public Binance market-data endpoints
(no API key) solely for validation; raw market data is **not** committed to this
repository. Derived fixtures/summaries and hashes live under `tests/real_data/`.

## 1. L2 `.depth` validation

### Source and conversion

- Venue/symbol: **Binance SPOT `BTCUSDT`**.
- Depth: `GET https://api.binance.com/api/v3/depth?symbol=BTCUSDT&limit=100`,
  polled live for ~75 s: **216 real 100-level snapshots**
  (`2026-12-27 18:09:31–18:10:46 UTC`).
- Bars: `GET https://api.binance.com/api/v3/klines?symbol=BTCUSDT&interval=1s`
  over the same window: **76 real 1s OHLCV bars**.
- Conversion to Sierra `.depth` binary (64-byte header + 24-byte records):
  each real snapshot becomes `clear(1)` followed by the top-20 real bid/ask
  levels (`add bid(2)` / `add ask(3)`). Price is encoded as `price * 100`
  (`--price-multiplier 0.01`); quantity as `round(size * 1e4)` integer lots
  (u32). No synthetic levels or prices are generated.
- Hashes (SHA-256):
  - raw snapshots: `56f044d88299bfe1e5099c50ca6fc602efd425f7a281a431e4287ccae5b8109a`
  - raw klines: `3d0fddc8cd798fe465eea44ac7c7680971809310e6cc8d3357629d624d89722c`
  - derived `.depth`: `17bdf6410b8d28d69cf1ca06a7cbac4120bfbe831277b21e47a076b46f81eec6`
  - derived bars Parquet: `d9feaf5a7adeb7384bc3e7fce654fb50b9ddf7a31d2d46cd92e2a36b65b3cdd9`

### Result

Spec: `tests/real_data/btcusdt_l2_spec.json` — L2 mode, features
`obi`, `depth_imbalance`, `ofi`, `microprice_dev` used in rules, fixed 100
contracts, stop 1000 / target 2000 ticks, latency 2 ms, fee 0.0001/side.

| Run | Records | Bars | Trades | Equity end | Net PnL | Verdict |
|---|---:|---:|---:|---:|---:|---|
| `leviathan run` (L2 depth-VWAP) | 8,856 | 76 | **15** | **103,027.71** | +3,027.71 | PASS |
| `--liquidity-consumption --queue-position` | 8,856 | 76 | 15 | 103,565.70 | +3,565.70 | PASS |

- Real depth replay produced aligned L2 features and book snapshots for every
  bar; signals from `obi`/`depth_imbalance`/`ofi`/`microprice_dev` generated
  trades.
- Market entries/exits filled at the real snapshot depth-VWAP (best bid/ask
  when displayed size was sufficient); when displayed depth was insufficient the
  default fallback used bar close ± slippage, while `--liquidity-consumption`
  rejected/thresholded the order and changed the target-exit path (trade #6:
  50168.63 with liquidity consumption vs 50178.95 fallback without).
- `leviathan inspect --data ...depth --json` validates all 8,856 records and
  reports count/header/record sizes.

Reproduce:

```bash
LEVIATHAN_REAL_L2_DEPTH=/path/btcusdt.depth \
LEVIATHAN_REAL_L2_BARS=/path/btcusdt_1s.parquet \
cargo test -p leviathan-cli --test golden_cli real_binance_l2
```

## 2. Options quote replay validation

### Source

- Venue/contracts: **Binance Options** (European, cash-settled BTC options)
  `BTC-270108-50000-C`, `BTC-270108-50000-P`, `BTC-270108-50250-C`,
  `BTC-270108-50250-P` (expiry 2027-01-08 08:00 UTC).
- Quotes: `GET https://eapi.binance.com/eapi/v1/ticker?symbol=...` — **10 real
  bid/ask snapshots per contract** over 30 s
  (`2026-12-27 18:09:32–18:10:01 UTC`), with real BTCUSDT spot price captured
  at each poll as `underlying_price`.
- Underlying bars: real Binance SPOT `BTCUSDT` 1s klines (37 bars).
- Exchange reference: `GET https://eapi.binance.com/eapi/v1/mark?symbol=...`
  (`bidIV`, `askIV`, `markIV`, `delta`, `gamma`, `theta`, `vega`,
  `riskFreeInterest=0.0471`).
- Pricing config: `rate=0.047`, `dividend_yield=0`, European Black-Scholes
  (`futures_style=false`), multiplier 1.0.
- Hashes (SHA-256):
  - raw options+marks: `ed40bfc93e355cfdb94048d4057bbb323fc5634b4777dde952b422751da6205a`
  - options JSON: `9fd0caaff9f30c88c544bd6ac53a1e47789aeade6c1cc05accadd7127cf525db`
  - bars Parquet: `0dd97ea8cd65e5d5a4699a61a0d62e24e74e925b4d8c04e67f33a979ce54be33`

### Result

- `quotes_mode=true`; 4 positions; 10 real quotes replayed per position.
- `total_mid_pnl_usd = -5.0`, `total_pnl_usd = -8107.5`,
  underlying settlement close `50158.38`.
- Implied vol solved from real bid/ask mid lies between Binance bidIV/askIV
  (range 0.5848–0.5890); model price matches the real quote mid to
  `<= 1.2e-5` (rounding).

| Contract | Lev IV | Binance bid/ask IV | Lev delta | Binance mark delta | Lev gamma | Binance mark gamma | Lev vega (per 1.0 vol) | Binance vega (per 1% vol) ×100 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| BTC-270108-50000-C | 0.5858 | 0.5846 / 0.5874 | 0.5379 | 0.5377 | 7.59e-5 | 7.59e-5 | 3545.73 | 3547.0 |
| BTC-270108-50000-P | 0.5877 | 0.5851 / 0.5893 | -0.4621 | -0.4623 | 7.57e-5 | 7.57e-5 | 3545.72 | 3547.0 |
| BTC-270108-50250-C | 0.5848 | 0.5836 / 0.5878 | 0.5188 | 0.5187 | 7.63e-5 | 7.62e-5 | 3557.85 | 3559.0 |
| BTC-270108-50250-P | 0.5890 | 0.5841 / 0.5884 | -0.4810 | -0.4813 | 7.58e-5 | 7.61e-5 | 3557.78 | 3559.0 |

- Max absolute delta error vs Binance mark: **0.00029**; gamma/vega agree
  within Binance's observed convention/rounding.
- Theta convention differs by exchange reporting: Leviathan returns annual
  Black-Scholes theta (e.g. `-33932.5`), while Binance mark `theta` is per day
  (`-89.77`, matching `theta / 365` within the mark/bid-ask spread).
- Expiry intrinsic settlement uses the last real underlying bar close, as
  documented.

Reproduce:

```bash
LEVIATHAN_REAL_OPTIONS_JSON=/path/options.json \
LEVIATHAN_REAL_OPTIONS_BARS=/path/btcusdt_1s.parquet \
cargo test -p leviathan-cli --test golden_cli real_binance_options
```

## Scope of these validations

- These are real market-data validations on **Binance crypto** instruments, not
  CME futures `.depth` files or CME options chains. CME-specific `.depth` and
  options files still need to be supplied by the desk for exchange-specific
  acceptance.
- L2 bracket stops still use bar-OHLC high-first semantics; intrabar depth path
  replay and an event-by-event queue simulator remain out of scope (see
  `docs/LIMITATIONS.md`).
- Real raw files are not committed; the optional env-gated tests skip unless
  paths are provided. Derived fixtures are small JSON summaries under
  `tests/real_data/`.
