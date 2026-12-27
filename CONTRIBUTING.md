# Contributing

Thanks for improving Leviathan.

## Ground rules

1. **No Python.** This repository must stay pure Rust: no Python files, PyO3,
   NumPy/pandas wrappers or runtime dependency on Python.
2. **Semantics are frozen.** Execution behavior is defined in
   `docs/SEMANTICS.md`. Any behavior change requires a semver/version note and
   new golden fixtures; never silently change parity behavior.
3. **Real data for claims.** Research/performance claims use real `.scid`/
   `.depth` data only. Synthetic data is for unit tests and parser fixtures.
4. **No copied backtester code.** Do not paste code from RaptorBT,
   NautilusTrader, hftbacktest or other projects. Add dependencies only if their
   license is permissive and allowed in `deny.toml`.
5. **Fail closed.** Invalid specs/data/depth/options inputs must return errors,
   never invent synthetic data.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
LEVIATHAN_REAL_SCID=/path/MESZ24-CME.scid cargo test -p leviathan-cli --test golden_cli
```

## Pull requests

- Keep changes focused; update docs (`docs/`, `CHANGELOG.md`) and tests.
- Add a golden/CLI/property test for behavioral changes.
- Report benchmark changes with machine details and commands.
- By contributing you agree your contribution is licensed under MIT.
