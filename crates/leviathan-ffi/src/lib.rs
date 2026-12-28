//! Optional C ABI for embedding Leviathan without any Python runtime.
//!
//! Functions:
//! * `leviathan_stage2_version() -> *const c_char`
//! * `leviathan_stage2_run(spec_json, data_path, err_buf, err_len, out_json) -> i32`
//! * `leviathan_stage2_free(ptr)`
//!
//! `leviathan_stage2_run` executes a single-symbol bar backtest from a strict
//! strategy spec JSON and a `.scid`/`.parquet` path, returning an allocated
//! JSON string (free with `leviathan_stage2_free`) containing metrics, gates and
//! trades. Exit codes mirror the CLI error classes (0 ok, 2 gate fail, 3
//! input/data error, 4 runtime error).

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;

use leviathan_core::{run_bar_engine, BitSet, EngineConfig, ExecutionMode, SymbolInput};
use leviathan_data::{load_bars_any, trading_day_ids};
use leviathan_metrics::{compute_metrics, evaluate_gate, GateThresholds};
use leviathan_strategy::{compile_rule, compute_features};

const ERR_INPUT: i32 = 3;
const ERR_RUNTIME: i32 = 4;

fn write_err(buf: *mut c_char, len: usize, msg: &str) {
    if buf.is_null() || len == 0 {
        return;
    }
    let bytes = msg.as_bytes();
    let n = bytes.len().min(len - 1);
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, n);
        *buf.add(n) = 0;
    }
}

unsafe fn cstr_to_str<'a>(p: *const c_char, name: &str) -> Result<&'a str, String> {
    if p.is_null() {
        return Err(format!("{name} is null"));
    }
    CStr::from_ptr(p)
        .to_str()
        .map_err(|e| format!("{name} is not valid UTF-8: {e}"))
}

/// Library version string (static storage).
#[no_mangle]
pub extern "C" fn leviathan_stage2_version() -> *const c_char {
    static V: &[u8] = b"leviathan 0.3.0\0";
    V.as_ptr() as *const c_char
}

/// Run one backtest. On success writes an allocated JSON result string to
/// `out_json` and returns 0 (or 2 when configured gates fail). The caller owns
/// `*out_json` and must release it with `leviathan_stage2_free`.
///
/// # Safety
/// `spec_json` and `data_path` must be valid NUL-terminated UTF-8 C strings;
/// `err_buf` must be writable for `err_len` bytes (or null/0); `out_json` must
/// be a valid writable pointer.
#[no_mangle]
pub unsafe extern "C" fn leviathan_stage2_run(
    spec_json: *const c_char,
    data_path: *const c_char,
    err_buf: *mut c_char,
    err_len: usize,
    out_json: *mut *mut c_char,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if out_json.is_null() {
            return Err((ERR_INPUT, "out_json is null".to_string()));
        }
        *out_json = ptr::null_mut();
        let spec_str = cstr_to_str(spec_json, "spec_json").map_err(|e| (ERR_INPUT, e))?;
        let data_str = cstr_to_str(data_path, "data_path").map_err(|e| (ERR_INPUT, e))?;
        let spec = leviathan_strategy::StrategySpec::from_json_str(spec_str)
            .map_err(|e| (ERR_INPUT, e))?;
        if spec.symbols.len() != 1 {
            return Err((
                ERR_INPUT,
                "leviathan_stage2_run supports one symbol per call".into(),
            ));
        }
        let instruments = spec.resolved_instruments().map_err(|e| (ERR_INPUT, e))?;
        let (stop, target) = spec.resolved_risk_ticks().map_err(|e| (ERR_INPUT, e))?;
        let tf_ns = leviathan_strategy::spec::parse_timeframe_ns(&spec.timeframe)
            .map_err(|e| (ERR_INPUT, e))?;
        let _ = tf_ns;
        let bars = load_bars_any(
            Path::new(data_str),
            spec.backtest.start,
            spec.backtest
                .end
                .map(|e| e.saturating_sub(spec.backtest.start)),
        )
        .map_err(|e| (ERR_INPUT, e))?;
        bars.validate("ffi").map_err(|e| (ERR_INPUT, e))?;
        let rules = [
            &spec.rules.long_entry,
            &spec.rules.long_exit,
            &spec.rules.short_entry,
            &spec.rules.short_exit,
        ];
        let compiled: Vec<Option<leviathan_strategy::rules::Bytecode>> = rules
            .iter()
            .map(|r| match r {
                Some(s) if !s.trim().is_empty() => compile_rule(s)
                    .map(Some)
                    .map_err(|e| (ERR_INPUT, format!("rule {s:?}: {e}"))),
                _ => Ok(None),
            })
            .collect::<Result<_, _>>()?;
        let params = spec.numeric_params();
        let mut requested: Vec<String> =
            spec.features.iter().map(|f| f.name().to_string()).collect();
        for bc in compiled.iter().flatten() {
            for id in bc.identifiers() {
                if !params.contains_key(&id) && !requested.contains(&id) {
                    requested.push(id);
                }
            }
        }
        let table = compute_features(&bars, &std::collections::BTreeMap::new(), &requested)
            .map_err(|e| (ERR_INPUT, e))?;
        let n = bars.len();
        let eval =
            |bc: &Option<leviathan_strategy::rules::Bytecode>| -> Result<Vec<u8>, (i32, String)> {
                match bc {
                    None => Ok(vec![0u8; n]),
                    Some(b) => b.eval_mask(&table, &params, n).map_err(|e| (ERR_INPUT, e)),
                }
            };
        let signals = leviathan_core::SignalBits {
            long_entry: BitSet::from_u8(&eval(&compiled[0])?),
            long_exit: BitSet::from_u8(&eval(&compiled[1])?),
            short_entry: BitSet::from_u8(&eval(&compiled[2])?),
            short_exit: BitSet::from_u8(&eval(&compiled[3])?),
        };
        let cfg = EngineConfig {
            stop_ticks: stop,
            target_ticks: target,
            init_cash: spec.backtest.init_cash,
            fee_multiplier: 1.0,
            slippage_ticks: spec.costs.slippage_ticks,
            latency_ns: (spec.execution.latency_ms.max(0.0) * 1_000_000.0) as i64,
            sizing: spec.risk.sizing.to_core().map_err(|e| (ERR_INPUT, e))?,
            mode: ExecutionMode::Bar,
            collect_series: false,
            accounting: Default::default(),
        };
        let out = run_bar_engine(
            &bars.ts,
            vec![SymbolInput::new(
                instruments[0].clone(),
                &bars.open,
                &bars.high,
                &bars.low,
                &bars.close,
                signals,
            )],
            &cfg,
        )
        .map_err(|e| (ERR_RUNTIME, e))?;
        let eq_norm: Vec<f64> = out.equity.iter().map(|v| v / out.total_init).collect();
        let day_ids = trading_day_ids(&bars.ts);
        let runs = leviathan_data::calendar::day_runs(&bars.ts);
        let day_end: Vec<usize> = runs.iter().map(|&(_, _, e)| e - 1).collect();
        let pnls: Vec<f64> = out.trades.iter().map(|t| t.pnl_usd).collect();
        let metrics = compute_metrics(&eq_norm, &day_end, &pnls, None);
        let gate_conv = |g: &leviathan_strategy::spec::GateSpec| GateThresholds {
            min_trades: g.min_trades,
            min_net_sharpe: g.min_net_sharpe,
            min_profit_factor: g.min_profit_factor,
            max_drawdown_pct: g.max_drawdown_pct,
            min_net_return_pct: g.min_net_return_pct,
            min_win_rate: g.min_win_rate,
            min_oos_sharpe: g.min_oos_sharpe,
            min_calmar: g.min_calmar,
            max_top_trade_frac: g.max_top_trade_frac,
            min_dsr: g.min_dsr,
            max_pbo: g.max_pbo,
        };
        let gate_a = evaluate_gate(&gate_conv(&spec.validation.gate_a), &metrics, None, None);
        let gate_b = evaluate_gate(&gate_conv(&spec.validation.gate_b), &metrics, None, None);
        let pass = gate_a.passed() && gate_b.passed();
        let result_json = serde_json::json!({
            "engine": "leviathan",
            "engine_version": env!("CARGO_PKG_VERSION"),
            "spec_id": spec.id,
            "spec_hash": spec.spec_hash(),
            "backend": "leviathan",
            "n_trades": out.trades.len(),
            "equity_end": out.final_equity,
            "metrics": metrics,
            "gate_a": gate_a,
            "gate_b": gate_b,
            "verdict": if pass { "PASS" } else { "FAIL" },
            "trades": out.trades,
            "day_ids": day_ids.len(),
        });
        let s = serde_json::to_string(&result_json)
            .map_err(|e| (ERR_RUNTIME, format!("serialize: {e}")))?;
        let c = CString::new(s).map_err(|e| (ERR_RUNTIME, format!("cstring: {e}")))?;
        *out_json = c.into_raw();
        Ok(if pass { 0 } else { 2 })
    }));
    match result {
        Ok(Ok(code)) => code,
        Ok(Err((code, msg))) => {
            write_err(err_buf, err_len, &msg);
            code
        }
        Err(_) => {
            write_err(err_buf, err_len, "leviathan_stage2_run: panic");
            ERR_RUNTIME
        }
    }
}

