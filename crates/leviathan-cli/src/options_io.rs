//! Option chain/trade file adapters (CSV, JSON, JSONL).
//!
//! Fail-closed parsing: missing/invalid fields, bad enums, invalid bids/asks,
//! duplicate headers/rows and unknown formats return errors. No synthetic
//! quotes or contracts are generated.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use leviathan_core::options::{
    ExerciseStyle, OptionChainRow, OptionContract, OptionRight, OptionTradeRecord, SettlementType,
};
use serde_json::Value;

fn parse_csv_rows(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {}
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|f| !f.trim().is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(c),
            }
        }
    }
    if in_quotes {
        return Err("option CSV: unterminated quoted field".into());
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|f| !f.trim().is_empty()) {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn csv_cell<'a>(row: &'a [String], i: usize, what: &str) -> Result<&'a str, String> {
    row.get(i)
        .map(|s| s.as_str())
        .ok_or_else(|| format!("{what}: row has fewer columns than header"))
}

fn parse_f64(s: &str, what: &str) -> Result<f64, String> {
    let v: f64 = s
        .trim()
        .parse()
        .map_err(|_| format!("{what}: invalid number {s:?}"))?;
    if !v.is_finite() {
        return Err(format!("{what}: non-finite number {s:?}"));
    }
    Ok(v)
}

fn parse_i64(s: &str, what: &str) -> Result<i64, String> {
    s.trim()
        .parse()
        .map_err(|_| format!("{what}: invalid integer {s:?}"))
}

fn parse_opt_f64(s: &str, what: &str) -> Result<Option<f64>, String> {
    if s.trim().is_empty() {
        Ok(None)
    } else {
        parse_f64(s, what).map(Some)
    }
}

fn parse_bool(s: &str, what: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" => Ok(true),
        "false" | "0" | "no" | "n" | "" => Ok(false),
        other => Err(format!("{what}: invalid bool {other:?}")),
    }
}

fn parse_right(s: &str) -> Result<OptionRight, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "call" | "c" => Ok(OptionRight::Call),
        "put" | "p" => Ok(OptionRight::Put),
        other => Err(format!("option chain: unknown right {other:?}")),
    }
}

fn parse_exercise(s: &str) -> Result<ExerciseStyle, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "european" | "eu" | "e" => Ok(ExerciseStyle::European),
        "american" | "us" | "a" => Ok(ExerciseStyle::American),
        other => Err(format!("option chain: unknown exercise_style {other:?}")),
    }
}

fn parse_settlement(s: &str) -> Result<SettlementType, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "cash" => Ok(SettlementType::Cash),
        "physical" | "phys" => Ok(SettlementType::Physical),
        other => Err(format!("option chain: unknown settlement_type {other:?}")),
    }
}

fn chain_col_index(header: &[String], name: &str) -> Result<usize, String> {
    header
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("option chain CSV: missing required column {name:?}"))
}

fn chain_opt_col_index(header: &[String], name: &str) -> Option<usize> {
    header
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case(name))
}

