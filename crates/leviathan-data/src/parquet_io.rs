//! Parquet input/output for bars, equity curves and trades.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use arrow_array::{Array, ArrayRef, Float64Array, Int64Array, Int8Array, RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;

use crate::scid::BarColumns;

fn f64_col(batch: &RecordBatch, name: &str) -> Result<Vec<f64>, String> {
    let idx = batch
        .schema()
        .index_of(name)
        .map_err(|_| format!("parquet: missing column {name}"))?;
    let col = batch.column(idx);
    let arr = col
        .as_any()
        .downcast_ref::<Float64Array>()
        .ok_or_else(|| format!("parquet: column {name} is not Float64"))?;
    Ok(arr.values().to_vec())
}

fn i64_col(batch: &RecordBatch, name: &str) -> Result<Vec<i64>, String> {
    let idx = batch
        .schema()
        .index_of(name)
        .map_err(|_| format!("parquet: missing column {name}"))?;
    let col = batch.column(idx);
    let arr = col
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or_else(|| format!("parquet: column {name} is not Int64"))?;
    Ok(arr.values().to_vec())
}

/// Extract any numeric Arrow column as Float64 values (integer feature
/// columns such as `trade_count` are common in desk feature bars).
fn numeric_col_f64(batch: &RecordBatch, name: &str) -> Result<Vec<f64>, String> {
    use arrow_array::{
        Float32Array, Int16Array, Int32Array, Int64Array, Int8Array, UInt16Array, UInt32Array,
        UInt64Array, UInt8Array,
    };
    let idx = batch
        .schema()
        .index_of(name)
        .map_err(|_| format!("parquet: missing column {name}"))?;
    let col = batch.column(idx);
    macro_rules! conv {
        ($ty:ty, $name:expr) => {{
            let arr = col
                .as_any()
                .downcast_ref::<$ty>()
                .ok_or_else(|| format!("parquet: column {name} type mismatch"))?;
            Ok(arr.values().iter().map(|&v| v as f64).collect())
        }};
    }
    match col.data_type() {
        DataType::Float64 => {
            let arr = col
                .as_any()
                .downcast_ref::<Float64Array>()
                .ok_or_else(|| format!("parquet: column {name} type mismatch"))?;
            Ok(arr.values().to_vec())
        }
        DataType::Float32 => conv!(Float32Array, "f32"),
        DataType::Int64 => conv!(Int64Array, "i64"),
        DataType::Int32 => conv!(Int32Array, "i32"),
        DataType::Int16 => conv!(Int16Array, "i16"),
        DataType::Int8 => conv!(Int8Array, "i8"),
        DataType::UInt64 => conv!(UInt64Array, "u64"),
        DataType::UInt32 => conv!(UInt32Array, "u32"),
        DataType::UInt16 => conv!(UInt16Array, "u16"),
        DataType::UInt8 => conv!(UInt8Array, "u8"),
        other => Err(format!(
            "parquet: column {name} has unsupported extra-column type {other:?}"
        )),
    }
}

