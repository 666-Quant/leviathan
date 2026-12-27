# Third-Party Notices

Leviathan is licensed under the MIT License (see `LICENSE`).

**No source code from RaptorBT, NautilusTrader, hftbacktest, Barter-rs,
KolibriBT or any other backtester is included in this repository.** Those
projects were consulted only as behavioral / feature / architecture references.
The Stage 2 execution semantics were derived from the `orderflow-backtest`
desk's own protocol documentation and validated against oracle output fixtures;
no third-party backtester code was copied. All Rust source in this repository is
original work by 666-Quant unless otherwise noted.

## Direct dependencies

| Crate | License | Copyright / project |
|---|---|---|
| serde, serde_json | MIT OR Apache-2.0 | Serde Developers |
| clap | MIT OR Apache-2.0 | Clap contributors |
| sha2 | MIT OR Apache-2.0 | RustCrypto Developers |
| memmap2 | MIT OR Apache-2.0 | Dan Burkert / contributors |
| arrow-array, arrow-schema | Apache-2.0 | Apache Arrow contributors |
| parquet | Apache-2.0 | Apache Arrow contributors |
| chrono | MIT OR Apache-2.0 | Chrono contributors |
| rayon | MIT OR Apache-2.0 | Rayon contributors |
| zstd / zstd-safe / zstd-sys | MIT OR Apache-2.0 (zstd-sys: BSD-3-Clause OR GPL-2.0; used under BSD-3-Clause) | zstd contributors |

## Notable transitive dependencies

`ahash`, `arrow-bit-utils`, `arrow-buffer`, `arrow-cmp`, `arrow-data`,
`arrow-ipc`, `arrow-select`, `base64`, `bitflags`, `bytes`, `cfg-if`,
`chrono` internals, `crossbeam-*`, `digest`, `either`, `flatbuffers`,
`generic-array`, `getrandom`, `half`, `hashbrown`, `iana-time-zone`, `libc`,
`libm`, `memchr`, `num-*`, `once_cell`, `proc-macro2`, `quote`, `seq-macro`,
`snap`, `syn`, `twox-hash`, `typenum`, `unicode-ident`, `zerocopy`,
`zerocopy-derive` — all under permissive licenses (MIT, Apache-2.0, BSD-2/3,
ISC, Unicode-3.0, Zlib).

`cargo-deny` configuration in `deny.toml` enforces the allow-list and advisory
checks in CI. Full license texts are available from the respective crates and
their upstream repositories.
