//! Bridge parity over all Stage 2 golden fixtures (single and multi symbol).

use std::fs;
use std::path::PathBuf;

use leviathan_bridge::{run_stage2, SizingCfg, Stage2Input, Stage2SymbolInput};
use leviathan_core::py_round;
use serde_json::Value;

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("golden")
}

fn int_bool(v: &Value) -> Vec<u8> {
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

#[test]
fn bridge_matches_all_golden_fixtures() {
    let root = fixture_root();
    let mut checked = 0usize;
    for entry in fs::read_dir(&root).unwrap() {
        let case = entry.unwrap().path();
        let fx_path = case.join("fixture.json");
        if !fx_path.exists() {
            continue;
        }
        let fx: Value = serde_json::from_str(&fs::read_to_string(&fx_path).unwrap()).unwrap();
        let name = fx["name"].as_str().unwrap_or("fixture");
        let symbols_val = fx["symbols"].as_array().unwrap();
        let ts: Vec<i64> = symbols_val[0]["ts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect();
        let n = ts.len();
        let mut o: Vec<Vec<f64>> = Vec::new();
        let mut h: Vec<Vec<f64>> = Vec::new();
        let mut l: Vec<Vec<f64>> = Vec::new();
        let mut c: Vec<Vec<f64>> = Vec::new();
        let mut le: Vec<Vec<u8>> = Vec::new();
        let mut lx: Vec<Vec<u8>> = Vec::new();
        let mut se: Vec<Vec<u8>> = Vec::new();
        let mut sx: Vec<Vec<u8>> = Vec::new();
        let mut ticks: Vec<f64> = Vec::new();
        let mut tvals: Vec<f64> = Vec::new();
        let mut mults: Vec<f64> = Vec::new();
        let mut precs: Vec<i32> = Vec::new();
        let mut fees: Vec<f64> = Vec::new();
        for s in symbols_val {
            let sym = &s["signals"];
            o.push(f64_vec(&s["open"]));
            h.push(f64_vec(&s["high"]));
            l.push(f64_vec(&s["low"]));
            c.push(f64_vec(&s["close"]));
            le.push(int_bool(&sym["long_entry"]));
            lx.push(int_bool(&sym["long_exit"]));
            se.push(int_bool(&sym["short_entry"]));
            sx.push(int_bool(&sym["short_exit"]));
            ticks.push(s["tick_size"].as_f64().unwrap());
            tvals.push(s["tick_value"].as_f64().unwrap());
            mults.push(s["multiplier"].as_f64().unwrap());
            precs.push(s["price_precision"].as_i64().unwrap() as i32);
            fees.push(s["fee_per_side_usd"].as_f64().unwrap());
        }
        let mut inputs: Vec<Stage2SymbolInput<'_>> = Vec::new();
        for i in 0..symbols_val.len() {
            inputs.push(Stage2SymbolInput {
                open: &o[i],
                high: &h[i],
                low: &l[i],
                close: &c[i],
                le: &le[i],
                lx: &lx[i],
                se: &se[i],
                sx: &sx[i],
                tick: ticks[i],
                tick_value: tvals[i],
                multiplier: mults[i],
                precision: precs[i],
                fee_base: fees[i],
            });
        }
        let cfg = &fx["config"];
        let sz = &cfg["sizing"];
        let sizing = SizingCfg {
            risk_mode: sz["mode"].as_str().unwrap() == "risk_pct",
            contracts: sz["contracts"].as_i64().unwrap(),
            max_contracts: sz["max_contracts"].as_i64().unwrap(),
            risk_per_trade_pct: sz["value"].as_f64().unwrap_or(0.0),
        };
        let input = Stage2Input {
            ts: &ts,
            symbols: &inputs,
            stop_ticks: cfg["stop_ticks"].as_f64(),
            target_ticks: cfg["target_ticks"].as_f64(),
            init_cash: cfg["init_cash"].as_f64().unwrap(),
            fee_per_side: fees[0],
            fee_multiplier: cfg["fee_multiplier"].as_f64().unwrap(),
            slippage_ticks: cfg["slippage_ticks"].as_i64().unwrap(),
            latency_ns: (cfg["latency_ms"].as_f64().unwrap() * 1_000_000.0) as i64,
            sizing,
        };
        let out = run_stage2(&input).unwrap();
        let exp = &fx["expected"];
        let exp_eq = f64_vec(&exp["equity"]);
        assert_eq!(out.eq.len(), n, "{name}: equity length");
        for i in 0..n {
            assert_eq!(
                out.eq[i].to_bits(),
                exp_eq[i].to_bits(),
                "{name}: equity mismatch at bar {i}"
            );
        }
        assert_eq!(out.total_init, exp["total_init"].as_f64().unwrap());
        let exp_trades = exp["trades"].as_array().unwrap();
        assert_eq!(out.trades.len(), exp_trades.len(), "{name}: trade count");
        for (i, (got, want)) in out.trades.iter().zip(exp_trades.iter()).enumerate() {
            assert_eq!(
                got.symbol_idx,
                symbols_val
                    .iter()
                    .position(|s| s["symbol"] == want["symbol"])
                    .unwrap() as i32,
                "{name}: trade {i} symbol_idx"
            );
            let side = if want["side"].as_str().unwrap() == "LONG" {
                1
            } else {
                -1
            };
            assert_eq!(got.side, side, "{name}: trade {i} side");
            assert_eq!(got.qty, want["quantity"].as_i64().unwrap());
            assert_eq!(got.entry_ts, want["entry_ts"].as_i64().unwrap());
            assert_eq!(got.exit_ts, want["exit_ts"].as_i64().unwrap());
            assert_eq!(
                py_round(got.avg_px_open, 6),
                want["avg_px_open"].as_f64().unwrap()
            );
            assert_eq!(
                py_round(got.avg_px_close, 6),
                want["avg_px_close"].as_f64().unwrap()
            );
            assert_eq!(py_round(got.pnl_usd, 6), want["pnl_usd"].as_f64().unwrap());
            assert_eq!(got.synthetic != 0, want["synthetic"].as_bool().unwrap());
        }
        checked += 1;
    }
    assert!(checked >= 10, "expected golden fixtures, checked {checked}");
}