/// Read a feature-bars Parquet file with required columns `ts_event`, `open`,
/// `high`, `low`, `close` and optional `volume`, `buy_vol`, `sell_vol`,
/// `num_trades`. Any additional Float64 columns (L2 features, precomputed
/// indicators) are returned as extra columns. Validates the bars schema and
/// fails closed.
pub fn read_bars_parquet_with_extras(
    path: &Path,
) -> Result<(BarColumns, std::collections::BTreeMap<String, Vec<f64>>), String> {
    use std::collections::BTreeMap;
    const BASE: &[&str] = &[
        "open",
        "high",
        "low",
        "close",
        "volume",
        "buy_vol",
        "sell_vol",
        "num_trades",
        "ts_event",
    ];
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let reader = builder
        .build()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = BarColumns::default();
    let mut extras: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut any = false;
    for batch in reader {
        let batch = batch.map_err(|e| format!("{}: {e}", path.display()))?;
        if batch.num_rows() == 0 {
            continue;
        }
        any = true;
        let ts = i64_col(&batch, "ts_event")?;
        let open = f64_col(&batch, "open")?;
        let high = f64_col(&batch, "high")?;
        let low = f64_col(&batch, "low")?;
        let close = f64_col(&batch, "close")?;
        let vol = if batch.schema().index_of("volume").is_ok() {
            f64_col(&batch, "volume")?
        } else {
            vec![0.0; batch.num_rows()]
        };
        let buy = if batch.schema().index_of("buy_vol").is_ok() {
            f64_col(&batch, "buy_vol")?
        } else {
            vec![0.0; batch.num_rows()]
        };
        let sell = if batch.schema().index_of("sell_vol").is_ok() {
            f64_col(&batch, "sell_vol")?
        } else {
            vec![0.0; batch.num_rows()]
        };
        let ntr = if batch.schema().index_of("num_trades").is_ok() {
            f64_col(&batch, "num_trades")?
        } else {
            vec![0.0; batch.num_rows()]
        };
        for field in batch.schema().fields() {
            let name = field.name();
            if BASE.contains(&name.as_str()) {
                continue;
            }
            if matches!(
                field.data_type(),
                DataType::Float64
                    | DataType::Float32
                    | DataType::Int64
                    | DataType::Int32
                    | DataType::Int16
                    | DataType::Int8
                    | DataType::UInt64
                    | DataType::UInt32
                    | DataType::UInt16
                    | DataType::UInt8
            ) {
                let col = numeric_col_f64(&batch, name)?;
                extras.entry(name.clone()).or_default().extend(col);
            }
        }
        out.ts.extend(ts);
        out.open.extend(open);
        out.high.extend(high);
        out.low.extend(low);
        out.close.extend(close);
        out.volume.extend(vol);
        out.buy_vol.extend(buy);
        out.sell_vol.extend(sell);
        out.num_trades.extend(ntr);
    }
    if !any {
        return Err(format!("invalid bars ({}): empty parquet", path.display()));
    }
    out.validate(&path.display().to_string())?;
    Ok((out, extras))
}

/// Read a feature-bars Parquet file (base columns only).
pub fn read_bars_parquet(path: &Path) -> Result<BarColumns, String> {
    read_bars_parquet_with_extras(path).map(|(b, _)| b)
}

pub fn write_bars_parquet(path: &Path, bars: &BarColumns) -> Result<(), String> {
    let n = bars.len();
    let schema = Arc::new(Schema::new(vec![
        Field::new("ts_event", DataType::Int64, false),
        Field::new("open", DataType::Float64, false),
        Field::new("high", DataType::Float64, false),
        Field::new("low", DataType::Float64, false),
        Field::new("close", DataType::Float64, false),
        Field::new("volume", DataType::Float64, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from(bars.ts.clone())),
            Arc::new(Float64Array::from(bars.open.clone())),
            Arc::new(Float64Array::from(bars.high.clone())),
            Arc::new(Float64Array::from(bars.low.clone())),
            Arc::new(Float64Array::from(bars.close.clone())),
            Arc::new(Float64Array::from(bars.volume.clone())),
        ],
    )
    .map_err(|e| e.to_string())?;
    let _ = n;
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut writer =
        ArrowWriter::try_new(file, schema, None).map_err(|e| format!("{}: {e}", path.display()))?;
    writer.write(&batch).map_err(|e| e.to_string())?;
    writer.close().map_err(|e| e.to_string())?;
    Ok(())
}

/// Equity curve row for Parquet output.
#[derive(Clone, Copy, Debug)]
pub struct EquityRow {
    pub ts_ns: i64,
    pub equity: f64,
    pub drawdown_pct: f64,
    pub position: i8,
    pub cash: f64,
}

pub fn write_equity_parquet(path: &Path, rows: &[EquityRow]) -> Result<(), String> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("ts_ns", DataType::Int64, false),
        Field::new("equity", DataType::Float64, false),
        Field::new("drawdown_pct", DataType::Float64, false),
        Field::new("position", DataType::Int8, false),
        Field::new("cash", DataType::Float64, false),
    ]));
    let ts: Vec<i64> = rows.iter().map(|r| r.ts_ns).collect();
    let eq: Vec<f64> = rows.iter().map(|r| r.equity).collect();
    let dd: Vec<f64> = rows.iter().map(|r| r.drawdown_pct).collect();
    let pos: Vec<i8> = rows.iter().map(|r| r.position).collect();
    let cash: Vec<f64> = rows.iter().map(|r| r.cash).collect();
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from(ts)),
            Arc::new(Float64Array::from(eq)),
            Arc::new(Float64Array::from(dd)),
            Arc::new(Int8Array::from(pos)),
            Arc::new(Float64Array::from(cash)),
        ],
    )
    .map_err(|e| e.to_string())?;
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut writer =
        ArrowWriter::try_new(file, schema, None).map_err(|e| format!("{}: {e}", path.display()))?;
    writer.write(&batch).map_err(|e| e.to_string())?;
    writer.close().map_err(|e| e.to_string())?;
    Ok(())
}

