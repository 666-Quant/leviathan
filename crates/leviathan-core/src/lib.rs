//! Leviathan core: deterministic Stage 2 execution engine, order state machine,
//! portfolio accounting, latency queue, bracket orders, tick execution, L2 book
//! replay and option primitives.
//!
//! All execution semantics are frozen in `docs/SEMANTICS.md`. The bar engine is
//! bit-exact with the Stage 2 oracle (`stage2_exact.py` / `stage2-rs`) for
//! single-symbol runs: bar-close market fills through the latency queue,
//! high-first intrabar bracket triggers, n-tick slippage, fixed USD fees booked
//! to the cent, shared-equity risk sizing and synthetic end-of-data closes.

pub mod bitset;
pub mod engine;
pub mod l2;
pub mod options;
pub mod tick;
pub mod types;

pub use bitset::{BitSet, SignalBits};
pub use engine::{
    run_bar_engine, AccountingConfig, EngineConfig, EngineOutput, ExecutionMode, ExitReason,
    Sizing, SymbolInput, Trade,
};
pub use l2::{L2BarSnapshot, L2Level};
pub use tick::{run_tick_engine, Tick};
pub use types::{money_round, py_round, round_bar_value, round_tick, Instrument, Money, Px};