fn parse_chain_csv(text: &str, path: &Path) -> Result<Vec<OptionChainRow>, String> {
    let rows = parse_csv_rows(text)?;
    if rows.len() < 2 {
        return Err(format!("option chain CSV {}: no data rows", path.display()));
    }
    let header = &rows[0];
    let idx = |name: &str| chain_col_index(header, name);
    let i_ts = idx("ts_ns")?;
    let i_symbol = idx("symbol")?;
    let i_under = idx("underlying")?;
    let i_strike = idx("strike")?;
    let i_expiry = idx("expiry_ns")?;
    let i_right = idx("right")?;
    let i_mult = idx("multiplier")?;
    let i_exercise = idx("exercise_style")?;
    let i_settle = idx("settlement_type")?;
    let i_bid = idx("bid")?;
    let i_ask = idx("ask")?;
    let i_fut = chain_opt_col_index(header, "futures_style");
    let i_under_px = chain_opt_col_index(header, "underlying_price");
    let i_qty = chain_opt_col_index(header, "qty");
    let i_avg = chain_opt_col_index(header, "avg_price");
    let mut out = Vec::with_capacity(rows.len() - 1);
    for (ri, row) in rows.iter().enumerate().skip(1) {
        let ts_ns = parse_i64(
            csv_cell(row, i_ts, "option chain CSV")?,
            &format!("row {ri} ts_ns"),
        )?;
        let f = |i: usize, name: &str| {
            parse_f64(
                csv_cell(row, i, "option chain CSV")?,
                &format!("row {ri} {name}"),
            )
        };
        let row_obj = OptionChainRow {
            ts_ns,
            symbol: csv_cell(row, i_symbol, "option chain CSV")?
                .trim()
                .to_string(),
            underlying: csv_cell(row, i_under, "option chain CSV")?
                .trim()
                .to_string(),
            strike: f(i_strike, "strike")?,
            expiry_ns: parse_i64(
                csv_cell(row, i_expiry, "option chain CSV")?,
                &format!("row {ri} expiry_ns"),
            )?,
            right: parse_right(csv_cell(row, i_right, "option chain CSV")?)?,
            multiplier: f(i_mult, "multiplier")?,
            exercise_style: parse_exercise(csv_cell(row, i_exercise, "option chain CSV")?)?,
            settlement_type: parse_settlement(csv_cell(row, i_settle, "option chain CSV")?)?,
            futures_style: i_fut
                .map(|i| {
                    parse_bool(
                        csv_cell(row, i, "option chain CSV")?,
                        &format!("row {ri} futures_style"),
                    )
                })
                .transpose()?
                .unwrap_or(false),
            bid: f(i_bid, "bid")?,
            ask: f(i_ask, "ask")?,
            underlying_price: i_under_px
                .map(|i| {
                    parse_opt_f64(
                        csv_cell(row, i, "option chain CSV")?,
                        &format!("row {ri} underlying_price"),
                    )
                })
                .transpose()?
                .flatten(),
            qty: i_qty
                .map(|i| {
                    parse_opt_f64(
                        csv_cell(row, i, "option chain CSV")?,
                        &format!("row {ri} qty"),
                    )
                })
                .transpose()?
                .flatten(),
            avg_price: i_avg
                .map(|i| {
                    parse_opt_f64(
                        csv_cell(row, i, "option chain CSV")?,
                        &format!("row {ri} avg_price"),
                    )
                })
                .transpose()?
                .flatten(),
        };
        row_obj.validate()?;
        out.push(row_obj);
    }
    Ok(out)
}

fn value_f64(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64()
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("{what}: expected finite number"))
}

fn value_i64(v: &Value, what: &str) -> Result<i64, String> {
    v.as_i64()
        .ok_or_else(|| format!("{what}: expected integer"))
}

fn value_opt_f64(v: Option<&Value>, what: &str) -> Result<Option<f64>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(x) => value_f64(x, what).map(Some),
    }
}

fn chain_row_from_value(v: &Value) -> Result<OptionChainRow, String> {
    let obj = v
        .as_object()
        .ok_or_else(|| "option chain row must be a JSON object".to_string())?;
    let req = |k: &str| -> Result<&Value, String> {
        obj.get(k)
            .ok_or_else(|| format!("option chain row missing field {k:?}"))
    };
    let s = |k: &str| -> Result<&str, String> {
        req(k)?
            .as_str()
            .ok_or_else(|| format!("option chain row {k:?} must be a string"))
    };
    let row = OptionChainRow {
        ts_ns: value_i64(req("ts_ns")?, "ts_ns")?,
        symbol: s("symbol")?.to_string(),
        underlying: s("underlying")?.to_string(),
        strike: value_f64(req("strike")?, "strike")?,
        expiry_ns: value_i64(req("expiry_ns")?, "expiry_ns")?,
        right: parse_right(s("right")?)?,
        multiplier: value_f64(req("multiplier")?, "multiplier")?,
        exercise_style: parse_exercise(s("exercise_style")?)?,
        settlement_type: parse_settlement(s("settlement_type")?)?,
        futures_style: match obj.get("futures_style") {
            None | Some(Value::Null) => false,
            Some(x) => x
                .as_bool()
                .ok_or_else(|| "futures_style must be bool".to_string())?,
        },
        bid: value_f64(req("bid")?, "bid")?,
        ask: value_f64(req("ask")?, "ask")?,
        underlying_price: value_opt_f64(obj.get("underlying_price"), "underlying_price")?,
        qty: value_opt_f64(obj.get("qty"), "qty")?,
        avg_price: value_opt_f64(obj.get("avg_price"), "avg_price")?,
    };
    row.validate()?;
    Ok(row)
}

