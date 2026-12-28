//! CLI integration tests: rule golden fixture, exit codes, schema/inspect,
//! dry-run and real-data optional parity.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn resolve_env_path(root: &std::path::Path, value: &str) -> String {
    let p = PathBuf::from(value);
    if p.is_absolute() {
        value.to_string()
    } else {
        root.join(p).to_string_lossy().into_owned()
    }
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_leviathan")
}

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "leviathan-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn rule_golden_cli_matches_oracle() {
    let golden = repo_root().join("tests/golden/rule_cli");
    let out = tmp_dir("rule");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            golden.join("spec.json").to_str().unwrap(),
            "--data",
            golden.join("bars.parquet").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let expected: Value =
        serde_json::from_str(&fs::read_to_string(golden.join("expected.json")).unwrap()).unwrap();
    let exp_trades = expected["trades"].as_array().unwrap();
    assert_eq!(result["trades"].as_array().unwrap().len(), exp_trades.len());
    for (got, want) in result["trades"].as_array().unwrap().iter().zip(exp_trades) {
        for key in [
            "symbol",
            "side",
            "quantity",
            "entry_ts",
            "exit_ts",
            "avg_px_open",
            "avg_px_close",
            "pnl_usd",
            "synthetic",
        ] {
            assert_eq!(got[key], want[key], "trade field {key}");
        }
    }
    let exp_metrics: Value =
        serde_json::from_str(&fs::read_to_string(golden.join("expected_metrics.json")).unwrap())
            .unwrap();
    for (k, want) in exp_metrics.as_object().unwrap() {
        assert_eq!(&result["metrics"][k], want, "metric field {k}");
    }
    // Equity hash matches oracle f64 little-endian bytes.
    let exp_eq = expected["equity"].as_array().unwrap();
    let mut h = Sha256::new();
    for v in exp_eq {
        h.update(v.as_f64().unwrap().to_le_bytes());
    }
    assert_eq!(
        result["equity_sha256"].as_str().unwrap(),
        format!("{:x}", h.finalize())
    );
    // Parquet outputs exist and result schema basics hold.
    assert!(out.join("equity.parquet").exists());
    assert!(out.join("trades.parquet").exists());
    assert!(out.join("log.txt").exists());
    assert_eq!(result["engine"], "leviathan");
    assert_eq!(result["backend"], "leviathan");
    assert_eq!(result["verdict"], "PASS");
    // Read back the parquet files through leviathan-data in-process.
    let eq_rows = read_parquet_row_count(&out.join("equity.parquet"));
    assert_eq!(eq_rows, exp_eq.len());
    let _ = fs::remove_dir_all(&out);
}

