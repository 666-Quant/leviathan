# Fuzz targets

Optional `cargo-fuzz` targets for the fail-closed parsers and rule compiler:

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run scid_parse
cargo +nightly fuzz run depth_parse
cargo +nightly fuzz run rule_parse
```

The fuzz crate is excluded from the root workspace via its own `[workspace]`
table and is not needed for normal builds/tests.