/// Free a string returned by `leviathan_stage2_run`.
///
/// # Safety
/// `ptr` must be null or a pointer previously returned by `leviathan_stage2_run`
/// and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn leviathan_stage2_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn ffi_run_returns_json_and_free_is_safe() {
        let dir = std::env::temp_dir().join(format!(
            "leviathan-ffi-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let spec = r#"{
          "spec_version": 1, "id": "ffi", "symbols": ["MNQ"], "timeframe": "1s",
          "rules": {"long_entry": "close > open and bar_index % 17 == 0",
                    "short_entry": "close < open and bar_index % 23 == 0",
                    "long_exit": "bar_index % 97 == 0 and close < open",
                    "short_exit": "bar_index % 101 == 0 and close > open"},
          "costs": {"fee_per_side_usd": 0.94, "slippage_ticks": 1},
          "risk": {"stop_ticks": 20, "target_ticks": 40},
          "execution": {"mode": "bar", "latency_ms": 2.0},
          "backtest": {"init_cash": 100000.0, "full_sample": true}
        }"#;
        let data = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests/golden/rule_cli/bars.parquet");
        let c_spec = CString::new(spec).unwrap();
        let c_data = CString::new(data.to_string_lossy().as_bytes()).unwrap();
        let mut err = [0i8; 512];
        let mut out: *mut c_char = ptr::null_mut();
        let rc = unsafe {
            leviathan_stage2_run(
                c_spec.as_ptr(),
                c_data.as_ptr(),
                err.as_mut_ptr() as *mut c_char,
                err.len(),
                &mut out,
            )
        };
        assert_eq!(rc, 0);
        assert!(!out.is_null());
        let s = unsafe { CStr::from_ptr(out).to_str().unwrap().to_string() };
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["engine"], "leviathan");
        assert_eq!(v["n_trades"], 2);
        unsafe { leviathan_stage2_free(out) };
        let ver = unsafe { CStr::from_ptr(leviathan_stage2_version()) }
            .to_str()
            .unwrap();
        assert!(ver.starts_with("leviathan"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
