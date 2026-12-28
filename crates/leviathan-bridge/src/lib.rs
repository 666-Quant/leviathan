//! Stage 2 bridge exposing the Leviathan bar engine to external desk callers.
//!
//! The library provides both a safe Rust API (`run_stage2`) and a C ABI
//! (`stage2_run`, `stage2_free_trades`, `stage2_trade_size`, `stage2_version`)
//! compatible with the former NautilusTrader v2 bridge used by
//! `orderflow-backtest`. Signals and OHLC arrays are passed directly as
//! pointers/slices; no Python runtime or third-party dependency is required.
//!
//! Semantics are the clean canonical Stage 2 contract implemented by
//! `leviathan-core` (see `docs/SEMANTICS.md`).

use std::ffi::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use leviathan_core::{
    run_bar_engine, BitSet, EngineConfig, ExecutionMode, Instrument, SignalBits, Sizing,
    SymbolInput,
};

pub const TRADE_BYTES: usize = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Stage2Trade {
    pub symbol_idx: i32,
    pub side: i32,
    pub qty: i64,
    pub entry_ts: i64,
    pub exit_ts: i64,
    pub avg_px_open: f64,
    pub avg_px_close: f64,
    pub pnl_usd: f64,
    pub synthetic: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct SizingCfg {
    pub risk_mode: bool,
    pub contracts: i64,
    pub max_contracts: i64,
    pub risk_per_trade_pct: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Stage2SymbolInput<'a> {
    pub open: &'a [f64],
    pub high: &'a [f64],
    pub low: &'a [f64],
    pub close: &'a [f64],
    pub le: &'a [u8],
    pub lx: &'a [u8],
    pub se: &'a [u8],
    pub sx: &'a [u8],
    pub tick: f64,
    pub tick_value: f64,
    pub multiplier: f64,
    pub precision: i32,
    pub fee_base: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Stage2Input<'a> {
    pub ts: &'a [i64],
    pub symbols: &'a [Stage2SymbolInput<'a>],
    pub stop_ticks: Option<f64>,
    pub target_ticks: Option<f64>,
    pub init_cash: f64,
    pub fee_per_side: f64,
    pub fee_multiplier: f64,
    pub slippage_ticks: i64,
    pub latency_ns: i64,
    pub sizing: SizingCfg,
}

#[derive(Clone, Debug)]
pub struct Stage2Output {
    pub trades: Vec<Stage2Trade>,
    pub eq: Vec<f64>,
    pub total_init: f64,
}

/// Run one Stage 2 bar backtest using the Leviathan engine.
pub fn run_stage2(input: &Stage2Input<'_>) -> Result<Stage2Output, String> {
    let n = input.ts.len();
    if n == 0 || input.symbols.is_empty() {
        return Err("stage2_run: n and n_symbols must be > 0".into());
    }
    let mut instruments: Vec<Instrument> = Vec::with_capacity(input.symbols.len());
    let mut signal_sets: Vec<SignalBits> = Vec::with_capacity(input.symbols.len());
    for (si, s) in input.symbols.iter().enumerate() {
        if s.open.len() != n
            || s.high.len() != n
            || s.low.len() != n
            || s.close.len() != n
            || s.le.len() != n
            || s.lx.len() != n
            || s.se.len() != n
            || s.sx.len() != n
        {
            return Err(format!(
                "stage2_run: symbol {si} array length mismatch (expected {n})"
            ));
        }
        instruments.push(Instrument::new(
            format!("SYM{}", si + 1),
            s.tick,
            s.tick_value,
            s.multiplier,
            s.precision,
            s.fee_base,
        ));
        signal_sets.push(SignalBits {
            long_entry: BitSet::from_u8(s.le),
            long_exit: BitSet::from_u8(s.lx),
            short_entry: BitSet::from_u8(s.se),
            short_exit: BitSet::from_u8(s.sx),
        });
    }
    let sizing = if input.sizing.risk_mode {
        Sizing::RiskPct {
            risk_per_trade_pct: input.sizing.risk_per_trade_pct,
            contracts: input.sizing.contracts,
            max_contracts: input.sizing.max_contracts,
        }
    } else {
        Sizing::FixedContracts {
            contracts: input.sizing.contracts,
        }
    };
    let cfg = EngineConfig {
        stop_ticks: input.stop_ticks,
        target_ticks: input.target_ticks,
        init_cash: input.init_cash,
        fee_multiplier: input.fee_multiplier,
        slippage_ticks: input.slippage_ticks.max(0),
        latency_ns: input.latency_ns.max(0),
        sizing,
        mode: ExecutionMode::Bar,
        collect_series: false,
        accounting: Default::default(),
    };
    let inputs: Vec<SymbolInput<'_>> = input
        .symbols
        .iter()
        .enumerate()
        .map(|(si, s)| {
            SymbolInput::new(
                instruments[si].clone(),
                s.open,
                s.high,
                s.low,
                s.close,
                signal_sets[si].clone(),
            )
        })
        .collect();
    let out = run_bar_engine(input.ts, inputs, &cfg)?;
    if out.equity.len() != n {
        return Err("stage2_run: equity length mismatch".into());
    }
    let trades = out
        .trades
        .iter()
        .map(|t| Stage2Trade {
            symbol_idx: t.symbol_idx as i32,
            side: t.side,
            qty: t.qty,
            entry_ts: t.entry_ts_ns,
            exit_ts: t.exit_ts_ns,
            avg_px_open: t.entry_price,
            avg_px_close: t.exit_price,
            pnl_usd: t.pnl_usd,
            synthetic: if t.synthetic { 1 } else { 0 },
        })
        .collect();
    Ok(Stage2Output {
        trades,
        eq: out.equity,
        total_init: out.total_init,
    })
}

