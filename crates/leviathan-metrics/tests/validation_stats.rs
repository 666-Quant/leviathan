//! Golden parity tests for DSR and PBO/CSCV against the desk validation oracle.

use std::fs;
use std::path::PathBuf;

use leviathan_core::py_round;
use leviathan_metrics::{deflated_sharpe_ratio, pbo_cscv};
use serde_json::Value;

#[test]
fn validation_stats_match_oracle() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests/golden/validation_stats.json");
    let v: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let returns: Vec<f64> = v["dsr"]["returns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    for case in v["dsr"]["cases"].as_array().unwrap() {
        let n_trials = case["n_trials"].as_u64().unwrap() as usize;
        let sr_var = case["sr_variance"].as_f64().unwrap();
        let expected = case["expected"].as_f64().unwrap();
        let got = deflated_sharpe_ratio(&returns, n_trials, Some(sr_var)).unwrap();
        assert_eq!(
            py_round(got, 6),
            expected,
            "DSR mismatch for n_trials={n_trials} sr_var={sr_var}: got {got} expected {expected}"
        );
    }
    // PBO fixture is legacy N-strategies x T-days; transpose to time x strategies.
    let rows: Vec<Vec<f64>> = v["pbo"]["returns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect()
        })
        .collect();
    let n_strats = rows.len();
    let n_days = rows[0].len();
    let mut transposed = vec![vec![0.0f64; n_strats]; n_days];
    for s in 0..n_strats {
        for t in 0..n_days {
            transposed[t][s] = rows[s][t];
        }
    }
    let max_combos = v["pbo"]["max_combos"].as_u64().unwrap() as usize;
    let seed = v["pbo"]["seed"].as_u64().unwrap();
    let res = pbo_cscv(&transposed, max_combos, seed).unwrap();
    let exp = &v["pbo"]["expected"];
    assert_eq!(py_round(res.pbo, 6), exp["pbo"].as_f64().unwrap());
    assert_eq!(
        res.n_combinations,
        exp["n_splits"].as_u64().unwrap() as usize
    );
    assert_eq!(res.n_blocks, exp["s_blocks"].as_u64().unwrap() as usize);
    assert_eq!(res.n_strategies, exp["n_trials"].as_u64().unwrap() as usize);
    assert_eq!(
        py_round(res.median_oos_rank.unwrap(), 6),
        exp["median_oos_rank"].as_f64().unwrap()
    );
}