fn read_parquet_row_count(path: &Path) -> usize {
    // Use the leviathan CLI inspect command to avoid depending on internal crates from the test.
    let out = Command::new(bin())
        .args(["inspect", "--data", path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    v["rows"].as_u64().unwrap() as usize
}

#[test]
fn invalid_spec_exits_3_and_dry_run_works() {
    let dir = tmp_dir("err");
    let bad = dir.join("bad.json");
    fs::write(&bad, r#"{"spec_version":1,"id":"x","unknown":1}"#).unwrap();
    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = Command::new(bin())
        .args([
            "run",
            "--spec",
            bad.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));

    let good = repo_root().join("tests/golden/rule_cli/spec.json");
    let out = Command::new(bin())
        .args([
            "run",
            "--spec",
            good.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["bars"], 300);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_failure_exits_2() {
    let dir = tmp_dir("gate");
    let mut spec: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("tests/golden/rule_cli/spec.json")).unwrap(),
    )
    .unwrap();
    spec["validation"]["gate_b"]["min_trades"] = serde_json::json!(1000);
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "validate",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["gate_b"]["status"], "FAIL");
    assert_eq!(result["verdict"], "FAIL");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn schema_and_inspect_commands_work() {
    for kind in ["spec", "output", "trade", "option"] {
        let out = Command::new(bin())
            .args(["schema", "--kind", kind])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "schema {kind}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(v["$schema"].is_string());
    }
    let out = Command::new(bin())
        .args(["schema", "--kind", "nope"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));

    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = Command::new(bin())
        .args(["inspect", "--data", data.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["format"], "parquet");
    assert_eq!(v["rows"], 300);
    assert_eq!(v["validated"], true);
}

#[test]
fn real_mesz24_20k_slice_matches_oracle_when_env_set() {
    let Ok(scid) = std::env::var("LEVIATHAN_REAL_SCID") else {
        eprintln!("LEVIATHAN_REAL_SCID not set; skipping optional real-data parity test");
        return;
    };
    let root = repo_root();
    let spec = root.join("tests/real_data/mesz24_spec.json");
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/mesz24_20k_expected.json")).unwrap(),
    )
    .unwrap();
    let out = tmp_dir("mesz24");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &scid,
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["equity_sha256"], expected["eq_sha256"]);
    assert_eq!(result["n_trades"], 274);
    let exp_metrics: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/mesz24_20k_metrics.json")).unwrap(),
    )
    .unwrap();
    for (k, want) in exp_metrics.as_object().unwrap() {
        assert_eq!(&result["metrics"][k], want, "mesz24 metric field {k}");
    }
    let exp_trades = expected["trades"].as_array().unwrap();
    let got_trades = result["trades"].as_array().unwrap();
    assert_eq!(got_trades.len(), exp_trades.len());
    for (got, want) in got_trades.iter().zip(exp_trades) {
        for key in [
            "side",
            "quantity",
            "entry_ts",
            "exit_ts",
            "duration_s",
            "avg_px_open",
            "avg_px_close",
            "pnl_usd",
            "synthetic",
        ] {
            assert_eq!(got[key], want[key], "mesz24 trade field {key}");
        }
    }
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn tick_execution_runs_on_scid_tick_stream() {
    let dir = tmp_dir("tick");
    // Synthetic .scid for test purposes only (never used for research claims).
    let base_us = 2_209_161_600_000_000i64 + 1_700_000_000_000_000i64;
    let mut bytes = vec![0u8; 56];
    bytes[0..4].copy_from_slice(b"SCID");
    bytes[4..8].copy_from_slice(&56u32.to_le_bytes());
    bytes[8..12].copy_from_slice(&40u32.to_le_bytes());
    bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
    let n = 80usize;
    for i in 0..n {
        let t = base_us + (i as i64) * 1_000_000; // 1s records
        let px = 100.0 + ((i % 7) as f32) * 0.25;
        let o = px - 0.25;
        let h = px + 0.25;
        let l = px - 0.25;
        let c = px;
        let mut r = vec![0u8; 40];
        r[0..8].copy_from_slice(&t.to_le_bytes());
        for (j, v) in [o, h, l, c].iter().enumerate() {
            r[8 + j * 4..12 + j * 4].copy_from_slice(&v.to_le_bytes());
        }
        r[28..32].copy_from_slice(&10u32.to_le_bytes());
        bytes.extend(r);
    }
    let scid = dir.join("synthetic.scid");
    fs::write(&scid, &bytes).unwrap();
    let spec = serde_json::json!({
        "spec_version": 1,
        "id": "tick-test",
        "symbols": ["MNQ"],
        "timeframe": "1s",
        "rules": {
            "long_entry": "close > open and bar_index % 5 == 0",
            "short_entry": "close < open and bar_index % 7 == 0",
            "long_exit": "bar_index % 11 == 0",
            "short_exit": "bar_index % 13 == 0"
        },
        "costs": {"fee_per_side_usd": 0.0, "slippage_ticks": 0},
        "risk": {"stop_ticks": 4, "target_ticks": 8, "sizing": {"mode": "fixed_contracts", "contracts": 1}},
        "execution": {"mode": "tick", "latency_ms": 0.0},
        "backtest": {"init_cash": 100000.0, "full_sample": true}
    });
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            scid.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["execution"], "ticks");
    assert!(result["n_trades"].as_u64().unwrap() > 0);
    assert!(result["metrics"]["net_return_pct"].is_number());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn options_mode_settles_positions_from_real_underlying_data() {
    let dir = tmp_dir("options");
    let opts = serde_json::json!({
        "positions": [{
            "contract": {
                "symbol": "MNQ_C_105", "underlying": "MNQ", "strike": 105.0,
                "expiry_ns": 1_700_000_000_000_000_000i64, "right": "call",
                "multiplier": 2.0, "exercise_style": "european", "settlement_type": "cash"
            },
            "qty": 2.0, "avg_price": 1.25
        }]
    });
    let opts_path = dir.join("options.json");
    fs::write(&opts_path, serde_json::to_string(&opts).unwrap()).unwrap();
    let spec = serde_json::json!({
        "spec_version": 1, "id": "opt-test", "symbols": ["MNQ"], "timeframe": "1s",
        "rules": {"long_entry": "close > 0"},
        "execution": {"mode": "options"},
        "backtest": {"init_cash": 100000.0, "full_sample": true}
    });
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--options",
            opts_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["execution"], "options");
    assert!(result["settlement_underlying_price"].as_f64().unwrap() > 0.0);
    assert!(result["total_pnl_usd"].is_number());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l2_mode_replays_depth_features_and_fails_closed_without_depth() {
    let dir = tmp_dir("l2");
    let golden = repo_root().join("tests/golden/rule_cli");
    // Synthetic .depth for test only: bid/ask ladder per second aligned with bars.parquet.
    let offset_us = 2_209_161_600_000_000i64;
    let base_ns = 1_700_000_000_000_000_000i64;
    let mut depth = vec![0u8; 64];
    for i in 0..300i64 {
        let ts_us = offset_us + (base_ns / 1000) + i * 1_000_000 + 500_000;
        let push = |bytes: &mut Vec<u8>, ts_us: i64, cmd: u8, price: f32, qty: u32| {
            let mut r = vec![0u8; 24];
            r[0..8].copy_from_slice(&ts_us.to_le_bytes());
            r[8] = cmd;
            r[12..16].copy_from_slice(&price.to_le_bytes());
            r[16..20].copy_from_slice(&qty.to_le_bytes());
            bytes.extend(r);
        };
        let bid_qty = 10 + (i as u32 % 5) * 3;
        push(&mut depth, ts_us, 1, 0.0, 0); // clear
        push(&mut depth, ts_us, 2, 100.0, bid_qty);
        push(&mut depth, ts_us, 3, 100.25, 10);
    }
    let depth_path = dir.join("synthetic.depth");
    fs::write(&depth_path, &depth).unwrap();
    let spec = serde_json::json!({
        "spec_version": 1, "id": "l2-test", "symbols": ["MNQ"], "timeframe": "1s",
        "features": ["obi", "depth_imbalance", "ofi"],
        "rules": {
            "long_entry": "obi > 0 and bar_index % 17 == 0",
            "short_entry": "obi < 0 and bar_index % 23 == 0",
            "long_exit": "bar_index % 97 == 0",
            "short_exit": "bar_index % 101 == 0"
        },
        "costs": {"fee_per_side_usd": 0.94, "slippage_ticks": 1},
        "risk": {"stop_ticks": 20, "target_ticks": 40},
        "execution": {"mode": "l2", "latency_ms": 2.0},
        "backtest": {"init_cash": 100000.0, "full_sample": true}
    });
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            golden.join("bars.parquet").to_str().unwrap(),
            "--depth",
            depth_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["execution"], "l2");
    assert!(result["n_trades"].as_u64().unwrap() > 0);

    // Missing --depth fails closed with exit 3.
    let out_bad = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            golden.join("bars.parquet").to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .output()
        .unwrap();
    assert_eq!(out_bad.status.code(), Some(3));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn real_mesz24_tick_20k_matches_legacy_oracle_when_env_set() {
    let Ok(scid) = std::env::var("LEVIATHAN_REAL_SCID") else {
        eprintln!("LEVIATHAN_REAL_SCID not set; skipping optional real tick parity test");
        return;
    };
    let root = repo_root();
    let spec = root.join("tests/real_data/mesz24_tick_spec.json");
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/mesz24_tick_20k_expected.json")).unwrap(),
    )
    .unwrap();
    let out = tmp_dir("mesz24-tick");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &scid,
            "--limit",
            "20000",
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["execution"], "ticks");
    assert_eq!(result["bars"], 13240);
    let exp_trades = expected["trades"].as_array().unwrap();
    let got_trades = result["trades"].as_array().unwrap();
    assert_eq!(got_trades.len(), exp_trades.len());
    assert_eq!(got_trades.len(), 3705);
    for (i, (got, want)) in got_trades.iter().zip(exp_trades).enumerate() {
        for key in [
            "side",
            "quantity",
            "entry_ts",
            "exit_ts",
            "duration_s",
            "avg_px_open",
            "avg_px_close",
            "pnl_usd",
            "synthetic",
        ] {
            assert_eq!(got[key], want[key], "tick trade {i} field {key}");
        }
    }
    for (k, want) in expected["metrics"].as_object().unwrap() {
        if k == "per_symbol" || k == "initial_cash_total_usd" || k == "net_pnl_usd" {
            continue;
        }
        assert_eq!(&result["metrics"][k], want, "tick metric field {k}");
    }
    assert_eq!(result["equity_end"], expected["equity_end"]);
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn tick_wave_golden_matches_legacy_rust_ticks_oracle() {
    let golden = repo_root().join("tests/golden/tick_wave");
    let out = tmp_dir("tick-wave");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            golden.join("spec.json").to_str().unwrap(),
            "--data",
            golden.join("tick.scid").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let expected: Value =
        serde_json::from_str(&fs::read_to_string(golden.join("expected.json")).unwrap()).unwrap();
    assert_eq!(result["execution"], "ticks");
    assert_eq!(result["bars"], expected["bars"]);
    let got_trades = result["trades"].as_array().unwrap();
    let exp_trades = expected["trades"].as_array().unwrap();
    assert_eq!(got_trades.len(), exp_trades.len());
    assert_eq!(got_trades.len(), 11);
    for (i, (got, want)) in got_trades.iter().zip(exp_trades).enumerate() {
        for key in [
            "side",
            "quantity",
            "entry_ts",
            "exit_ts",
            "duration_s",
            "avg_px_open",
            "avg_px_close",
            "pnl_usd",
            "synthetic",
        ] {
            assert_eq!(got[key], want[key], "tick-wave trade {i} field {key}");
        }
    }
    for (k, want) in expected["metrics"].as_object().unwrap() {
        if k == "per_symbol" || k == "initial_cash_total_usd" || k == "net_pnl_usd" {
            continue;
        }
        assert_eq!(&result["metrics"][k], want, "tick-wave metric {k}");
    }
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn options_quote_replay_computes_iv_greeks_and_mid_pnl() {
    let dir = tmp_dir("options-quotes");
    let opts = serde_json::json!({
        "pricing": {"rate": 0.04, "dividend_yield": 0.0},
        "quotes": [
            {"ts_ns": 1_700_000_000_500_000_000i64, "symbol": "MNQ_C_105", "bid": 10.0, "ask": 12.0, "underlying_price": 101.0},
            {"ts_ns": 1_700_000_001_500_000_000i64, "symbol": "MNQ_C_105", "bid": 4.6, "ask": 4.8, "underlying_price": 102.0}
        ],
        "positions": [{
            "contract": {
                "symbol": "MNQ_C_105", "underlying": "MNQ", "strike": 105.0,
                "expiry_ns": 1_702_592_001_500_000_000i64, "right": "call",
                "multiplier": 2.0, "exercise_style": "european", "settlement_type": "cash"
            },
            "qty": 2.0, "avg_price": 1.25
        }]
    });
    let opts_path = dir.join("options.json");
    fs::write(&opts_path, serde_json::to_string(&opts).unwrap()).unwrap();
    let spec = serde_json::json!({
        "spec_version": 1, "id": "opt-quotes-test", "symbols": ["MNQ"], "timeframe": "1s",
        "rules": {"long_entry": "close > 0"},
        "execution": {"mode": "options"},
        "backtest": {"init_cash": 100000.0, "full_sample": true}
    });
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--options",
            opts_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["quotes_mode"], true);
    let pos = &result["positions"][0];
    let rep = &pos["quote_replay"];
    assert_eq!(rep["quotes"], 2);
    assert_eq!(rep["last_mid"], 4.7);
    assert_eq!(rep["mid_pnl_usd"], 13.8);
    assert!(rep["implied_vol"].as_f64().unwrap() > 0.0);
    assert!(rep["model_price"].is_number());
    assert!(rep["greeks"]["delta"].is_number());
    assert_eq!(result["total_mid_pnl_usd"], 13.8);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn walk_forward_param_grid_selects_per_fold_and_reports_params() {
    let golden = repo_root().join("tests/golden/walk_forward");
    let out = tmp_dir("wf-grid");
    let status = Command::new(bin())
        .args([
            "validate",
            "--spec",
            golden.join("spec.json").to_str().unwrap(),
            "--data",
            golden.join("bars.parquet").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let wf = &result["walk_forward"];
    assert_eq!(wf["selection_source"], "train_fold_grid");
    let folds = wf["folds"].as_array().unwrap();
    assert_eq!(folds.len(), 2);
    for f in folds {
        assert!(f["selected_params"]["thr"].is_number());
        assert!(f["train_bars"].as_u64().unwrap() > 0);
        assert!(f["test_bars"].as_u64().unwrap() > 0);
    }
    assert!(wf["combined_oos_metrics"]["trades"].as_u64().is_some());
    let pbo = &result["pbo"];
    assert_eq!(pbo["source"], "walk_forward_param_grid");
    assert_eq!(pbo["n_grid_configs"], 2);
    assert_eq!(pbo["n_strategies"], 2);
    assert!(pbo["pbo"].is_number());
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn real_binance_l2_depth_validation_when_env_set() {
    let Ok(depth) = std::env::var("LEVIATHAN_REAL_L2_DEPTH") else {
        eprintln!("LEVIATHAN_REAL_L2_DEPTH not set; skipping optional real L2 validation test");
        return;
    };
    let Ok(bars) = std::env::var("LEVIATHAN_REAL_L2_BARS") else {
        eprintln!("LEVIATHAN_REAL_L2_BARS not set; skipping optional real L2 validation test");
        return;
    };
    let root = repo_root();
    let spec = root.join("tests/real_data/btcusdt_l2_spec.json");
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/btcusdt_l2_expected.json")).unwrap(),
    )
    .unwrap();
    let inspected = Command::new(bin())
        .args(["inspect", "--data", &depth, "--json"])
        .output()
        .unwrap();
    assert_eq!(inspected.status.code(), Some(0));
    let inspect_json: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(inspect_json["format"], "depth");
    assert_eq!(
        inspect_json["count"].as_u64().unwrap(),
        expected["depth_records"].as_u64().unwrap()
    );
    let out = tmp_dir("real-l2");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &bars,
            "--depth",
            &depth,
            "--price-multiplier",
            "0.01",
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["execution"], "l2");
    assert_eq!(result["n_trades"], expected["expected"]["n_trades"]);
    assert_eq!(result["verdict"], expected["expected"]["verdict"]);
    assert!(
        (result["equity_end"].as_f64().unwrap()
            - expected["expected"]["equity_end"].as_f64().unwrap())
        .abs()
            < 1e-6
    );
    let out2 = tmp_dir("real-l2-liq");
    let status2 = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &bars,
            "--depth",
            &depth,
            "--price-multiplier",
            "0.01",
            "--liquidity-consumption",
            "--queue-position",
            "--out",
            out2.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status2.code(), Some(0));
    let result2: Value =
        serde_json::from_str(&fs::read_to_string(out2.join("result.json")).unwrap()).unwrap();
    let exp2 = &expected["expected"]["liquidity_consumption_queue_position"];
    assert_eq!(result2["n_trades"], exp2["n_trades"]);
    assert!(
        (result2["equity_end"].as_f64().unwrap() - exp2["equity_end"].as_f64().unwrap()).abs()
            < 1e-6
    );
    let _ = fs::remove_dir_all(&out);
    let _ = fs::remove_dir_all(&out2);
}

#[test]
fn real_binance_options_validation_when_env_set() {
    let Ok(options) = std::env::var("LEVIATHAN_REAL_OPTIONS_JSON") else {
        eprintln!("LEVIATHAN_REAL_OPTIONS_JSON not set; skipping optional real options test");
        return;
    };
    let Ok(bars) = std::env::var("LEVIATHAN_REAL_OPTIONS_BARS") else {
        eprintln!("LEVIATHAN_REAL_OPTIONS_BARS not set; skipping optional real options test");
        return;
    };
    let root = repo_root();
    let spec = root.join("tests/real_data/btcusdt_options_spec.json");
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/btcusdt_options_expected.json")).unwrap(),
    )
    .unwrap();
    let out = tmp_dir("real-options");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &bars,
            "--options",
            &options,
            "--out",
            out.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let exp = &expected["expected"];
    assert_eq!(result["quotes_mode"], true);
    assert_eq!(result["execution"], "options");
    assert!(
        (result["total_mid_pnl_usd"].as_f64().unwrap()
            - exp["total_mid_pnl_usd"].as_f64().unwrap())
        .abs()
            < 1e-6
    );
    assert!(
        (result["settlement_underlying_price"].as_f64().unwrap()
            - exp["settlement_underlying_price"].as_f64().unwrap())
        .abs()
            < 1e-6
    );
    let positions = result["positions"].as_array().unwrap();
    assert_eq!(
        positions.len(),
        expected["positions"].as_array().unwrap().len()
    );
    let cmp = expected["comparison_vs_binance_mark"].as_object().unwrap();
    for p in positions {
        let sym = p["symbol"].as_str().unwrap();
        let rep = &p["quote_replay"];
        assert_eq!(rep["quotes"], expected["quotes_per_position"]);
        let iv = rep["implied_vol"].as_f64().unwrap();
        assert!(iv > 0.3 && iv < 0.9, "{sym}: implied_vol {iv}");
        let mid = rep["last_mid"].as_f64().unwrap();
        let model = rep["model_price"].as_f64().unwrap();
        assert!((model - mid).abs() < 1e-3, "{sym}: model mid error");
        let c = &cmp[sym];
        let delta = rep["greeks"]["delta"].as_f64().unwrap();
        let mark_delta = c["binance_mark_delta"].as_f64().unwrap();
        assert!(
            (delta - mark_delta).abs() < 0.02,
            "{sym}: delta {delta} vs Binance mark {mark_delta}"
        );
        let gamma = rep["greeks"]["gamma"].as_f64().unwrap();
        let mark_gamma = c["binance_mark_gamma"].as_f64().unwrap();
        assert!(
            (gamma - mark_gamma).abs() / mark_gamma < 0.05,
            "{sym}: gamma mismatch"
        );
        let vega = rep["greeks"]["vega"].as_f64().unwrap();
        let mark_vega = c["binance_mark_vega_per_1pct_vol"].as_f64().unwrap() * 100.0;
        assert!(
            (vega - mark_vega).abs() / mark_vega < 0.05,
            "{sym}: vega mismatch"
        );
    }
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn options_chain_and_trade_adapters_with_exercise_assignment() {
    let dir = tmp_dir("options-chain-trades");
    let expiry = 1_700_000_900_000_000_000i64;
    let chain_csv = format!(
        "ts_ns,symbol,underlying,strike,expiry_ns,right,multiplier,exercise_style,settlement_type,bid,ask,underlying_price,qty,avg_price,futures_style\n\
         {t1},BTC_C_50,BTC,50,{expiry},call,1.0,european,physical,54,56,102,2.0,5.0,false\n\
         {t2},BTC_C_50,BTC,50,{expiry},call,1.0,european,physical,55,57,103,,,false\n\
         {t1},BTC_P_200,BTC,200,{expiry},put,1.0,european,cash,98,102,102,,,false\n\
         {t2},BTC_C_10000,BTC,10000,{expiry},call,1.0,american,cash,0.5,1.0,103,1.0,0.8,false\n",
        t1 = 1_700_000_000_500_000_000i64,
        t2 = 1_700_000_001_500_000_000i64
    );
    let chain_path = dir.join("chain.csv");
    fs::write(&chain_path, chain_csv).unwrap();
    let trades_csv = "\
ts_ns,symbol,price,quantity,side\n\
1700000000500000000,BTC_P_200,90,2,buy\n\
1700000000600000000,BTC_P_200,102,1,buy\n\
1700000000700000000,BTC_P_200,100,1,sell\n";
    let trades_path = dir.join("trades.csv");
    fs::write(&trades_path, trades_csv).unwrap();
    let spec = serde_json::json!({
        "spec_version": 1, "id": "opt-chain-test", "symbols": ["MNQ"], "timeframe": "1s",
        "rules": {"long_entry": "close > 0"},
        "execution": {"mode": "options"},
        "backtest": {"init_cash": 100000.0, "full_sample": true}
    });
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--options-chain",
            chain_path.to_str().unwrap(),
            "--options-trades",
            trades_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["quotes_mode"], true);
    assert_eq!(result["options_chain_rows"], 4);
    assert_eq!(result["options_trade_rows"], 3);
    let positions = result["positions"].as_array().unwrap();
    assert_eq!(positions.len(), 3);
    let by_sym = |sym: &str| positions.iter().find(|p| p["symbol"] == sym).unwrap();
    let call = by_sym("BTC_C_50");
    assert_eq!(call["qty"], 2.0);
    assert_eq!(call["exercise_action"], "exercised");
    assert_eq!(call["cash_settled"], false);
    assert_eq!(call["underlying_delivery_qty"], 2.0);
    assert!(call["settlement_cash_flow_usd"].as_f64().unwrap() < 0.0);
    let put = by_sym("BTC_P_200");
    assert_eq!(put["qty"], 2.0);
    assert!((put["avg_price"].as_f64().unwrap() - 94.0).abs() < 1e-12);
    assert_eq!(put["exercise_action"], "exercised");
    assert_eq!(put["cash_settled"], true);
    assert_eq!(put["underlying_delivery_qty"], 0.0);
    let otm = by_sym("BTC_C_10000");
    assert_eq!(otm["exercise_action"], "expired");
    // JSON chain + JSONL trades should parse equivalently.
    let chain_json = serde_json::json!({
        "chain": [
            {
                "ts_ns": 1_700_000_000_500_000_000i64, "symbol": "BTC_C_50", "underlying": "BTC",
                "strike": 50.0, "expiry_ns": expiry, "right": "call", "multiplier": 1.0,
                "exercise_style": "european", "settlement_type": "physical", "bid": 54.0, "ask": 56.0,
                "underlying_price": 102.0, "qty": 2.0, "avg_price": 5.0
            },
            {
                "ts_ns": 1_700_000_001_500_000_000i64, "symbol": "BTC_C_50", "underlying": "BTC",
                "strike": 50.0, "expiry_ns": expiry, "right": "call", "multiplier": 1.0,
                "exercise_style": "european", "settlement_type": "physical", "bid": 55.0, "ask": 57.0,
                "underlying_price": 103.0
            }
        ]
    });
    let chain_json_path = dir.join("chain.json");
    fs::write(
        &chain_json_path,
        serde_json::to_string(&chain_json).unwrap(),
    )
    .unwrap();
    let out2 = dir.join("out_json");
    let status2 = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--options-chain",
            chain_json_path.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status2.code(), Some(0));
    let result2: Value =
        serde_json::from_str(&fs::read_to_string(out2.join("result.json")).unwrap()).unwrap();
    assert_eq!(result2["positions"][0]["exercise_action"], "exercised");
    assert_eq!(result2["positions"][0]["underlying_delivery_qty"], 2.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn options_early_exercise_policy_exercises_deep_itm_american_put() {
    let dir = tmp_dir("options-early");
    let expiry = 1_700_000_000_000_000_000i64 + 90 * 86_400 * 1_000_000_000;
    let opts = serde_json::json!({
        "pricing": {"rate": 0.04, "dividend_yield": 0.0, "use_american": true},
        "exercise": {"early_exercise": true, "vol": 0.2, "steps": 200},
        "quotes": [
            {"ts_ns": 1_700_000_000_500_000_000i64, "symbol": "MNQ_P_200",
             "bid": 96.0, "ask": 97.0, "underlying_price": 103.5}
        ],
        "positions": [{
            "contract": {
                "symbol": "MNQ_P_200", "underlying": "MNQ", "strike": 200.0,
                "expiry_ns": expiry, "right": "put", "multiplier": 1.0,
                "exercise_style": "american", "settlement_type": "cash"
            },
            "qty": 1.0, "avg_price": 90.0
        }]
    });
    let opts_path = dir.join("options.json");
    fs::write(&opts_path, serde_json::to_string(&opts).unwrap()).unwrap();
    let spec = serde_json::json!({
        "spec_version": 1, "id": "opt-early-test", "symbols": ["MNQ"], "timeframe": "1s",
        "rules": {"long_entry": "close > 0"},
        "execution": {"mode": "options"},
        "backtest": {"init_cash": 100000.0, "full_sample": true}
    });
    let spec_path = dir.join("spec.json");
    fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();
    let data = repo_root().join("tests/golden/rule_cli/bars.parquet");
    let out = dir.join("out");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec_path.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--options",
            opts_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["early_exercise"], true);
    assert_eq!(result["positions"][0]["exercise_action"], "exercised_early");
    assert!(result["positions"][0]["pnl_usd"].as_f64().unwrap() > 0.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn real_cme_esz5_l2_validation_when_env_set() {
    let root = repo_root();
    let Ok(depth_env) = std::env::var("LEVIATHAN_REAL_CME_L2_DEPTH") else {
        eprintln!("LEVIATHAN_REAL_CME_L2_DEPTH not set; skipping optional real CME L2 test");
        return;
    };
    let Ok(bars_env) = std::env::var("LEVIATHAN_REAL_CME_L2_BARS") else {
        eprintln!("LEVIATHAN_REAL_CME_L2_BARS not set; skipping optional real CME L2 test");
        return;
    };
    let depth = resolve_env_path(&root, &depth_env);
    let bars = resolve_env_path(&root, &bars_env);
    let spec = root.join("tests/real_data/cme_esz5_l2_spec.json");
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/cme_esz5_l2_expected.json")).unwrap(),
    )
    .unwrap();
    let inspected = Command::new(bin())
        .args(["inspect", "--data", &depth, "--json"])
        .output()
        .unwrap();
    assert_eq!(inspected.status.code(), Some(0));
    let inspect_json: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(
        inspect_json["count"].as_u64().unwrap(),
        expected["source"]["depth_records"].as_u64().unwrap()
    );
    let out = tmp_dir("cme-real-l2");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &bars,
            "--depth",
            &depth,
            "--price-multiplier",
            "0.01",
            "--out",
            out.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let exp = &expected["expected"];
    assert_eq!(result["execution"], "l2");
    assert_eq!(result["n_trades"], exp["n_trades"]);
    assert_eq!(result["verdict"], exp["verdict"]);
    assert!(
        (result["equity_end"].as_f64().unwrap() - exp["equity_end"].as_f64().unwrap()).abs() < 1e-6
    );
    let out2 = tmp_dir("cme-real-l2-liq");
    let status2 = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &bars,
            "--depth",
            &depth,
            "--price-multiplier",
            "0.01",
            "--liquidity-consumption",
            "--queue-position",
            "--out",
            out2.to_str().unwrap(),
            "--no-cache",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status2.code(), Some(0));
    let result2: Value =
        serde_json::from_str(&fs::read_to_string(out2.join("result.json")).unwrap()).unwrap();
    let exp2 = &exp["liquidity_consumption_queue_position"];
    assert_eq!(result2["n_trades"], exp2["n_trades"]);
    assert!(
        (result2["equity_end"].as_f64().unwrap() - exp2["equity_end"].as_f64().unwrap()).abs()
            < 1e-6
    );
    let _ = fs::remove_dir_all(&out);
    let _ = fs::remove_dir_all(&out2);
}

#[test]
fn real_cme_esz5_options_validation_when_env_set() {
    let root = repo_root();
    let Ok(options_env) = std::env::var("LEVIATHAN_REAL_CME_OPTIONS_JSON") else {
        eprintln!(
            "LEVIATHAN_REAL_CME_OPTIONS_JSON not set; skipping optional real CME options test"
        );
        return;
    };
    let Ok(bars_env) = std::env::var("LEVIATHAN_REAL_CME_OPTIONS_BARS") else {
        eprintln!(
            "LEVIATHAN_REAL_CME_OPTIONS_BARS not set; skipping optional real CME options test"
        );
        return;
    };
    let options = resolve_env_path(&root, &options_env);
    let bars = resolve_env_path(&root, &bars_env);
    let spec = root.join("tests/real_data/cme_esz5_options_spec.json");
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(root.join("tests/real_data/cme_esz5_options_expected.json")).unwrap(),
    )
    .unwrap();
    let out = tmp_dir("cme-real-options");
    let status = Command::new(bin())
        .args([
            "run",
            "--spec",
            spec.to_str().unwrap(),
            "--data",
            &bars,
            "--options",
            &options,
            "--out",
            out.to_str().unwrap(),
            "--quiet",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let result: Value =
        serde_json::from_str(&fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let exp = &expected["expected"];
    assert_eq!(result["quotes_mode"], true);
    assert_eq!(result["execution"], "options");
    assert!(
        (result["total_mid_pnl_usd"].as_f64().unwrap()
            - exp["total_mid_pnl_usd"].as_f64().unwrap())
        .abs()
            < 1e-6
    );
    assert!(
        (result["settlement_underlying_price"].as_f64().unwrap()
            - exp["settlement_underlying_price"].as_f64().unwrap())
        .abs()
            < 1e-6
    );
    let positions = result["positions"].as_array().unwrap();
    assert_eq!(positions.len(), 4);
    let exp_pos = exp["positions"].as_object().unwrap();
    for p in positions {
        let sym = p["symbol"].as_str().unwrap();
        let rep = &p["quote_replay"];
        let e = &exp_pos[sym];
        assert_eq!(rep["quotes"], e["quotes"]);
        let iv = rep["implied_vol"].as_f64().unwrap();
        assert!(
            (iv - e["implied_vol"].as_f64().unwrap()).abs() < 1e-5,
            "{sym} IV"
        );
        let mid = rep["last_mid"].as_f64().unwrap();
        let model = rep["model_price"].as_f64().unwrap();
        assert!((model - mid).abs() < 1e-4, "{sym} model/mid");
        let delta = rep["greeks"]["delta"].as_f64().unwrap();
        assert!(
            (delta - e["delta"].as_f64().unwrap()).abs() < 1e-4,
            "{sym} delta"
        );
        let gamma = rep["greeks"]["gamma"].as_f64().unwrap();
        assert!(
            (gamma - e["gamma"].as_f64().unwrap()).abs() < 1e-9,
            "{sym} gamma"
        );
        let vega = rep["greeks"]["vega"].as_f64().unwrap();
        assert!(
            (vega - e["vega"].as_f64().unwrap()).abs() < 1e-3,
            "{sym} vega"
        );
    }
    let _ = fs::remove_dir_all(&out);
}