fn write_err(err_out: *mut c_char, err_len: usize, msg: &str) {
    if err_out.is_null() || err_len == 0 {
        return;
    }
    let bytes = msg.as_bytes();
    let n = bytes.len().min(err_len - 1);
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, err_out, n);
        *err_out.add(n) = 0;
    }
}

const ERR_ARGS: i32 = 2;
const ERR_RUN: i32 = 1;
const ERR_PANIC: i32 = 4;

/// Execute one Stage 2 bar backtest through the stable C ABI.
///
/// # Safety
/// All input pointers must reference arrays of the documented lengths and stay
/// valid for the duration of the call. `eq_out` must be writable for `n`
/// doubles; `trades_out`/`n_trades_out` and `err_out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn stage2_run(
    n: usize,
    n_symbols: usize,
    ts_ptr: *const i64,
    o_ptrs: *const *const f64,
    h_ptrs: *const *const f64,
    l_ptrs: *const *const f64,
    c_ptrs: *const *const f64,
    le_ptrs: *const *const u8,
    lx_ptrs: *const *const u8,
    se_ptrs: *const *const u8,
    sx_ptrs: *const *const u8,
    ticks: *const f64,
    tick_values: *const f64,
    multipliers: *const f64,
    precisions: *const i32,
    fee_bases: *const f64,
    stop_ticks: f64,
    has_stop: i32,
    target_ticks: f64,
    has_target: i32,
    init_cash: f64,
    fee_per_side: f64,
    fee_multiplier: f64,
    slippage_ticks: i64,
    latency_ns: i64,
    sizing_risk_mode: i32,
    contracts: i64,
    max_contracts: i64,
    risk_per_trade_pct: f64,
    eq_out: *mut f64,
    trades_out: *mut *mut Stage2Trade,
    n_trades_out: *mut usize,
    err_out: *mut c_char,
    err_len: usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if n == 0 || n_symbols == 0 {
            return Err((
                ERR_ARGS,
                "stage2_run: n and n_symbols must be > 0".to_string(),
            ));
        }
        if ts_ptr.is_null()
            || o_ptrs.is_null()
            || h_ptrs.is_null()
            || l_ptrs.is_null()
            || c_ptrs.is_null()
            || le_ptrs.is_null()
            || lx_ptrs.is_null()
            || se_ptrs.is_null()
            || sx_ptrs.is_null()
            || ticks.is_null()
            || tick_values.is_null()
            || multipliers.is_null()
            || precisions.is_null()
            || fee_bases.is_null()
            || eq_out.is_null()
            || trades_out.is_null()
            || n_trades_out.is_null()
        {
            return Err((ERR_ARGS, "stage2_run: null pointer argument".to_string()));
        }
        let ts = std::slice::from_raw_parts(ts_ptr, n);
        let mut symbols: Vec<Stage2SymbolInput<'_>> = Vec::with_capacity(n_symbols);
        for si in 0..n_symbols {
            let op = *o_ptrs.add(si);
            let hp = *h_ptrs.add(si);
            let lp = *l_ptrs.add(si);
            let cp = *c_ptrs.add(si);
            let lep = *le_ptrs.add(si);
            let lxp = *lx_ptrs.add(si);
            let sep = *se_ptrs.add(si);
            let sxp = *sx_ptrs.add(si);
            if op.is_null()
                || hp.is_null()
                || lp.is_null()
                || cp.is_null()
                || lep.is_null()
                || lxp.is_null()
                || sep.is_null()
                || sxp.is_null()
            {
                return Err((ERR_ARGS, "stage2_run: null symbol data pointer".to_string()));
            }
            symbols.push(Stage2SymbolInput {
                open: std::slice::from_raw_parts(op, n),
                high: std::slice::from_raw_parts(hp, n),
                low: std::slice::from_raw_parts(lp, n),
                close: std::slice::from_raw_parts(cp, n),
                le: std::slice::from_raw_parts(lep, n),
                lx: std::slice::from_raw_parts(lxp, n),
                se: std::slice::from_raw_parts(sep, n),
                sx: std::slice::from_raw_parts(sxp, n),
                tick: *ticks.add(si),
                tick_value: *tick_values.add(si),
                multiplier: *multipliers.add(si),
                precision: *precisions.add(si),
                fee_base: *fee_bases.add(si),
            });
        }
        let input = Stage2Input {
            ts,
            symbols: &symbols,
            stop_ticks: if has_stop != 0 {
                Some(stop_ticks)
            } else {
                None
            },
            target_ticks: if has_target != 0 {
                Some(target_ticks)
            } else {
                None
            },
            init_cash,
            fee_per_side,
            fee_multiplier,
            slippage_ticks: slippage_ticks.max(0),
            latency_ns: latency_ns.max(0),
            sizing: SizingCfg {
                risk_mode: sizing_risk_mode != 0,
                contracts,
                max_contracts,
                risk_per_trade_pct,
            },
        };
        let out = run_stage2(&input).map_err(|e| (ERR_RUN, e))?;
        if out.eq.len() != n {
            return Err((ERR_RUN, "stage2_run: equity length mismatch".to_string()));
        }
        let eq = std::slice::from_raw_parts_mut(eq_out, n);
        eq.copy_from_slice(&out.eq);
        if out.trades.is_empty() {
            *trades_out = ptr::null_mut();
            *n_trades_out = 0;
        } else {
            let boxed = out.trades.into_boxed_slice();
            *n_trades_out = boxed.len();
            *trades_out = Box::into_raw(boxed) as *mut Stage2Trade;
        }
        Ok(())
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err((code, msg))) => {
            write_err(err_out, err_len, &msg);
            code
        }
        Err(_) => {
            write_err(err_out, err_len, "stage2_run: Rust panic");
            ERR_PANIC
        }
    }
}

