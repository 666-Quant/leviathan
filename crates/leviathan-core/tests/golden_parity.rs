//! Golden parity tests against Stage 2 oracle fixtures.
//!
//! Fixtures in `tests/golden/<case>/fixture.json` were generated from the
//! frozen Stage 2 oracle (`stage2_exact.py` / legacy `stage2-rs`). Every case
//! must match trade-by-trade and bit-exact on the equity curve.

use std::fs;
use std::path::PathBuf;

use leviathan_core::{
    py_round, run_bar_engine, BitSet, EngineConfig, ExecutionMode, Instrument, SignalBits, Sizing,
    SymbolInput,
};
use serde_json::Value;

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("golden")
}

fn bool_from_ints(v: &Value) -> Vec<u8> {
    v.as_array()
        .expect("signal array")
        .iter()
        .map(|x| {
            let n = x
                .as_i64()
                .or_else(|| x.as_u64().map(|u| u as i64))
                .unwrap_or(0);
            if n != 0 {
                1
            } else {
                0
            }
        })
        .collect()
}

fn f64_vec(v: &Value) -> Vec<f64> {
    v.as_array()
        .expect("numeric array")
        .iter()
        .map(|x| x.as_f64().expect("float"))
        .collect()
}

#[allow(clippy::type_complexity)]
fn run_fixture(path: &PathBuf) {
    let text = fs::read_to_string(path).unwrap();
    let fx: Value = serde_json::from_str(&text).unwrap();
    let name = fx["name"].as_str().unwrap_or("fixture");

    let symbols_val = fx["symbols"].as_array().unwrap();
    let ts: Vec<i64> = symbols_val[0]["ts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_i64().unwrap())
        .collect();
    let n = ts.len();
    let mut persistent: Vec<(
        Instrument,
        Vec<f64>,
        Vec<f64>,
        Vec<f64>,
        Vec<f64>,
        SignalBits,
    )> = Vec::new();
    for s in symbols_val {
        let instrument = Instrument::new(
            s["symbol"].as_str().unwrap(),
            s["tick_size"].as_f64().unwrap(),
            s["tick_value"].as_f64().unwrap(),
            s["multiplier"].as_f64().unwrap(),
            s["price_precision"].as_i64().unwrap() as i32,
            s["fee_per_side_usd"].as_f64().unwrap(),
        );
        let o = f64_vec(&s["open"]);
        let h = f64_vec(&s["high"]);
        let l = f64_vec(&s["low"]);
        let c = f64_vec(&s["close"]);
        let sig = &s["signals"];
        let signals = SignalBits {
            long_entry: BitSet::from_u8(&bool_from_ints(&sig["long_entry"])),
            long_exit: BitSet::from_u8(&bool_from_ints(&sig["long_exit"])),
            short_entry: BitSet::from_u8(&bool_from_ints(&sig["short_entry"])),
            short_exit: BitSet::from_u8(&bool_from_ints(&sig["short_exit"])),
        };
        persistent.push((instrument, o, h, l, c, signals));
    }
    let cfg_val = &fx["config"];
    let sz = &cfg_val["sizing"];
    let sizing = match sz["mode"].as_str().unwrap() {
        "risk_pct" => Sizing::RiskPct {
            risk_per_trade_pct: sz["value"].as_f64().unwrap(),
            contracts: sz["contracts"].as_i64().unwrap(),
            max_contracts: sz["max_contracts"].as_i64().unwrap(),
        },
        _ => Sizing::FixedContracts {
            contracts: sz["contracts"].as_i64().unwrap(),
        },
    };
    let cfg = EngineConfig {
        stop_ticks: cfg_val["stop_ticks"].as_f64(),
        target_ticks: cfg_val["target_ticks"].as_f64(),
        init_cash: cfg_val["init_cash"].as_f64().unwrap(),
        fee_multiplier: cfg_val["fee_multiplier"].as_f64().unwrap(),
        slippage_ticks: cfg_val["slippage_ticks"].as_i64().unwrap(),
        latency_ns: (cfg_val["latency_ms"].as_f64().unwrap() * 1_000_000.0) as i64,
        sizing,
        mode: ExecutionMode::Bar,
        collect_series: true,
        accounting: Default::default(),
    };
    let inputs: Vec<SymbolInput<'_>> = persistent
        .iter()
        .map(|(inst, o, h, l, c, sig)| {
            SymbolInput::new(
                inst.clone(),
                o.as_slice(),
                h.as_slice(),
                l.as_slice(),
                c.as_slice(),
                sig.clone(),
            )
        })
        .collect();
    let out = run_bar_engine(&ts, inputs, &cfg).unwrap();
    let exp = &fx["expected"];
    let exp_eq = f64_vec(&exp["equity"]);
    assert_eq!(out.equity.len(), n, "{name}: equity length");
    assert_eq!(
        out.equity.len(),
        exp_eq.len(),
        "{name}: expected equity length"
    );
    for i in 0..n {
        assert_eq!(
            out.equity[i].to_bits(),
            exp_eq[i].to_bits(),
            "{name}: equity mismatch at bar {i}: got {} expected {}",
            out.equity[i],
            exp_eq[i]
        );
    }
    assert_eq!(
        out.total_init,
        exp["total_init"].as_f64().unwrap(),
        "{name}: total_init"
    );
    let exp_trades = exp["trades"].as_array().unwrap();
    assert_eq!(out.trades.len(), exp_trades.len(), "{name}: trade count");
    for (i, (got, want)) in out.trades.iter().zip(exp_trades.iter()).enumerate() {
        let symbol = want["symbol"].as_str().unwrap();
        assert_eq!(got.symbol, symbol, "{name}: trade {i} symbol");
        let side = if want["side"].as_str().unwrap() == "LONG" {
            1
        } else {
            -1
        };
        assert_eq!(got.side, side, "{name}: trade {i} side");
        assert_eq!(
            got.qty,
            want["quantity"].as_i64().unwrap(),
            "{name}: trade {i} qty"
        );
        assert_eq!(
            got.entry_ts_ns,
            want["entry_ts"].as_i64().unwrap(),
            "{name}: trade {i} entry_ts"
        );
        assert_eq!(
            got.exit_ts_ns,
            want["exit_ts"].as_i64().unwrap(),
            "{name}: trade {i} exit_ts"
        );
        assert_eq!(
            py_round(got.entry_price, 6),
            want["avg_px_open"].as_f64().unwrap(),
            "{name}: trade {i} entry price"
        );
        assert_eq!(
            py_round(got.exit_price, 6),
            want["avg_px_close"].as_f64().unwrap(),
            "{name}: trade {i} exit price"
        );
        assert_eq!(
            py_round(got.pnl_usd, 6),
            want["pnl_usd"].as_f64().unwrap(),
            "{name}: trade {i} pnl"
        );
        assert_eq!(
            got.synthetic,
            want["synthetic"].as_bool().unwrap(),
            "{name}: trade {i} synthetic"
        );
    }
}

#[test]
fn golden_single_symbol_fixtures_match_oracle() {
    let root = fixture_root();
    let mut entries: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.join("fixture.json").exists())
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "no golden fixtures found");
    for dir in entries {
        let path = dir.join("fixture.json");
        let text = fs::read_to_string(&path).unwrap();
        let fx: Value = serde_json::from_str(&text).unwrap();
        if fx["symbols"].as_array().unwrap().len() == 1 {
            run_fixture(&path);
        }
    }
}

#[test]
fn golden_multi_symbol_fixture_matches_oracle() {
    let path = fixture_root().join("multi_symbol").join("fixture.json");
    let text = fs::read_to_string(&path).unwrap();
    let fx: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(fx["symbols"].as_array().unwrap().len(), 2);
    run_fixture(&path);
}
