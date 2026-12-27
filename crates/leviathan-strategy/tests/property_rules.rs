//! Property-style randomized tests for rule parsing/evaluation and spec parsing.

use leviathan_strategy::{compile_rule, StrategySpec};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[(self.next() as usize) % xs.len()]
    }
}

#[test]
fn random_rule_expressions_never_panic() {
    let cols = [
        "close", "open", "high", "low", "volume", "sma_20", "ema_9", "atr_14",
    ];
    let ops = ["+", "-", "*", ">", "<", ">=", "<=", "==", "!="];
    let funcs = ["abs", "sqrt", "sign", "nan_to_num"];
    let mut rng = Rng(42);
    let n = 32usize;
    for _ in 0..300 {
        let mut expr = String::new();
        let terms = 1 + (rng.next() as usize % 3);
        for t in 0..terms {
            if t > 0 {
                expr.push_str(if rng.next().is_multiple_of(2) {
                    " and "
                } else {
                    " or "
                });
            }
            let kind = rng.next() % 4;
            match kind {
                0 => {
                    expr.push_str(&format!(
                        "{} {} {}",
                        rng.pick(&cols),
                        rng.pick(&ops),
                        (rng.next() % 50) as i64
                    ));
                }
                1 => {
                    expr.push_str(&format!(
                        "{}({}) {} {}",
                        rng.pick(&funcs),
                        rng.pick(&cols),
                        rng.pick(&ops),
                        (rng.next() % 10) as i64
                    ));
                }
                2 => {
                    expr.push_str(&format!(
                        "({} * 2 {} {})",
                        rng.pick(&cols),
                        rng.pick(&ops),
                        rng.pick(&cols)
                    ));
                }
                _ => {
                    expr.push_str(&format!(
                        "{} if {} > {} else {}",
                        rng.pick(&cols),
                        rng.pick(&cols),
                        (rng.next() % 5) as i64,
                        (rng.next() % 5) as i64
                    ));
                }
            }
        }
        let bc = compile_rule(&expr).unwrap_or_else(|e| panic!("valid expr {expr:?}: {e}"));
        let mut table = std::collections::BTreeMap::new();
        let v: Vec<f64> = (0..n).map(|i| 100.0 + (i as f64) * 0.5).collect();
        for c in cols {
            table.insert(c.to_string(), v.clone());
        }
        let out = bc
            .eval_mask(&table, &std::collections::BTreeMap::new(), n)
            .unwrap_or_else(|e| panic!("eval {expr:?}: {e}"));
        assert_eq!(out.len(), n);
        assert!(out.iter().all(|&x| x == 0 || x == 1));
    }
}

#[test]
fn malformed_rules_fail_closed() {
    let bad = [
        "",
        "close >",
        "((close",
        "close && open",
        "unknown_func(close)",
        "close if open else",
        "__import__('os')",
        "close > open extra",
        "1 / 0", // parses; evaluated below should not panic
    ];
    for expr in &bad[..8] {
        assert!(compile_rule(expr).is_err(), "expected error for {expr:?}");
    }
    // Division by zero produces inf without panic and final mask is 0/1.
    let bc = compile_rule("1 / 0 > 0").unwrap();
    let out = bc
        .eval_mask(
            &std::collections::BTreeMap::new(),
            &std::collections::BTreeMap::new(),
            2,
        )
        .unwrap();
    assert_eq!(out.len(), 2);
}

#[test]
fn spec_random_invalid_shapes_rejected() {
    let base = r#"{"spec_version":1,"id":"x","symbols":["MNQ"],"timeframe":"1s","rules":{"long_entry":"close > open"}}"#;
    assert!(StrategySpec::from_json_str(base).is_ok());
    for field in ["unknown", "extra", "foo"] {
        let bad = format!(
            r#"{{"spec_version":1,"id":"x","symbols":["MNQ"],"timeframe":"1s","rules":{{"long_entry":"close > open"}},"{field}":1}}"#
        );
        assert!(StrategySpec::from_json_str(&bad).is_err());
    }
    for bad in [
        r#"{"spec_version":2,"id":"x","symbols":["MNQ"],"rules":{"long_entry":"close > open"}}"#,
        r#"{"spec_version":1,"id":"","symbols":["MNQ"],"rules":{"long_entry":"close > open"}}"#,
        r#"{"spec_version":1,"id":"x","symbols":[],"rules":{"long_entry":"close > open"}}"#,
        r#"{"spec_version":1,"id":"x","symbols":["MNQ"],"rules":{}}"#,
        r#"{"spec_version":1,"id":"x","symbols":["MNQ"],"rules":{"long_entry":"close > open"},"execution":{"mode":"weird"}}"#,
    ] {
        assert!(
            StrategySpec::from_json_str(bad).is_err(),
            "should reject {bad}"
        );
    }
}