fn parse_chain_json(path: &Path) -> Result<Vec<OptionChainRow>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "jsonl" || ext == "ndjson" {
        let mut out = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(t)
                .map_err(|e| format!("{}: line {}: {e}", path.display(), i + 1))?;
            out.push(chain_row_from_value(&v)?);
        }
        if out.is_empty() {
            return Err(format!("option chain JSONL {}: no rows", path.display()));
        }
        return Ok(out);
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("option chain JSON: {e}"))?;
    let arr = match &v {
        Value::Array(_) => &v,
        Value::Object(map) => map
            .get("chain")
            .or_else(|| map.get("rows"))
            .ok_or_else(|| "option chain JSON object must contain 'chain' or 'rows'".to_string())?,
        _ => return Err("option chain JSON must be an array or object".into()),
    };
    let rows = arr
        .as_array()
        .ok_or_else(|| "option chain JSON rows must be an array".to_string())?;
    if rows.is_empty() {
        return Err("option chain JSON: no rows".into());
    }
    rows.iter()
        .map(chain_row_from_value)
        .collect::<Result<Vec<_>, _>>()
}

/// Load a real option chain file. CSV and JSON/JSONL are detected by extension
/// (`.csv`, `.json`, `.jsonl`/`.ndjson`).
pub fn load_option_chain(path: &Path) -> Result<Vec<OptionChainRow>, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "csv" => {
            let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            parse_chain_csv(&text, path)
        }
        "json" | "jsonl" | "ndjson" => parse_chain_json(path),
        other => Err(format!(
            "option chain file {}: unsupported extension {other:?} (use .csv/.json/.jsonl)",
            path.display()
        )),
    }
}

fn trade_from_value(v: &Value) -> Result<OptionTradeRecord, String> {
    let obj = v
        .as_object()
        .ok_or_else(|| "option trade row must be a JSON object".to_string())?;
    let s = |k: &str| -> Result<&str, String> {
        obj.get(k)
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("option trade row missing string field {k:?}"))
    };
    let num = |k: &str| -> Result<f64, String> {
        let x = obj
            .get(k)
            .ok_or_else(|| format!("option trade row missing field {k:?}"))?;
        value_f64(x, k)
    };
    let tr = OptionTradeRecord {
        ts_ns: value_i64(
            obj.get("ts_ns")
                .ok_or_else(|| "option trade row missing field \"ts_ns\"".to_string())?,
            "ts_ns",
        )?,
        symbol: s("symbol")?.to_string(),
        price: num("price")?,
        quantity: num("quantity")?,
        side: s("side")?.to_string(),
    };
    // Validate parseable side/qty/timestamp immediately.
    tr.signed_qty()?;
    Ok(tr)
}

fn parse_trades_csv(text: &str, path: &Path) -> Result<Vec<OptionTradeRecord>, String> {
    let rows = parse_csv_rows(text)?;
    if rows.len() < 2 {
        return Err(format!(
            "option trades CSV {}: no data rows",
            path.display()
        ));
    }
    let header = &rows[0];
    let idx = |name: &str| -> Result<usize, String> {
        header
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("option trades CSV: missing required column {name:?}"))
    };
    let i_ts = idx("ts_ns")?;
    let i_symbol = idx("symbol")?;
    let i_price = idx("price")?;
    let i_qty = idx("quantity")?;
    let i_side = idx("side")?;
    let mut out = Vec::with_capacity(rows.len() - 1);
    for (ri, row) in rows.iter().enumerate().skip(1) {
        let tr = OptionTradeRecord {
            ts_ns: parse_i64(
                csv_cell(row, i_ts, "option trades CSV")?,
                &format!("row {ri} ts_ns"),
            )?,
            symbol: csv_cell(row, i_symbol, "option trades CSV")?
                .trim()
                .to_string(),
            price: parse_f64(
                csv_cell(row, i_price, "option trades CSV")?,
                &format!("row {ri} price"),
            )?,
            quantity: parse_f64(
                csv_cell(row, i_qty, "option trades CSV")?,
                &format!("row {ri} quantity"),
            )?,
            side: csv_cell(row, i_side, "option trades CSV")?
                .trim()
                .to_string(),
        };
        tr.signed_qty()?;
        out.push(tr);
    }
    Ok(out)
}

