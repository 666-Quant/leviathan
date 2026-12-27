# CLI integration tests

CLI integration tests live in `crates/novate-cli/tests/golden_cli.rs` and run
via `cargo test -p novate-cli`. Real-data parity test is optional and activates
when `NOVATE_REAL_SCID` points to a real `.scid` file.
