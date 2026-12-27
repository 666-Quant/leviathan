# Integration with `orderflow-backtest`

Leviathan is an independent public repo (`666-Quant/leviathan`). The private
`orderflow-backtest` research desk remains the Stage 1 / orchestration / UI
system and now uses Leviathan as its Stage 2 backend. The former
`nautilus-bridge` (NautilusTrader v2 C ABI) has been removed from the desk repo;
its Stage 2 bridge role is provided by `crates/leviathan-bridge` in this repo.

## Stage 2 bridge crate (`leviathan-bridge`)

`leviathan-bridge` exposes both a safe Rust API (`run_stage2`) and the legacy
Stage 2 C ABI (`stage2_run`, `stage2_free_trades`, `stage2_trade_size`,
`stage2_version`) so `orderflow-backtest` (`orderflow-cli` and Python
`stage2_rust.py`) can link/load it directly:

- Build shared library:
  `cargo build --release -p leviathan-bridge` →
  `target/release/libleviathan_bridge.so` (or `.dylib` / `.dll`).
- Inputs: shared timestamps, per-symbol bar arrays, precomputed signal masks
  (`le/lx/se/sx`), instrument metadata, stop/target ticks, fees, slippage,
  latency and sizing config.
- Output: per-bar equity array and C-layout `Stage2Trade` array (64 bytes,
  identical ABI layout to the removed bridge).
- Semantics: clean canonical Stage 2 contract (`docs/SEMANTICS.md`), including
  the partial-close closed-quantity fix (`tests/golden/partial_close_qty/`).
  Parity is locked by `crates/leviathan-bridge/tests/golden_parity.rs` over all
  golden fixtures (single/multi-symbol, risk sizing, latency, brackets).

## Planned backend contract

- New Stage 2 backend name: `leviathan`.
- The desk worker calls the `leviathan` binary as a subprocess:

```bash
leviathan run \
  --spec <job>/strategy.json \
  --data <symbol1.scid> [--data <symbol2.scid> ...] \
  --out <job>/leviathan_out/
```

- Inputs:
  - `strategy.json` in strict Leviathan spec v1 (worker converts its internal
    strategy card / selected params into this JSON; the worker owns any
    YAML/JSON conversion).
  - Real `.scid` (or feature `.parquet`) paths, one per symbol in `spec.symbols`
    order. For tick execution use `.scid`; for L2 feature mode add `--depth`.
- Outputs consumed by the worker/adaptor:
  - `result.json`: `metrics` (same key set as existing Stage 2 metrics),
    `gate_a`/`gate_b`, `walk_forward`, `stress`, `mc`, `dsr`, `pbo`,
    `trades` (legacy-compatible fields `symbol`, `instrument`, `side`,
    `quantity`, `entry_ts`, `exit_ts`, `duration_s`, `avg_px_open`,
    `avg_px_close`, `pnl_usd`, `synthetic` plus newer fields), `spec_hash`,
    `data_fingerprint`, `timings_ms`, `verdict`.
  - `equity.parquet` (`ts_ns`, normalized `equity`, `drawdown_pct`,
    `position`, normalized `cash`).
  - `trades.parquet`.
- Exit codes: `0` success, `2` Gate/verdict FAIL (outputs are still written),
  `3` input/data validation error, `4` runtime error. The worker maps non-zero
  codes to job failure/verdict rather than parsing stderr.

## Optional C ABI (no Python runtime in Leviathan)

`leviathan-ffi` builds `libleviathan_stage2.so` / `.dylib` / `leviathan_stage2.dll`:

```c
const char *leviathan_stage2_version(void);
int leviathan_stage2_run(const char *spec_json, const char *data_path,
                      char *err_buf, size_t err_len, char **out_json);
void leviathan_stage2_free(char *ptr);
```

`out_json` is allocated by the library (free with `leviathan_stage2_free`) and
contains the core result JSON (`metrics`, gates, `trades`). The ABI is optional;
the primary integration is the CLI subprocess.

## Adapter mapping (desk side)

A thin desk-side adapter (kept in `orderflow-backtest`, not in this repo) should:

1. Convert the selected strategy card + params into Leviathan spec v1 JSON
   (features, rules, risk stop/target/`rr`, costs, execution latency/mode,
   `full_sample`, validation settings, instrument overrides if symbols are not
   in the preset table).
2. Invoke `leviathan` with the real data paths and `--out`.
3. Read `result.json`; map `metrics`/`trades` to the existing
   `stage2_nautilus.json` / pipeline schema; copy `equity.parquet` and
   `trades.parquet` into the strategy results directory.
4. Record `backend: "leviathan"` and keep `nautilus-v2` as fallback/oracle.

## Cutover criteria (dual-run)

1. All Leviathan golden parity tests pass (`cargo test --workspace --release`).
2. Real `MESZ24-CME.scid` 20k bar slice: 274/274 trades and bit-exact equity vs
   the Stage 2 oracle (verified in this repo; see `docs/BENCHMARKS.md`).
3. 4M bar warm benchmark meets the target in `docs/BENCHMARKS.md`.
4. Gate A/B, DSR/PBO, MC and stress outputs match the desk's existing Stage 2
   results within the desk's documented comparison tolerances (trade-by-trade
   and equity bit-exact expected for single-symbol bar runs).
5. At least one week of dual-run (`leviathan` vs `nautilus-v2`) on real desk jobs
   shows no unexplained differences.

The desk cutover is implemented: `nautilus-bridge` is removed from
`orderflow-backtest`, `orderflow-cli` and `stage2_rust.py` use
`leviathan-bridge`, and the Stage 2 backend label is `leviathan` (tick path:
`rust-ticks`). This repository does not modify SierraChart services.

## Dual-run status in this workspace

The real-data MESZ24 20k bar and 20k-record tick parity runs were verified
against the frozen Stage 2 oracles and stored in `tests/real_data/`. The
desk-side adapter (including in-memory ctx bridge) is added under
`orderflow-backtest` with a passing adapter test; the one-week dual-run report
and production default cutover remain operational steps owned by the desk.
