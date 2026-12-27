# CLI integration tests

CLI integration tests live in `crates/leviathan-cli/tests/golden_cli.rs` and run
via `cargo test -p leviathan-cli`. Real-data parity test is optional and activates
when `LEVIATHAN_REAL_SCID` points to a real `.scid` file.