/// Free a trade array allocated by [`stage2_run`].
///
/// # Safety
/// `ptr` must be a pointer previously returned by [`stage2_run`] with the same
/// `len`, or null.
#[no_mangle]
pub unsafe extern "C" fn stage2_free_trades(ptr: *mut Stage2Trade, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice = ptr::slice_from_raw_parts_mut(ptr, len);
        drop(Box::from_raw(slice));
    }
}

#[no_mangle]
pub extern "C" fn stage2_trade_size() -> usize {
    std::mem::size_of::<Stage2Trade>()
}

#[no_mangle]
pub extern "C" fn stage2_version() -> *const c_char {
    static V: &[u8] = b"leviathan-bridge 0.3.0 (leviathan-core)\0";
    V.as_ptr() as *const c_char
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn trade_layout_matches_c_abi_size() {
        assert_eq!(std::mem::size_of::<Stage2Trade>(), TRADE_BYTES);
        assert_eq!(stage2_trade_size(), TRADE_BYTES);
    }

    #[test]
    fn version_reports_leviathan() {
        let v = unsafe { CStr::from_ptr(stage2_version()) }
            .to_str()
            .unwrap();
        assert!(v.starts_with("leviathan-bridge"));
    }

    #[test]
    fn c_abi_runs_and_frees_trades() {
        let n = 8usize;
        let base = 1_700_000_000_000_000_000i64;
        let ts: [i64; 8] = std::array::from_fn(|i| base + i as i64 * 1_000_000_000);
        let o = [100.0; 8];
        let h = [100.25; 8];
        let l = [99.75; 8];
        let c = [100.0; 8];
        let le = [1u8, 0, 0, 0, 0, 0, 0, 0];
        let lx = [0u8, 0, 1, 0, 0, 0, 0, 0];
        let zero = [0u8; 8];
        let o_ptrs = [o.as_ptr()];
        let h_ptrs = [h.as_ptr()];
        let l_ptrs = [l.as_ptr()];
        let c_ptrs = [c.as_ptr()];
        let le_ptrs = [le.as_ptr()];
        let lx_ptrs = [lx.as_ptr()];
        let se_ptrs = [zero.as_ptr()];
        let sx_ptrs = [zero.as_ptr()];
        let ticks = [0.25];
        let tick_values = [0.5];
        let mults = [2.0];
        let precs = [2i32];
        let fees = [0.0];
        let mut eq = [0.0f64; 8];
        let mut trades_ptr: *mut Stage2Trade = ptr::null_mut();
        let mut n_trades = 0usize;
        let mut err = [0i8; 256];
        let rc = unsafe {
            stage2_run(
                n,
                1,
                ts.as_ptr(),
                o_ptrs.as_ptr(),
                h_ptrs.as_ptr(),
                l_ptrs.as_ptr(),
                c_ptrs.as_ptr(),
                le_ptrs.as_ptr(),
                lx_ptrs.as_ptr(),
                se_ptrs.as_ptr(),
                sx_ptrs.as_ptr(),
                ticks.as_ptr(),
                tick_values.as_ptr(),
                mults.as_ptr(),
                precs.as_ptr(),
                fees.as_ptr(),
                4.0,
                1,
                20.0,
                1,
                100_000.0,
                0.0,
                1.0,
                0,
                2_000_000,
                0,
                1,
                1,
                0.0,
                eq.as_mut_ptr(),
                &mut trades_ptr,
                &mut n_trades,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        assert_eq!(rc, 0);
        assert!(n_trades >= 1);
        assert!(eq[0] > 0.0);
        unsafe { stage2_free_trades(trades_ptr, n_trades) };
    }
}
