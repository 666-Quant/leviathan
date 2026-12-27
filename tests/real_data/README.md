# Real-data fixtures

Raw market data is not committed to this public repository. Optional tests are
enabled with environment variables:

| Env var | Test | Fixture / expected |
|---|---|---|
| `LEVIATHAN_REAL_SCID` | `real_mesz24_*` | `mesz24_*.json` (real MESZ24 20k bar/tick parity) |
| `LEVIATHAN_REAL_L2_DEPTH` + `LEVIATHAN_REAL_L2_BARS` | `real_binance_l2_*` | `btcusdt_l2_spec.json`, `btcusdt_l2_expected.json` |
| `LEVIATHAN_REAL_OPTIONS_JSON` + `LEVIATHAN_REAL_OPTIONS_BARS` | `real_binance_options_*` | `btcusdt_options_spec.json`, `btcusdt_options_expected.json` |

The Binance L2/options fixtures and provenance/hashes are documented in
`docs/REAL_DATA_VALIDATION.md`; they are derived from real public Binance market
data sampled 2026-12-27. Synthetic data is used only in unit/golden fixtures,
never in these real-data tests.
