# Examples

- `strategy.json` — Stage 2 spec v1 with full validation config. Run with any
  real `.scid` or Parquet bars:

  ```bash
  leviathan run --spec examples/strategy.json --data /path/MESZ24-CME.scid --out results/
  ```

- `options_positions.json` — options settlement mode example (use a spec with
  `"execution": {"mode": "options"}` and pass `--options`):

  ```bash
  leviathan run --spec opt_spec.json --data /path/underlying.scid \
    --options examples/options_positions.json --out results/
  ```

- Try `leviathan schema --kind spec`, `--kind output`, `--kind trade`,
  `--kind option` for strict JSON shapes.