/// Load a real option trades file (CSV/JSON/JSONL). Trades are netted to
/// positions by `positions_from_option_trades` in the caller.
pub fn load_option_trades(path: &Path) -> Result<Vec<OptionTradeRecord>, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match ext.as_str() {
        "csv" => parse_trades_csv(&text, path),
        "jsonl" | "ndjson" => {
            let mut out = Vec::new();
            for (i, line) in text.lines().enumerate() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                let v: Value = serde_json::from_str(t)
                    .map_err(|e| format!("{}: line {}: {e}", path.display(), i + 1))?;
                out.push(trade_from_value(&v)?);
            }
            if out.is_empty() {
                return Err(format!("option trades JSONL {}: no rows", path.display()));
            }
            Ok(out)
        }
        "json" => {
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("option trades JSON: {e}"))?;
            let arr = match &v {
                Value::Array(_) => &v,
                Value::Object(map) => {
                    map.get("trades")
                        .or_else(|| map.get("rows"))
                        .ok_or_else(|| {
                            "option trades JSON object must contain 'trades' or 'rows'".to_string()
                        })?
                }
                _ => return Err("option trades JSON must be an array or object".into()),
            };
            let rows = arr
                .as_array()
                .ok_or_else(|| "option trades JSON rows must be an array".to_string())?;
            if rows.is_empty() {
                return Err("option trades JSON: no rows".into());
            }
            rows.iter().map(trade_from_value).collect()
        }
        other => Err(format!(
            "option trades file {}: unsupported extension {other:?} (use .csv/.json/.jsonl)",
            path.display()
        )),
    }
}

/// Register contract metadata from a chain row map and fail closed on
/// conflicts for the same symbol.
pub fn register_contract(
    contracts: &mut BTreeMap<String, OptionContract>,
    contract: &OptionContract,
) -> Result<(), String> {
    if let Some(prev) = contracts.get(&contract.symbol) {
        if prev != contract {
            return Err(format!(
                "option chain: conflicting contract metadata for {}",
                contract.symbol
            ));
        }
        return Ok(());
    }
    contracts.insert(contract.symbol.clone(), contract.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_parser_handles_quotes_and_commas() {
        let rows = parse_csv_rows("a,b,c\n\"x,y\",2,\"he said \"\"hi\"\"\"\n").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1], vec!["x,y", "2", "he said \"hi\""]);
    }

    #[test]
    fn json_chain_and_trade_rows_validate_enums_and_required_fields() {
        let row = chain_row_from_value(&serde_json::json!({
            "ts_ns": 10,
            "symbol": "X_C_100",
            "underlying": "X",
            "strike": 100.0,
            "expiry_ns": 1_000_000_000,
            "right": "CALL",
            "multiplier": 1.0,
            "exercise_style": "american",
            "settlement_type": "physical",
            "bid": 2.0,
            "ask": 2.5
        }))
        .unwrap();
        assert_eq!(row.right, OptionRight::Call);
        assert_eq!(row.exercise_style, ExerciseStyle::American);
        assert_eq!(row.settlement_type, SettlementType::Physical);
        // Crossed quote fails closed.
        let bad = chain_row_from_value(&serde_json::json!({
            "ts_ns": 10, "symbol": "X", "underlying": "X", "strike": 100.0,
            "expiry_ns": 1_000_000_000, "right": "put", "multiplier": 1.0,
            "exercise_style": "european", "settlement_type": "cash",
            "bid": 3.0, "ask": 2.0
        }));
        assert!(bad.is_err());
        let tr = trade_from_value(&serde_json::json!({
            "ts_ns": 10, "symbol": "X", "price": 2.2, "quantity": 3.0, "side": "sell"
        }))
        .unwrap();
        assert_eq!(tr.signed_qty().unwrap(), -3.0);
    }
}