/// Trade output row for Parquet output.
#[derive(Clone, Debug)]
pub struct TradeRowOut {
    pub trade_id: i64,
    pub symbol: String,
    pub side: String,
    pub entry_ts_ns: i64,
    pub exit_ts_ns: i64,
    pub entry_price: f64,
    pub exit_price: f64,
    pub qty: f64,
    pub fees: f64,
    pub pnl: f64,
    pub exit_reason: String,
    pub bars_held: i64,
}

pub fn write_trades_parquet(path: &Path, rows: &[TradeRowOut]) -> Result<(), String> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("trade_id", DataType::Int64, false),
        Field::new("symbol", DataType::Utf8, false),
        Field::new("side", DataType::Utf8, false),
        Field::new("entry_ts_ns", DataType::Int64, false),
        Field::new("exit_ts_ns", DataType::Int64, false),
        Field::new("entry_price", DataType::Float64, false),
        Field::new("exit_price", DataType::Float64, false),
        Field::new("qty", DataType::Float64, false),
        Field::new("fees", DataType::Float64, false),
        Field::new("pnl", DataType::Float64, false),
        Field::new("exit_reason", DataType::Utf8, false),
        Field::new("bars_held", DataType::Int64, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.trade_id).collect::<Vec<_>>(),
            )) as ArrayRef,
            Arc::new(StringArray::from(
                rows.iter().map(|r| r.symbol.clone()).collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                rows.iter().map(|r| r.side.clone()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.entry_ts_ns).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.exit_ts_ns).collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                rows.iter().map(|r| r.entry_price).collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                rows.iter().map(|r| r.exit_price).collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                rows.iter().map(|r| r.qty).collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                rows.iter().map(|r| r.fees).collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                rows.iter().map(|r| r.pnl).collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                rows.iter()
                    .map(|r| r.exit_reason.clone())
                    .collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.bars_held).collect::<Vec<_>>(),
            )),
        ],
    )
    .map_err(|e| e.to_string())?;
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut writer =
        ArrowWriter::try_new(file, schema, None).map_err(|e| format!("{}: {e}", path.display()))?;
    writer.write(&batch).map_err(|e| e.to_string())?;
    writer.close().map_err(|e| e.to_string())?;
    Ok(())
}

/// Convenience: read any bars table from parquet or `.scid`.
pub fn load_bars_any(
    path: &Path,
    start: usize,
    limit: Option<usize>,
) -> Result<BarColumns, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "scid" => crate::scid::load_scid_bars(path, start, limit),
        "parquet" | "pq" => {
            if start != 0 || limit.is_some() {
                return Err("parquet bars: start/limit slicing is not supported".into());
            }
            read_bars_parquet(path)
        }
        _ => Err(format!(
            "unsupported data format for {} (expected .scid or .parquet)",
            path.display()
        )),
    }
}

/// Row count and column names for any Parquet file (used by `leviathan inspect`
/// for non-bar outputs such as equity/trades parquet).
pub fn parquet_file_info(path: &Path) -> Result<(usize, Vec<String>), String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let schema = builder.schema().clone();
    let cols: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let reader = builder
        .build()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut rows = 0usize;
    for batch in reader {
        let batch = batch.map_err(|e| format!("{}: {e}", path.display()))?;
        rows += batch.num_rows();
    }
    Ok((rows, cols))
}
