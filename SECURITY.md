# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| 0.1.x | Yes |

## Reporting a vulnerability

Please report security issues privately via GitHub Security Advisories for
`666-Quant/leviathan` (or contact the repository owner directly). Do not open a
public issue with exploit details. Include affected version, reproduction steps
and impact; we aim to acknowledge within a few days.

## Scope

Leviathan parses untrusted binary/text inputs (`.scid`, `.depth`, Parquet, JSON
specs/options). Parsers are designed to fail closed on malformed/truncated input.
The CLI does not execute strategy expressions as arbitrary code (rules are
parsed into a restricted bytecode VM with whitelisted functions) and the FFI
validates null pointers and UTF-8 at the boundary.
