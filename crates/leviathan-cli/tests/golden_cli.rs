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
