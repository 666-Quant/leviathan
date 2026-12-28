//! `leviathan run` / `leviathan validate` pipeline and `leviathan inspect`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use leviathan_core::{
    py_round, run_bar_engine, run_tick_engine, BitSet, EngineConfig, EngineOutput, ExecutionMode,
    Instrument, L2BarSnapshot, SignalBits, SymbolInput, Tick,
};
use leviathan_data::cache::{cache_enabled, default_cache_dir, SourceFingerprint};
use leviathan_data::scid::ScidFile;
use leviathan_data::{
    read_bars_parquet_with_extras, write_bars_parquet, write_equity_parquet, write_trades_parquet,
    BarColumns, EquityRow, TradeRowOut,
};
use leviathan_metrics::{
    compute_metrics, compute_metrics_full, daily_returns, deflated_sharpe_ratio, drawdown_episodes,
    evaluate_gate, monte_carlo_block_bootstrap, monthly_returns, pbo_cscv, walk_forward_splits,
    GateResult, GateThresholds, Metrics,
};
use leviathan_strategy::rules::Bytecode;
use leviathan_strategy::spec::{parse_timeframe_ns, GateSpec};
use leviathan_strategy::{compile_rule, compute_features, StrategySpec};
use rayon::prelude::*;
use serde_json::{json, Value};

use crate::{InspectArgs, RunArgs, StitchArgs};

#[derive(Clone, Debug)]
pub struct LogCtx {
    pub quiet: bool,
    pub json_log: bool,
}

impl LogCtx {
    pub fn log(&self, stage: &str, msg: &str) {
        if self.quiet {
            return;
        }
        if self.json_log {
            eprintln!("{}", json!({"ts_ms": now_ms(), "stage": stage, "msg": msg}));
        } else {
            eprintln!("[leviathan] {stage}: {msg}");
        }
    }
}

pub fn stitch_command(args: &StitchArgs) -> i32 {
    let result = (|| -> Result<Value, String> {
        let roll_dates: Vec<chrono::NaiveDate> = args
            .roll_dates
            .iter()
            .map(|s| chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("invalid --roll-date: {e}"))?;
        let adjust = match args.adjust.trim().to_ascii_lowercase().as_str() {
            "ratio" => leviathan_data::PriceAdjust::Ratio,
            "difference" => leviathan_data::PriceAdjust::Difference,
            "none" => leviathan_data::PriceAdjust::None,
            other => {
                return Err(format!(
                    "unsupported --adjust {other:?} (ratio|difference|none)"
                ))
            }
        };
        let roll_ref = match args.roll_ref.trim().to_ascii_lowercase().as_str() {
            "open" => leviathan_data::RollReference::Open,
            "close" => leviathan_data::RollReference::Close,
            other => return Err(format!("unsupported --roll-ref {other:?} (open|close)")),
        };
        let mut legs = Vec::with_capacity(args.legs.len());
        for path in &args.legs {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bars = match ext.as_str() {
                "scid" => leviathan_data::scid::load_scid_bars(path, 0, None)?,
                "parquet" | "pq" => read_bars_parquet_with_extras(path)?.0,
                _ => return Err(format!("unsupported leg extension for {}", path.display())),
            };
            legs.push(bars);
        }
        let stitched = leviathan_data::stitch_contracts(&legs, &roll_dates, adjust, roll_ref)?;
        write_bars_parquet(&args.out, &stitched)?;
        let out_sha = {
            use sha2::{Digest, Sha256};
            let bytes = fs::read(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;
            let mut h = Sha256::new();
            h.update(&bytes);
            format!("{:x}", h.finalize())
        };
        Ok(json!({
            "ok": true,
            "legs": legs.len(),
            "roll_dates": args.roll_dates,
            "adjust": args.adjust,
            "roll_ref": args.roll_ref,
            "bars": stitched.len(),
            "first_ts": stitched.ts[0],
            "last_ts": *stitched.ts.last().unwrap(),
            "out": args.out.display().to_string(),
            "sha256": out_sha,
        }))
    })();
    match result {
        Ok(v) => {
            println!("{}", serde_json::to_string(&v).unwrap_or_default());
            0
        }
        Err(e) => {
            eprintln!("leviathan stitch error: {e}");
            3
        }
    }
}

pub fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

struct LoadedData {
    ts: Vec<i64>,
    bars: Vec<BarColumns>,
    extras: Vec<BTreeMap<String, Vec<f64>>>,
    fingerprint: Value,
    source_paths: Vec<PathBuf>,
}

fn slice_bars(bars: &BarColumns, start: usize, end: usize) -> BarColumns {
    BarColumns {
        ts: bars.ts[start..end].to_vec(),
        open: bars.open[start..end].to_vec(),
        high: bars.high[start..end].to_vec(),
        low: bars.low[start..end].to_vec(),
        close: bars.close[start..end].to_vec(),
        volume: bars.volume[start..end].to_vec(),
        buy_vol: bars.buy_vol[start..end].to_vec(),
        sell_vol: bars.sell_vol[start..end].to_vec(),
        num_trades: bars.num_trades[start..end].to_vec(),
    }
}

fn load_one(
    path: &Path,
    start: usize,
    end: Option<usize>,
    no_cache: bool,
) -> Result<(BarColumns, BTreeMap<String, Vec<f64>>), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "parquet" | "pq" => {
            let (bars, extras) = read_bars_parquet_with_extras(path)?;
            let n = bars.len();
            let s = start.min(n);
            let e = end.unwrap_or(n).min(n);
            if s == 0 && e == n {
                return Ok((bars, extras));
            }
            if e <= s {
                return Err(format!("empty bar slice [{s}, {e}) for {}", path.display()));
            }
            let sliced = slice_bars(&bars, s, e);
            let extras = extras
                .into_iter()
                .map(|(k, v)| (k, v[s..e].to_vec()))
                .collect();
            Ok((sliced, extras))
        }
        "scid" => {
            let limit = end.map(|e| e.saturating_sub(start));
            let cache_on = cache_enabled(no_cache);
            if cache_on {
                if let Ok(fp) = SourceFingerprint::from_path(path, start, limit) {
                    let dir = default_cache_dir();
                    let reader = dir.join(format!("{}.nvc", fp.digest()));
                    if reader.exists() {
                        if let Some(bars) = SourceFingerprint::try_read(&reader, &fp.digest()) {
                            return Ok((bars, BTreeMap::new()));
                        }
                    }
                    let bars = leviathan_data::scid::load_scid_bars(path, start, limit)?;
                    let _ = fp.cache_write(&dir, &bars);
                    return Ok((bars, BTreeMap::new()));
                }
            }
            let bars = leviathan_data::scid::load_scid_bars(path, start, limit)?;
            Ok((bars, BTreeMap::new()))
        }
        _ => Err(format!(
            "unsupported data extension for {} (expected .scid or .parquet)",
            path.display()
        )),
    }
}

/// Build tick-mode bars from raw `.scid` records exactly like the legacy
/// `sierra::load_l1_rows_core` contract: valid quotes (high > low, spread >= 1
/// tick) build mid-price OHLC per bucket while all valid records accumulate
/// volume/buy/sell/trade counts. Bucket timestamps are bucket starts.
pub(crate) fn load_scid_tick_bars_legacy(
    path: &Path,
    start_row: usize,
    limit: Option<usize>,
    tf_ns: i64,
    tick: f64,
) -> Result<BarColumns, String> {
    if tf_ns <= 0 {
        return Err("tick aggregation: timeframe must be positive".into());
    }
    const DAY_NS: i64 = 86_400_000_000_000;
    let mut out = BarColumns::default();
    let mut cur_bucket: Option<i64> = None;
    let mut cur_day: Option<i64> = None;
    let mut quote: Option<(f64, f64, f64, f64)> = None; // (bid, ask, high_mid, low_mid)
    let mut vol = 0.0f64;
    let mut buyv = 0.0f64;
    let mut sellv = 0.0f64;
    let mut tcount = 0.0f64;
    let mut notional = 0.0f64;
    let mut prev_close: Option<f64> = None;
    let flush = |bucket: i64,
                 quote: &Option<(f64, f64, f64, f64)>,
                 vol: f64,
                 buyv: f64,
                 sellv: f64,
                 tcount: f64,
                 notional: f64,
                 prev_close: &mut Option<f64>,
                 out: &mut BarColumns|
     -> Result<(), String> {
        let Some((bid, ask, hi_mid, lo_mid)) = *quote else {
            return Ok(());
        };
        let mid = (bid + ask) / 2.0;
        let close = mid;
        let open = prev_close.unwrap_or(close);
        let high = open.max(close).max(hi_mid);
        let low = open.min(close).min(lo_mid);
        if !(open > 0.0
            && open.is_finite()
            && high > 0.0
            && high.is_finite()
            && low > 0.0
            && low.is_finite()
            && close > 0.0
            && close.is_finite())
        {
            return Err(format!("invalid L1 feature bars at ts {bucket}"));
        }
        let vwap = if vol != 0.0 && notional.is_finite() {
            notional / vol
        } else {
            mid
        };
        let _ = vwap;
        out.ts.push(bucket);
        out.open.push(open);
        out.high.push(high);
        out.low.push(low);
        out.close.push(close);
        out.volume.push(if vol.is_finite() { vol } else { 0.0 });
        out.buy_vol.push(if buyv.is_finite() { buyv } else { 0.0 });
        out.sell_vol
            .push(if sellv.is_finite() { sellv } else { 0.0 });
        out.num_trades.push(tcount);
        *prev_close = Some(close);
        Ok(())
    };
    leviathan_data::scid::stream_scid(path, start_row, limit, |idx, rec| {
        let ts_ns = rec.ts_ns;
        if ts_ns <= 0 {
            return Err(format!("L1 tick: non-positive timestamp at record {idx}"));
        }
        let vol_rec = {
            let total = rec.total_vol as f64;
            if total > 0.0 {
                total
            } else {
                rec.bid_vol as f64 + rec.ask_vol as f64
            }
        };
        let price = rec.close;
        if !price.is_finite() || price <= 0.0 || !vol_rec.is_finite() || vol_rec <= 0.0 {
            return Ok(());
        }
        let bucket = ts_ns.div_euclid(tf_ns) * tf_ns;
        let day_bucket = ts_ns.div_euclid(DAY_NS);
        if cur_bucket != Some(bucket) {
            if let Some(prev_bucket) = cur_bucket {
                flush(
                    prev_bucket,
                    &quote,
                    vol,
                    buyv,
                    sellv,
                    tcount,
                    notional,
                    &mut prev_close,
                    &mut out,
                )?;
            }
            if cur_day != Some(day_bucket) {
                cur_day = Some(day_bucket);
                prev_close = None;
            }
            cur_bucket = Some(bucket);
            quote = None;
            vol = 0.0;
            buyv = 0.0;
            sellv = 0.0;
            tcount = 0.0;
            notional = 0.0;
        }
        vol += vol_rec;
        buyv += rec.ask_vol as f64;
        sellv += rec.bid_vol as f64;
        tcount += 1.0;
        notional += price * vol_rec;
        let low = rec.low;
        let high = rec.high;
        if low.is_finite() && high.is_finite() && low > 0.0 && high > 0.0 && high > low {
            let spread = ((high - low) / tick).round();
            if spread >= 1.0 {
                let m = (low + high) / 2.0;
                let (hi_mid, lo_mid) = match quote {
                    Some((_, _, h, l)) => (m.max(h), m.min(l)),
                    None => (m, m),
                };
                quote = Some((low, high, hi_mid, lo_mid));
            }
        }
        Ok(())
    })?;
    if let Some(prev_bucket) = cur_bucket {
        flush(
            prev_bucket,
            &quote,
            vol,
            buyv,
            sellv,
            tcount,
            notional,
            &mut prev_close,
            &mut out,
        )?;
    }
    if out.is_empty() {
        return Err("No valid L1 bars could be built from .scid".into());
    }
    Ok(out)
}

fn load_data(args: &RunArgs, spec: &StrategySpec) -> Result<LoadedData, String> {
    let symbols = &spec.symbols;
    if args.data.len() == 1 && symbols.len() > 1 {
        return Err(format!(
            "multi-symbol spec requires one --data path per symbol in spec.symbols order (got 1 path for {} symbols)",
            symbols.len()
        ));
    }
    if args.data.len() != symbols.len() {
        return Err(format!(
            "expected {} --data path(s) matching spec.symbols, got {}",
            symbols.len(),
            args.data.len()
        ));
    }
    let start = args.start.unwrap_or(spec.backtest.start);
    let end = if let Some(limit) = args.limit {
        Some(start.saturating_add(limit))
    } else {
        spec.backtest.end
    };
    let mut bars_all = Vec::new();
    let mut extras_all = Vec::new();
    let mut paths = Vec::new();
    for (si, path) in args.data.iter().enumerate() {
        let (bars, extras) = load_one(path, start, end, args.no_cache)?;
        bars.validate(&format!("{} [{}]", symbols[si], path.display()))?;
        bars_all.push(bars);
        extras_all.push(extras);
        paths.push(path.clone());
    }
    // Multi-symbol alignment: common timestamp intersection, fail-closed if empty.
    if bars_all.len() > 1 {
        let mut common: BTreeSet<i64> = bars_all[0].ts.iter().copied().collect();
        for b in &bars_all[1..] {
            let other: BTreeSet<i64> = b.ts.iter().copied().collect();
            common = common.intersection(&other).copied().collect();
        }
        if common.is_empty() {
            return Err("multi-symbol data has no common timestamps".into());
        }
        let n0 = bars_all[0].len();
        if bars_all.iter().any(|b| b.len() != n0)
            || bars_all
                .iter()
                .any(|b| b.ts.iter().copied().collect::<BTreeSet<_>>() != common)
        {
            // Filter all symbols to the common set deterministically.
            for (si, b) in bars_all.iter_mut().enumerate() {
                let keep: Vec<usize> =
                    b.ts.iter()
                        .enumerate()
                        .filter(|(_, t)| common.contains(t))
                        .map(|(i, _)| i)
                        .collect();
                let filter_vec =
                    |v: &Vec<f64>| -> Vec<f64> { keep.iter().map(|&i| v[i]).collect() };
                *b = BarColumns {
                    ts: keep.iter().map(|&i| b.ts[i]).collect(),
                    open: filter_vec(&b.open),
                    high: filter_vec(&b.high),
                    low: filter_vec(&b.low),
                    close: filter_vec(&b.close),
                    volume: filter_vec(&b.volume),
                    buy_vol: filter_vec(&b.buy_vol),
                    sell_vol: filter_vec(&b.sell_vol),
                    num_trades: filter_vec(&b.num_trades),
                };
                for col in extras_all[si].values_mut() {
                    *col = keep.iter().map(|&i| col[i]).collect();
                }
            }
        }
    }
    let ts = bars_all[0].ts.clone();
    let mut parts = Vec::new();
    for (si, path) in paths.iter().enumerate() {
        let md = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let b = &bars_all[si];
        parts.push(json!({
            "symbol": symbols[si],
            "path": path.display().to_string(),
            "size": md.len(),
            "mtime_ns": mtime,
            "start": start,
            "end": end,
            "rows": b.len(),
            "first_ts": b.ts.first().copied(),
            "last_ts": b.ts.last().copied(),
        }));
    }
    let payload = serde_json::to_string(&parts).unwrap_or_default();
    let digest = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(payload.as_bytes());
        format!("{:x}", h.finalize())
    };
    let fingerprint = json!({
        "digest": digest,
        "datasets": parts,
    });
    Ok(LoadedData {
        ts,
        bars: bars_all,
        extras: extras_all,
        fingerprint,
        source_paths: paths,
    })
}

struct CompiledRules {
    long_entry: Option<Bytecode>,
    long_exit: Option<Bytecode>,
    short_entry: Option<Bytecode>,
    short_exit: Option<Bytecode>,
}

fn compile_rules(spec: &StrategySpec) -> Result<CompiledRules, String> {
    let compile = |e: &Option<String>| -> Result<Option<Bytecode>, String> {
        match e {
            None => Ok(None),
            Some(s) if s.trim().is_empty() => Ok(None),
            Some(s) => compile_rule(s)
                .map(Some)
                .map_err(|err| format!("rule {s:?}: {err}")),
        }
    };
    Ok(CompiledRules {
        long_entry: compile(&spec.rules.long_entry)?,
        long_exit: compile(&spec.rules.long_exit)?,
        short_entry: compile(&spec.rules.short_entry)?,
        short_exit: compile(&spec.rules.short_exit)?,
    })
}

struct Masks {
    le: Vec<u8>,
    lx: Vec<u8>,
    se: Vec<u8>,
    sx: Vec<u8>,
}

fn eval_mask_or_zero(
    bc: &Option<Bytecode>,
    table: &BTreeMap<String, Vec<f64>>,
    params: &BTreeMap<String, f64>,
    n: usize,
) -> Result<Vec<u8>, String> {
    match bc {
        None => Ok(vec![0u8; n]),
        Some(b) => b.eval_mask(table, params, n),
    }
}

type FeatureTables = Vec<BTreeMap<String, Vec<f64>>>;

fn requested_features(
    spec: &StrategySpec,
    rules: &CompiledRules,
    params: &BTreeMap<String, f64>,
) -> Vec<String> {
    let mut requested: Vec<String> = Vec::new();
    for f in &spec.features {
        requested.push(f.name().to_string());
    }
    for bc in [
        &rules.long_entry,
        &rules.long_exit,
        &rules.short_entry,
        &rules.short_exit,
    ]
    .into_iter()
    .flatten()
    {
        for id in bc.identifiers() {
            if !params.contains_key(&id) && !requested.contains(&id) {
                requested.push(id);
            }
        }
    }
    requested
}

fn build_feature_tables(
    spec: &StrategySpec,
    rules: &CompiledRules,
    data: &LoadedData,
) -> Result<FeatureTables, String> {
    let params = spec.numeric_params();
    let requested = requested_features(spec, rules, &params);
    let mut tables = Vec::with_capacity(data.bars.len());
    for (si, bars) in data.bars.iter().enumerate() {
        tables.push(compute_features(bars, &data.extras[si], &requested)?);
    }
    Ok(tables)
}

fn masks_with_params(
    rules: &CompiledRules,
    tables: &FeatureTables,
    params: &BTreeMap<String, f64>,
) -> Result<Vec<Masks>, String> {
    let mut all = Vec::with_capacity(tables.len());
    for table in tables {
        let n = table
            .get("close")
            .map(|c| c.len())
            .or_else(|| table.values().next().map(|c| c.len()))
            .unwrap_or(0);
        all.push(Masks {
            le: eval_mask_or_zero(&rules.long_entry, table, params, n)?,
            lx: eval_mask_or_zero(&rules.long_exit, table, params, n)?,
            se: eval_mask_or_zero(&rules.short_entry, table, params, n)?,
            sx: eval_mask_or_zero(&rules.short_exit, table, params, n)?,
        });
    }
    Ok(all)
}

fn signals_for(masks: &Masks, start: usize, end: usize) -> SignalBits {
    SignalBits {
        long_entry: BitSet::from_u8(&masks.le[start..end]),
        long_exit: BitSet::from_u8(&masks.lx[start..end]),
        short_entry: BitSet::from_u8(&masks.se[start..end]),
        short_exit: BitSet::from_u8(&masks.sx[start..end]),
    }
}

fn build_engine_config(
    spec: &StrategySpec,
    stop: Option<f64>,
    target: Option<f64>,
    fee_multiplier: f64,
    slippage_ticks: i64,
    mode: ExecutionMode,
    collect_series: bool,
) -> Result<EngineConfig, String> {
    let latency_ns = (spec.execution.latency_ms.max(0.0) * 1_000_000.0) as i64;
    Ok(EngineConfig {
        stop_ticks: stop,
        target_ticks: target,
        init_cash: spec.backtest.init_cash,
        fee_multiplier,
        slippage_ticks,
        latency_ns,
        sizing: spec.risk.sizing.to_core()?,
        mode,
        collect_series,
        accounting: leviathan_core::AccountingConfig {
            financing_annual_rate: spec.accounting.financing_annual_rate,
            short_borrow_rate: spec.accounting.short_borrow_rate,
            initial_margin_pct: spec.accounting.initial_margin_pct,
            maintenance_margin_pct: spec.accounting.maintenance_margin_pct,
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn run_bar_slice(
    bars: &[BarColumns],
    masks: &[Masks],
    instruments: &[Instrument],
    cfg: &EngineConfig,
    start: usize,
    end: usize,
    l2: Option<&[L2BarSnapshot]>,
    l2_intrabar: Option<&[Vec<L2BarSnapshot>]>,
    intrabar_l2_replay: bool,
    l2_liquidity_consumption: bool,
    l2_queue_position: bool,
) -> Result<EngineOutput, String> {
    if end <= start {
        return Err("empty bar slice".into());
    }
    let ts = &bars[0].ts[start..end];
    let mut inputs = Vec::with_capacity(bars.len());
    for si in 0..bars.len() {
        let b = &bars[si];
        let mut input = SymbolInput::new(
            instruments[si].clone(),
            &b.open[start..end],
            &b.high[start..end],
            &b.low[start..end],
            &b.close[start..end],
            signals_for(&masks[si], start, end),
        );
        if si == 0 {
            if let Some(snaps) = l2 {
                if snaps.len() >= end - start {
                    input = input.with_l2(
                        &snaps[..end - start],
                        l2_liquidity_consumption,
                        l2_queue_position,
                    );
                }
            }
            if let Some(paths) = l2_intrabar {
                if paths.len() >= end - start {
                    input = input.with_l2_intrabar(&paths[..end - start], intrabar_l2_replay);
                }
            }
        }
        inputs.push(input);
    }
    run_bar_engine(ts, inputs, cfg)
}

struct ScidTickIter {
    file: ScidFile,
    idx: usize,
    end_idx: usize,
}

impl Iterator for ScidTickIter {
    type Item = Tick;

    fn next(&mut self) -> Option<Self::Item> {
        if self.idx < self.end_idx {
            let rec = self.file.record(self.idx);
            self.idx += 1;
            return Some(Tick {
                ts_ns: rec.ts_ns,
                low: rec.low,
                high: rec.high,
            });
        }
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn run_one(
    args: &RunArgs,
    spec: &StrategySpec,
    _rules: &CompiledRules,
    data: &LoadedData,
    masks: &[Masks],
    instruments: &[Instrument],
    stop: Option<f64>,
    target: Option<f64>,
    fee_multiplier: f64,
    slippage_ticks: i64,
    mode: ExecutionMode,
    tf_ns: i64,
    collect_series: bool,
    l2_snapshots: Option<&[L2BarSnapshot]>,
    l2_intrabar: Option<&[Vec<L2BarSnapshot>]>,
    intrabar_l2_replay: bool,
) -> Result<EngineOutput, String> {
    let cfg = build_engine_config(
        spec,
        stop,
        target,
        fee_multiplier,
        slippage_ticks,
        mode,
        collect_series,
    )?;
    match mode {
        ExecutionMode::Bar | ExecutionMode::L2 => {
            let n = data.ts.len();
            run_bar_slice(
                &data.bars,
                masks,
                instruments,
                &cfg,
                0,
                n,
                l2_snapshots,
                l2_intrabar,
                intrabar_l2_replay,
                args.liquidity_consumption,
                args.queue_position,
            )
        }
        ExecutionMode::Tick => {
            if data.bars.len() != 1 {
                return Err("tick execution supports exactly one symbol".into());
            }
            let path = &args.data[0];
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext != "scid" {
                return Err("tick execution requires a .scid data file".into());
            }
            let file = ScidFile::open(path)?;
            let total = file.len();
            // Find tick row range covering the bars (record indices equal bar
            // slice when reading directly from the same .scid).
            let start_ns = data.ts[0];
            let end_ns = data.ts[data.ts.len() - 1].saturating_add(tf_ns);
            // Binary search first record with ts_ns >= start_ns (timestamps monotonic).
            let mut lo = 0usize;
            let mut hi = total;
            while lo < hi {
                let mid = (lo + hi) / 2;
                if file.record(mid).ts_ns < start_ns {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let start_idx = lo;
            let mut left = start_idx;
            let mut right = total;
            while left < right {
                let mid = (left + right) / 2;
                if file.record(mid).ts_ns <= end_ns {
                    left = mid + 1;
                } else {
                    right = mid;
                }
            }
            let end_idx = left;
            let ticks = ScidTickIter {
                file,
                idx: start_idx,
                end_idx,
            };
            let bars = &data.bars[0];
            let signals = signals_for(&masks[0], 0, bars.len());
            run_tick_engine(
                &bars.ts,
                &bars.close,
                &signals,
                &instruments[0],
                &cfg,
                tf_ns,
                ticks,
            )
        }
    }
}

fn norm_eq(output: &EngineOutput) -> Vec<f64> {
    let div = if output.total_init != 0.0 {
        output.total_init
    } else {
        1.0
    };
    output.equity.iter().map(|v| v / div).collect()
}

struct MetricBundle {
    metrics: Metrics,
    eq_norm: Vec<f64>,
    daily: Vec<f64>,
    cut_idx: Option<usize>,
    monthly: Vec<leviathan_metrics::MonthlyReturn>,
    episodes: Vec<leviathan_metrics::DrawdownEpisode>,
}

fn compute_bundle(
    output: &EngineOutput,
    ts: &[i64],
    spec: &StrategySpec,
    full_sample: bool,
) -> MetricBundle {
    let eq_norm = norm_eq(output);
    let runs = leviathan_data::calendar::day_runs(ts);
    let n_days = runs.len().max(1);
    let day_end_idx: Vec<usize> = runs.iter().map(|&(_, _, e)| e - 1).collect();
    let day_start_idx: Vec<usize> = runs.iter().map(|&(_, s, _)| s).collect();
    let day_ids: Vec<i32> = runs.iter().map(|&(id, _, _)| id).collect();
    let pnls: Vec<f64> = output.trades.iter().map(|t| t.pnl_usd).collect();
    let cut_idx = if full_sample || n_days < 2 {
        None
    } else {
        let frac = spec
            .backtest
            .oos_fraction
            .or(spec.validation.oos_fraction)
            .unwrap_or(0.30)
            .clamp(0.05, 0.5);
        let in_sample_days = ((n_days as f64) * (1.0 - frac)).floor() as usize;
        let in_sample_days = in_sample_days.clamp(1, n_days - 1);
        Some(day_start_idx[in_sample_days])
    };
    let mut metrics = compute_metrics_full(&eq_norm, &day_end_idx, &day_ids, &pnls, cut_idx);
    if full_sample {
        metrics.oos_sharpe = metrics.net_sharpe;
        metrics.oos_pnl_pct = Some(metrics.net_return_pct);
    }
    if metrics.oos_sharpe.is_none() && cut_idx.is_none() && !full_sample {
        metrics.oos_sharpe = Some(0.0);
        metrics.oos_pnl_pct = Some(0.0);
    }
    // Daily returns for MC/DSR (base 1.0).
    let eq_day_last: Vec<f64> = day_end_idx
        .iter()
        .filter_map(|&i| eq_norm.get(i).copied())
        .collect();
    let daily = daily_returns(&eq_day_last, 1.0);
    let monthly = monthly_returns(&eq_day_last, &day_ids);
    let episodes = drawdown_episodes(&eq_norm);
    let _ = day_ids;
    let _ = day_start_idx;
    MetricBundle {
        metrics,
        eq_norm,
        daily,
        cut_idx,
        monthly,
        episodes,
    }
}

// Keep day ids/starts available for walk-forward in a separate helper.
fn day_meta(ts: &[i64]) -> (Vec<i32>, Vec<usize>, Vec<usize>) {
    let runs = leviathan_data::calendar::day_runs(ts);
    (
        runs.iter().map(|&(id, _, _)| id).collect(),
        runs.iter().map(|&(_, s, _)| s).collect(),
        runs.iter().map(|&(_, _, e)| e - 1).collect(),
    )
}

fn gate_thresholds(g: &GateSpec) -> GateThresholds {
    GateThresholds {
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
    }
}

fn load_pbo_matrix(path: &Path) -> Result<Vec<Vec<f64>>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let arr = match &value {
        Value::Array(_) => &value,
        Value::Object(map) => map
            .get("returns")
            .ok_or_else(|| "PBO matrix JSON object must contain 'returns'".to_string())?,
        _ => return Err("PBO matrix must be a 2D array or {\"returns\": ...}".into()),
    };
    let rows = arr
        .as_array()
        .ok_or_else(|| "PBO matrix 'returns' must be an array".to_string())?;
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let cols = row
            .as_array()
            .ok_or_else(|| format!("PBO matrix row {i} is not an array"))?;
        let mut r = Vec::with_capacity(cols.len());
        for c in cols {
            r.push(
                c.as_f64()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| format!("PBO matrix row {i} has non-numeric value"))?,
            );
        }
        out.push(r);
    }
    Ok(out)
}

fn per_symbol_stats(trades: &[leviathan_core::Trade]) -> Value {
    let mut map = serde_json::Map::new();
    let symbols: BTreeSet<String> = trades.iter().map(|t| t.symbol.clone()).collect();
    for sym in symbols {
        let pnls: Vec<f64> = trades
            .iter()
            .filter(|t| t.symbol == sym)
            .map(|t| t.pnl_usd)
            .collect();
        let ts = leviathan_metrics::trade_stats_from_pnls(&pnls);
        let r = |v: Option<f64>| -> Value {
            v.filter(|x| x.is_finite())
                .map(|x| json!(py_round(x, 4)))
                .unwrap_or(Value::Null)
        };
        map.insert(
            sym,
            json!({
                "trades": ts.trades,
                "net_pnl_usd": r(Some(ts.net_trade_pnl_usd)),
                "win_rate": r(ts.win_rate),
                "avg_trade_usd": r(ts.avg_trade_usd),
                "profit_factor": r(ts.profit_factor),
            }),
        );
    }
    Value::Object(map)
}

fn trade_json(t: &leviathan_core::Trade) -> Value {
    json!({
        "symbol": t.symbol,
        "instrument": t.symbol,
        "side": t.side_label(),
        "quantity": t.qty,
        "entry_ts": t.entry_ts_ns,
        "exit_ts": t.exit_ts_ns,
        "duration_s": py_round((t.exit_ts_ns - t.entry_ts_ns) as f64 / 1e9, 6),
        "avg_px_open": py_round(t.entry_price, 6),
        "avg_px_close": py_round(t.exit_price, 6),
        "pnl_usd": py_round(t.pnl_usd, 6),
        "fees_usd": py_round(t.fees_usd, 6),
        "synthetic": t.synthetic,
        "exit_reason": match t.exit_reason {
            leviathan_core::ExitReason::Signal => "signal",
            leviathan_core::ExitReason::Stop => "stop",
            leviathan_core::ExitReason::Target => "target",
            leviathan_core::ExitReason::EndOfData => "end_of_data",
            leviathan_core::ExitReason::MarginCall => "margin_call",
        },
        "bars_held": t.bars_held,
    })
}

fn write_outputs(
    out_dir: &Path,
    ts: &[i64],
    output: &EngineOutput,
    bundle: &MetricBundle,
    result: &Value,
) -> Result<(), String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let equity_rows: Vec<EquityRow> = (0..ts.len())
        .scan(f64::MIN, |peak, i| {
            let eq = bundle.eq_norm.get(i).copied().unwrap_or(1.0);
            if eq > *peak {
                *peak = eq;
            }
            let dd = if *peak > 0.0 {
                (eq / *peak - 1.0) * 100.0
            } else {
                0.0
            };
            Some(EquityRow {
                ts_ns: ts[i],
                equity: eq,
                drawdown_pct: dd,
                position: output.positions.get(i).copied().unwrap_or(0),
                cash: output.cash.get(i).copied().unwrap_or(0.0) / output.total_init.max(1e-12),
            })
        })
        .collect();
    write_equity_parquet(&out_dir.join("equity.parquet"), &equity_rows)?;
    let trade_rows: Vec<TradeRowOut> = output
        .trades
        .iter()
        .map(|t| TradeRowOut {
            trade_id: t.trade_id as i64,
            symbol: t.symbol.clone(),
            side: t.side_label().to_string(),
            entry_ts_ns: t.entry_ts_ns,
            exit_ts_ns: t.exit_ts_ns,
            entry_price: t.entry_price,
            exit_price: t.exit_price,
            qty: t.qty as f64,
            fees: t.fees_usd,
            pnl: t.pnl_usd,
            exit_reason: match t.exit_reason {
                leviathan_core::ExitReason::Signal => "signal".into(),
                leviathan_core::ExitReason::Stop => "stop".into(),
                leviathan_core::ExitReason::Target => "target".into(),
                leviathan_core::ExitReason::EndOfData => "end_of_data".into(),
                leviathan_core::ExitReason::MarginCall => "margin_call".into(),
            },
            bars_held: t.bars_held,
        })
        .collect();
    write_trades_parquet(&out_dir.join("trades.parquet"), &trade_rows)?;
    let pretty = serde_json::to_string_pretty(result).map_err(|e| e.to_string())?;
    fs::write(out_dir.join("result.json"), format!("{pretty}\n"))
        .map_err(|e| format!("{}: {e}", out_dir.join("result.json").display()))?;
    let mut log = File::create(out_dir.join("log.txt"))
        .map_err(|e| format!("{}: {e}", out_dir.join("log.txt").display()))?;
    writeln!(
        log,
        "leviathan {} run backend=leviathan trades={} equity_end={:.2}",
        result
            .get("engine_version")
            .and_then(|v| v.as_str())
            .unwrap_or("?"),
        output.trades.len(),
        output.final_equity
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

struct FoldEval {
    fold: leviathan_metrics::WalkForwardFold,
    train_metrics: Metrics,
    test_metrics: Metrics,
    test_eq_norm: Vec<f64>,
    test_pnls: Vec<f64>,
    test_start_bar: usize,
    test_end_bar: usize,
    selected_params: Option<BTreeMap<String, f64>>,
}

type GridConfig = (BTreeMap<String, f64>, Vec<Masks>);

fn expand_param_grid(
    spec: &StrategySpec,
    rules: &CompiledRules,
    tables: &FeatureTables,
) -> Result<Vec<GridConfig>, String> {
    let Some(wf) = &spec.validation.walk_forward else {
        return Ok(Vec::new());
    };
    let Some(grid) = wf.param_grid.as_ref() else {
        return Ok(Vec::new());
    };
    if grid.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<&String> = grid.keys().collect();
    let mut combos: Vec<Vec<Value>> = vec![Vec::new()];
    for key in &keys {
        let vals = &grid[*key];
        let mut next = Vec::new();
        for base in &combos {
            for v in vals {
                let mut c = base.clone();
                c.push(v.clone());
                next.push(c);
            }
        }
        combos = next;
        if combos.len() > 5000 {
            return Err("walk_forward param_grid expands to more than 5000 configs".into());
        }
    }
    let base_params = spec.numeric_params();
    let mut out = Vec::with_capacity(combos.len());
    for combo in combos {
        let mut params = base_params.clone();
        for (key, val) in keys.iter().zip(combo.iter()) {
            let x = match val {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::Bool(b) => {
                    if *b {
                        1.0
                    } else {
                        0.0
                    }
                }
                Value::String(sv) => sv.parse::<f64>().unwrap_or(0.0),
                _ => 0.0,
            };
            params.insert((*key).clone(), x);
        }
        let m = masks_with_params(rules, tables, &params)?;
        out.push((params, m));
    }
    Ok(out)
}

/// Automatic PBO matrix from `validation.walk_forward.param_grid`: run every
/// grid config over the full data slice and collect daily returns
/// (`observations x configs`) for `pbo_cscv`.
#[allow(clippy::too_many_arguments)]
fn compute_grid_pbo(
    spec: &StrategySpec,
    args: &RunArgs,
    rules: &CompiledRules,
    tables: &FeatureTables,
    data: &LoadedData,
    instruments: &[Instrument],
    stop: Option<f64>,
    target: Option<f64>,
    fee_multiplier: f64,
    slippage_ticks: i64,
    mode: ExecutionMode,
    l2_snapshots: Option<&[L2BarSnapshot]>,
    l2_intrabar: Option<&[Vec<L2BarSnapshot>]>,
    intrabar_l2_replay: bool,
) -> Result<Option<(Value, Option<f64>)>, String> {
    let Some(wf) = &spec.validation.walk_forward else {
        return Ok(None);
    };
    let has_grid = wf
        .param_grid
        .as_ref()
        .map(|g| !g.is_empty())
        .unwrap_or(false);
    if !has_grid {
        return Ok(None);
    }
    let grid_configs = expand_param_grid(spec, rules, tables)?;
    if grid_configs.len() < 2 {
        return Err(
            "PBO auto: walk_forward.param_grid must expand to at least 2 configs".to_string(),
        );
    }
    let cfg = build_engine_config(
        spec,
        stop,
        target,
        fee_multiplier,
        slippage_ticks,
        mode,
        false,
    )?;
    let n = data.ts.len();
    let run_cfg = |gm: &Vec<Masks>| -> Result<Vec<f64>, String> {
        let out = run_bar_slice(
            &data.bars,
            gm,
            instruments,
            &cfg,
            0,
            n,
            l2_snapshots,
            l2_intrabar,
            intrabar_l2_replay,
            args.liquidity_consumption,
            args.queue_position,
        )?;
        let bundle = compute_bundle(&out, &data.ts, spec, true);
        Ok(bundle.daily)
    };
    let returns_raw: Vec<Result<Vec<f64>, String>> = if args.threads > 1 {
        grid_configs
            .par_iter()
            .map(|(_params, gm)| run_cfg(gm))
            .collect()
    } else {
        grid_configs
            .iter()
            .map(|(_params, gm)| run_cfg(gm))
            .collect()
    };
    let mut returns_by_config: Vec<Vec<f64>> = Vec::with_capacity(grid_configs.len());
    for r in returns_raw {
        returns_by_config.push(r?);
    }
    let n_days = returns_by_config.iter().map(|v| v.len()).min().unwrap_or(0);
    if n_days < 2 {
        return Err(format!(
            "PBO auto: at least 2 daily observations required, got {n_days}"
        ));
    }
    let n_configs = grid_configs.len();
    let mut matrix = vec![vec![0.0f64; n_configs]; n_days];
    for (c, daily) in returns_by_config.iter().enumerate() {
        for (t, row) in matrix.iter_mut().enumerate() {
            row[c] = daily[t];
        }
    }
    let pbo_cfg = spec.validation.pbo.clone();
    let max_combos = pbo_cfg.as_ref().map(|p| p.max_combos).unwrap_or(1000);
    let seed = pbo_cfg.as_ref().map(|p| p.seed).unwrap_or(42);
    let res = pbo_cscv(&matrix, max_combos, seed)?;
    let pbo_val = Some(res.pbo);
    let mut value = serde_json::to_value(&res).map_err(|e| e.to_string())?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("source".into(), json!("walk_forward_param_grid"));
        obj.insert("n_grid_configs".into(), json!(n_configs));
    }
    Ok(Some((value, pbo_val)))
}

#[allow(clippy::too_many_arguments)]
fn execute_walk_forward(
    spec: &StrategySpec,
    args: &RunArgs,
    rules: &CompiledRules,
    tables: &FeatureTables,
    data: &LoadedData,
    masks: &[Masks],
    instruments: &[Instrument],
    stop: Option<f64>,
    target: Option<f64>,
    fee_multiplier: f64,
    slippage_ticks: i64,
    mode: ExecutionMode,
    l2_snapshots: Option<&[L2BarSnapshot]>,
    l2_intrabar: Option<&[Vec<L2BarSnapshot>]>,
    intrabar_l2_replay: bool,
) -> Result<Option<Value>, String> {
    let Some(wf) = &spec.validation.walk_forward else {
        return Ok(None);
    };
    let (day_ids, day_start_idx, _day_end_idx) = day_meta(&data.ts);
    let n_days = day_ids.len();
    let folds = walk_forward_splits(n_days, wf.windows, wf.anchored, wf.min_train_frac);
    if folds.is_empty() {
        return Ok(Some(json!({
            "method": if wf.anchored { "anchored" } else { "rolling" },
            "windows": wf.windows,
            "folds": [],
            "objective": spec.validation.objective,
            "note": "insufficient days for walk-forward folds",
        })));
    }
    let using_grid = wf
        .param_grid
        .as_ref()
        .map(|g| !g.is_empty())
        .unwrap_or(false);
    let grid_configs: Vec<GridConfig> = if using_grid {
        expand_param_grid(spec, rules, tables)?
    } else {
        Vec::new()
    };
    let objective = spec
        .validation
        .objective
        .as_deref()
        .unwrap_or("net_sharpe")
        .to_string();
    let objective_value = |m: &Metrics| -> f64 {
        match objective.as_str() {
            "net_return_pct" => m.net_return_pct,
            "profit_factor" => m.profit_factor.unwrap_or(f64::NAN),
            "calmar" => m.calmar.unwrap_or(f64::NAN),
            "expectancy_usd" => m.expectancy_usd.unwrap_or(f64::NAN),
            "win_rate" => m.win_rate.unwrap_or(f64::NAN),
            "max_drawdown_pct" => -m.max_drawdown_pct,
            _ => m.net_sharpe.unwrap_or(f64::NAN),
        }
    };
    let run_fold = |fold: &leviathan_metrics::WalkForwardFold| -> Result<FoldEval, String> {
        let train_start_bar = day_start_idx[fold.train_start];
        let train_end_bar = day_start_idx[fold.train_end];
        let test_start_bar = day_start_idx[fold.test_start];
        let test_end_bar = if fold.test_end >= n_days {
            data.ts.len()
        } else {
            day_start_idx[fold.test_end]
        };
        let test_cfg = build_engine_config(
            spec,
            stop,
            target,
            fee_multiplier,
            slippage_ticks,
            mode,
            false,
        )?;
        let test_snaps = l2_snapshots.map(|s| &s[test_start_bar..test_end_bar]);
        let train_snaps = l2_snapshots.map(|s| &s[train_start_bar..train_end_bar]);
        let test_paths = l2_intrabar.map(|s| &s[test_start_bar..test_end_bar]);
        let train_paths = l2_intrabar.map(|s| &s[train_start_bar..train_end_bar]);
        let (test_masks, train_metrics, selected_params) = if using_grid {
            let run_grid = |gm: &Vec<Masks>| -> Result<(f64, Metrics), String> {
                let out = run_bar_slice(
                    &data.bars,
                    gm,
                    instruments,
                    &test_cfg,
                    train_start_bar,
                    train_end_bar,
                    train_snaps,
                    train_paths,
                    intrabar_l2_replay,
                    args.liquidity_consumption,
                    args.queue_position,
                )?;
                let bundle =
                    compute_bundle(&out, &data.ts[train_start_bar..train_end_bar], spec, true);
                Ok((objective_value(&bundle.metrics), bundle.metrics))
            };
            let scored: Vec<Result<(f64, Metrics), String>> = if args.threads > 1 {
                grid_configs
                    .par_iter()
                    .map(|(_params, gm)| run_grid(gm))
                    .collect()
            } else {
                grid_configs
                    .iter()
                    .map(|(_params, gm)| run_grid(gm))
                    .collect()
            };
            let mut best_idx = 0usize;
            let mut best_val = f64::NEG_INFINITY;
            let mut best_metrics: Option<Metrics> = None;
            for (ci, r) in scored.into_iter().enumerate() {
                let (val, metrics) = r?;
                if best_metrics.is_none() || (val.is_finite() && val > best_val) {
                    best_val = val;
                    best_idx = ci;
                    best_metrics = Some(metrics);
                }
            }
            let (params, gm) = &grid_configs[best_idx];
            (gm.as_slice(), best_metrics.unwrap(), Some(params.clone()))
        } else {
            let train_out = run_bar_slice(
                &data.bars,
                masks,
                instruments,
                &test_cfg,
                train_start_bar,
                train_end_bar,
                train_snaps,
                train_paths,
                intrabar_l2_replay,
                args.liquidity_consumption,
                args.queue_position,
            )?;
            let fold_train = compute_bundle(
                &train_out,
                &data.ts[train_start_bar..train_end_bar],
                spec,
                true,
            );
            (masks, fold_train.metrics, None)
        };
        let test_out = run_bar_slice(
            &data.bars,
            test_masks,
            instruments,
            &test_cfg,
            test_start_bar,
            test_end_bar,
            test_snaps,
            test_paths,
            intrabar_l2_replay,
            args.liquidity_consumption,
            args.queue_position,
        )?;
        let fold_test = compute_bundle(
            &test_out,
            &data.ts[test_start_bar..test_end_bar],
            spec,
            true,
        );
        Ok(FoldEval {
            fold: *fold,
            train_metrics,
            test_metrics: fold_test.metrics,
            test_eq_norm: fold_test.eq_norm,
            test_pnls: test_out.trades.iter().map(|t| t.pnl_usd).collect(),
            test_start_bar,
            test_end_bar,
            selected_params,
        })
    };
    let raw: Vec<Result<FoldEval, String>> = {
        let threads = args.threads.max(1);
        if threads > 1 && folds.len() > 1 {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .map_err(|e| format!("thread pool: {e}"))?;
            pool.install(|| folds.par_iter().map(run_fold).collect())
        } else {
            folds.iter().map(run_fold).collect()
        }
    };
    let mut folds_json = Vec::new();
    let mut combined_eq: Vec<f64> = Vec::new();
    let mut combined_day_end: Vec<usize> = Vec::new();
    let mut combined_pnls: Vec<f64> = Vec::new();
    let mut scale = 1.0f64;
    for r in raw {
        let v = r?;
        let slice_ts = &data.ts[v.test_start_bar..v.test_end_bar];
        let runs = leviathan_data::calendar::day_runs(slice_ts);
        let run_day_end: Vec<usize> = runs.iter().map(|&(_, _, e)| e - 1).collect();
        let offset = combined_eq.len();
        for &e in &v.test_eq_norm {
            combined_eq.push(e * scale);
        }
        for d in run_day_end {
            combined_day_end.push(offset + d);
        }
        if let Some(last) = v.test_eq_norm.last() {
            scale *= *last;
        }
        combined_pnls.extend(v.test_pnls.iter().copied());
        folds_json.push(json!({
            "train_start_day": v.fold.train_start,
            "train_end_day": v.fold.train_end,
            "test_start_day": v.fold.test_start,
            "test_end_day": v.fold.test_end,
            "train_start_bar": day_start_idx[v.fold.train_start],
            "train_end_bar": day_start_idx[v.fold.train_end],
            "test_start_bar": v.test_start_bar,
            "test_end_bar": v.test_end_bar,
            "train_bars": day_start_idx[v.fold.train_end] - day_start_idx[v.fold.train_start],
            "test_bars": v.test_end_bar - v.test_start_bar,
            "train_metrics": v.train_metrics,
            "test_metrics": v.test_metrics,
            "selected_params": v.selected_params,
        }));
    }
    let combined_metrics = if combined_eq.is_empty() {
        Value::Null
    } else {
        let m = compute_metrics(&combined_eq, &combined_day_end, &combined_pnls, None);
        json!(m)
    };
    Ok(Some(json!({
        "method": if wf.anchored { "anchored" } else { "rolling" },
        "windows": wf.windows,
        "min_train_frac": wf.min_train_frac,
        "objective": spec.validation.objective,
        "selection_source": if using_grid { "train_fold_grid" } else { "fixed_params" },
        "folds": folds_json,
        "combined_oos_metrics": combined_metrics,
    })))
}

/// Entry point for `run` and `validate`.
pub fn run_command(args: &RunArgs, validate_mode: bool) -> i32 {
    let log = LogCtx {
        quiet: args.quiet,
        json_log: args.json_log,
    };
    match run_inner(args, validate_mode, &log) {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("leviathan error: {msg}");
            code
        }
    }
}

fn run_inner(args: &RunArgs, validate_mode: bool, log: &LogCtx) -> Result<i32, (i32, String)> {
    let t_total = Instant::now();
    // ---- parse spec ----
    let spec_text =
        fs::read_to_string(&args.spec).map_err(|e| (3, format!("{}: {e}", args.spec.display())))?;
    let spec = StrategySpec::from_json_str(&spec_text).map_err(|e| (3, e))?;
    let instruments = spec.resolved_instruments().map_err(|e| (3, e))?;
    let (stop, target) = spec.resolved_risk_ticks().map_err(|e| (3, e))?;
    let tf_ns = parse_timeframe_ns(&spec.timeframe).map_err(|e| (3, e))?;
    let rules = compile_rules(&spec).map_err(|e| (3, e))?;

    // ---- options mode short-circuit ----
    if spec.execution.mode == "options" {
        return run_options_mode(args, &spec, log);
    }

    // ---- load data ----
    let t0 = Instant::now();
    let data = load_data(args, &spec).map_err(|e| (3, e))?;
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    log.log(
        "load",
        &format!(
            "bars={} symbols={} load={:.1}ms",
            data.ts.len(),
            spec.symbols.len(),
            load_ms
        ),
    );

    let mode = match spec.execution.mode.as_str() {
        "bar" if spec.execution.tick_execution => ExecutionMode::Tick,
        "bar" => ExecutionMode::Bar,
        "tick" => ExecutionMode::Tick,
        "l2" => ExecutionMode::L2,
        other => return Err((3, format!("unsupported execution mode {other:?}"))),
    };

    // ---- L2 mode replay/features ----
    let mut extras = data.extras.clone();
    let mut l2_snapshots: Option<Vec<L2BarSnapshot>> = None;
    let mut l2_intrabar: Option<Vec<Vec<L2BarSnapshot>>> = None;
    let mut loaded = LoadedData {
        ts: data.ts.clone(),
        bars: data.bars.clone(),
        extras: data.extras.clone(),
        fingerprint: data.fingerprint.clone(),
        source_paths: data.source_paths.clone(),
    };
    if spec.execution.mode == "l2" {
        let depth_path = args.depth.as_ref().ok_or_else(|| {
            (
                3,
                "execution.mode=l2 requires --depth <real .depth file>".to_string(),
            )
        })?;
        if spec.symbols.len() != 1 {
            return Err((3, "L2 mode currently supports exactly one symbol".into()));
        }
        let tick = instruments[0].tick_size;
        let (l2_cols, l2_snaps, l2_paths) = crate::l2::replay_depth_features(
            depth_path,
            &loaded.ts,
            tf_ns,
            args.price_multiplier,
            tick,
            args.queue_position,
            args.liquidity_consumption,
        )
        .map_err(|e| (3, e))?;
        for (k, v) in l2_cols {
            extras[0].insert(k, v);
        }
        loaded.extras = extras;
        l2_snapshots = Some(l2_snaps);
        l2_intrabar = Some(l2_paths);
    }

    if mode == ExecutionMode::Tick && !args.dry_run {
        if loaded.bars.len() != 1 {
            return Err((3, "tick execution supports exactly one symbol".into()));
        }
        let ext = args.data[0]
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "scid" {
            return Err((3, "tick execution requires a .scid data file".into()));
        }
        let start_row = args.start.unwrap_or(spec.backtest.start);
        let limit = if let Some(l) = args.limit {
            Some(l)
        } else {
            spec.backtest.end.map(|e| e.saturating_sub(start_row))
        };
        loaded.bars[0] = load_scid_tick_bars_legacy(
            &args.data[0],
            start_row,
            limit,
            tf_ns,
            instruments[0].tick_size,
        )
        .map_err(|e| (3, e))?;
        loaded.ts = loaded.bars[0].ts.clone();
        loaded.bars[0]
            .validate(&format!("{} [tick bars]", spec.symbols[0]))
            .map_err(|e| (3, e))?;
    }

    // ---- features + signals ----
    let t1 = Instant::now();
    let feature_tables = build_feature_tables(&spec, &rules, &loaded).map_err(|e| (3, e))?;
    let masks =
        masks_with_params(&rules, &feature_tables, &spec.numeric_params()).map_err(|e| (3, e))?;
    let features_ms = t1.elapsed().as_secs_f64() * 1000.0;
    log.log(
        "features",
        &format!("signals built in {:.1}ms", features_ms),
    );

    if args.dry_run {
        let signal_counts: Vec<Value> = masks
            .iter()
            .map(|m| {
                json!({
                    "long_entry": m.le.iter().filter(|&&v| v != 0).count(),
                    "long_exit": m.lx.iter().filter(|&&v| v != 0).count(),
                    "short_entry": m.se.iter().filter(|&&v| v != 0).count(),
                    "short_exit": m.sx.iter().filter(|&&v| v != 0).count(),
                })
            })
            .collect();
        let summary = json!({
            "dry_run": true,
            "engine": "leviathan",
            "spec_id": spec.id,
            "spec_hash": spec.spec_hash(),
            "symbols": spec.symbols,
            "bars": loaded.ts.len(),
            "execution": spec.execution.mode,
            "stop_ticks": stop,
            "target_ticks": target,
            "features_ms": round_ms(features_ms),
            "signal_counts": signal_counts,
        });
        if !args.quiet {
            println!(
                "{}",
                serde_json::to_string_pretty(&summary).unwrap_or_default()
            );
        }
        return Ok(0);
    }

    let base_slip = spec.costs.slippage_ticks;

    // ---- main simulation ----
    let t2 = Instant::now();
    let output = run_one(
        args,
        &spec,
        &rules,
        &loaded,
        &masks,
        &instruments,
        stop,
        target,
        1.0,
        base_slip,
        mode,
        tf_ns,
        true,
        l2_snapshots.as_deref(),
        l2_intrabar.as_deref(),
        spec.execution.intrabar_l2_replay,
    )
    .map_err(|e| (4, e))?;
    let sim_ms = t2.elapsed().as_secs_f64() * 1000.0;
    log.log(
        "simulate",
        &format!(
            "trades={} simulate={:.1}ms equity_end={:.2}",
            output.trades.len(),
            sim_ms,
            output.final_equity
        ),
    );

    // ---- metrics ----
    let t3 = Instant::now();
    let full_sample = spec.backtest.full_sample
        || matches!(
            spec.backtest.oos_fraction,
            Some(x) if x <= 0.0
        );
    let bundle = compute_bundle(&output, &loaded.ts, &spec, full_sample);
    let metrics = bundle.metrics.clone();

    // DSR
    let mut dsr_val: Option<f64> = None;
    let dsr_cfg = spec.validation.dsr.clone();
    if dsr_cfg.is_some() || spec.validation.gate_b.min_dsr.is_some() {
        let n_trials = dsr_cfg.as_ref().map(|d| d.n_trials).unwrap_or(1);
        let sr_var = dsr_cfg.as_ref().and_then(|d| d.sr_variance);
        match deflated_sharpe_ratio(&bundle.daily, n_trials, sr_var) {
            Ok(v) => dsr_val = Some(v),
            Err(e) => log.log("dsr", &format!("DSR undefined: {e}")),
        }
    }
    // PBO
    let mut pbo_val: Option<f64> = None;
    let mut pbo_json = Value::Null;
    if let Some(matrix_path) = &args.pbo_matrix {
        let matrix = load_pbo_matrix(matrix_path).map_err(|e| (3, e))?;
        let pbo_cfg = spec.validation.pbo.clone();
        let max_combos = pbo_cfg.as_ref().map(|p| p.max_combos).unwrap_or(1000);
        let seed = pbo_cfg.as_ref().map(|p| p.seed).unwrap_or(42);
        let res = pbo_cscv(&matrix, max_combos, seed).map_err(|e| (3, e))?;
        pbo_val = Some(res.pbo);
        pbo_json = json!(res);
    } else if mode != ExecutionMode::Tick {
        match compute_grid_pbo(
            &spec,
            args,
            &rules,
            &feature_tables,
            &loaded,
            &instruments,
            stop,
            target,
            1.0,
            base_slip,
            mode,
            l2_snapshots.as_deref(),
            l2_intrabar.as_deref(),
            spec.execution.intrabar_l2_replay,
        ) {
            Ok(Some((value, val))) => {
                pbo_json = value;
                pbo_val = val;
                log.log(
                    "pbo",
                    "computed from walk_forward.param_grid (automatic matrix)",
                );
            }
            Ok(None) => {}
            Err(e) => return Err((4, format!("PBO auto: {e}"))),
        }
    }
    // Gates
    let gate_a = evaluate_gate(
        &gate_thresholds(&spec.validation.gate_a),
        &metrics,
        None,
        None,
    );
    let gate_b = evaluate_gate(
        &gate_thresholds(&spec.validation.gate_b),
        &metrics,
        dsr_val,
        pbo_val,
    );
    let metrics_ms = t3.elapsed().as_secs_f64() * 1000.0;

    // ---- validation extras ----
    let skip_extras = args.fail_fast && (!gate_a.passed() || !gate_b.passed());
    let mut stress_json = Value::Null;
    let mut mc_json = Value::Null;
    let mut wf_json = Value::Null;
    if !skip_extras {
        if let Some(stress) = &spec.validation.stress {
            let t = Instant::now();
            let stress_slip = (base_slip as f64 * stress.slippage_multiplier as f64).round() as i64;
            let s_out = run_one(
                args,
                &spec,
                &rules,
                &loaded,
                &masks,
                &instruments,
                stop,
                target,
                stress.fee_multiplier,
                stress_slip.max(0),
                mode,
                tf_ns,
                false,
                l2_snapshots.as_deref(),
                l2_intrabar.as_deref(),
                spec.execution.intrabar_l2_replay,
            )
            .map_err(|e| (4, e))?;
            let s_bundle = compute_bundle(&s_out, &loaded.ts, &spec, full_sample);
            let s_gate = evaluate_gate(
                &gate_thresholds(&spec.validation.gate_b),
                &s_bundle.metrics,
                dsr_val,
                pbo_val,
            );
            let pass = s_bundle.metrics.net_trade_pnl_usd > 0.0
                && s_bundle
                    .metrics
                    .net_sharpe
                    .map(|v| v >= 0.0)
                    .unwrap_or(false);
            stress_json = json!({
                "fee_multiplier": stress.fee_multiplier,
                "slippage_multiplier": stress.slippage_multiplier,
                "metrics": s_bundle.metrics,
                "gate_b": s_gate,
                "pass": pass,
                "simulate_ms": round_ms(t.elapsed().as_secs_f64() * 1000.0),
            });
            log.log("stress", &format!("pass={pass}"));
        }
        if let Some(mc) = &spec.validation.mc {
            let res = monte_carlo_block_bootstrap(&bundle.daily, mc.paths, mc.block_days, mc.seed);
            mc_json = json!(res);
            log.log(
                "mc",
                &format!("paths={} p50={}%", res.paths, res.p50_total_return_pct),
            );
        }
        if spec.validation.walk_forward.is_some() {
            let wf = execute_walk_forward(
                &spec,
                args,
                &rules,
                &feature_tables,
                &loaded,
                &masks,
                &instruments,
                stop,
                target,
                1.0,
                base_slip,
                mode,
                l2_snapshots.as_deref(),
                l2_intrabar.as_deref(),
                spec.execution.intrabar_l2_replay,
            )
            .map_err(|e| (4, e))?;
            wf_json = wf.unwrap_or(Value::Null);
            log.log("walk_forward", "completed");
        }
    }

    let verdict_pass = gate_a.passed() && gate_b.passed();
    let timings = json!({
        "load_ms": round_ms(load_ms),
        "features_ms": round_ms(features_ms),
        "simulate_ms": round_ms(sim_ms),
        "metrics_ms": round_ms(metrics_ms),
        "total_ms": round_ms(t_total.elapsed().as_secs_f64() * 1000.0),
    });
    let trades_json: Vec<Value> = output.trades.iter().map(trade_json).collect();
    let equity_sha256 = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for v in &output.equity {
            h.update(v.to_le_bytes());
        }
        format!("{:x}", h.finalize())
    };
    let result = json!({
        "engine": "leviathan",
        "engine_version": env!("CARGO_PKG_VERSION"),
        "spec_id": spec.id,
        "spec_hash": spec.spec_hash(),
        "data_fingerprint": loaded.fingerprint,
        "backend": "leviathan",
        "execution": match mode {
            ExecutionMode::Bar => "bars",
            ExecutionMode::Tick => "ticks",
            ExecutionMode::L2 => "l2",
        },
        "symbols": spec.symbols,
        "bars": loaded.ts.len(),
        "n_trades": output.trades.len(),
        "initial_cash_total_usd": round2(output.total_init),
        "net_pnl_usd": round2(output.final_equity - output.total_init),
        "equity_end": round2(output.final_equity),
        "equity_sha256": equity_sha256,
        "metrics": metrics,
        "per_symbol": per_symbol_stats(&output.trades),
        "gate_a": gate_a,
        "gate_b": gate_b,
        "verdict": if verdict_pass { "PASS" } else { "FAIL" },
        "walk_forward": wf_json,
        "stress": stress_json,
        "mc": mc_json,
        "dsr": dsr_val.map(|v| py_round(v, 6)),
        "pbo": pbo_json,
        "monthly_returns": bundle.monthly,
        "drawdown_episodes": bundle.episodes,
        "trades": trades_json,
        "timings_ms": timings,
        "validate_mode": validate_mode,
        "full_sample": full_sample,
        "oos_cut_idx": bundle.cut_idx,
        "params": spec.params,
    });

    // ---- write outputs ----
    let t4 = Instant::now();
    if let Some(out_dir) = &args.out {
        write_outputs(out_dir, &loaded.ts, &output, &bundle, &result).map_err(|e| (4, e))?;
    }
    let write_ms = t4.elapsed().as_secs_f64() * 1000.0;
    if !args.quiet {
        if args.out.is_some() {
            println!(
                "leviathan run: trades={} net_pnl={:.2} verdict={} ({:.1} ms)",
                output.trades.len(),
                output.final_equity - output.total_init,
                if verdict_pass { "PASS" } else { "FAIL" },
                t_total.elapsed().as_secs_f64() * 1000.0
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_default()
            );
        }
    }
    log.log("write", &format!("{:.1}ms", write_ms));
    let _ = GateResult {
        status: String::new(),
        checks: Vec::new(),
        reasons: Vec::new(),
    };
    if !verdict_pass {
        Ok(2)
    } else {
        Ok(0)
    }
}

fn round_ms(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}
fn round2(v: f64) -> f64 {
    py_round(v, 2)
}

fn run_options_mode(
    args: &RunArgs,
    spec: &StrategySpec,
    log: &LogCtx,
) -> Result<i32, (i32, String)> {
    if args.options.is_none() && args.options_chain.is_none() && args.options_trades.is_none() {
        return Err((
            3,
            "execution.mode=options requires --options, --options-chain or --options-trades"
                .to_string(),
        ));
    }
    let value: Value = match &args.options {
        Some(path) => {
            let text =
                fs::read_to_string(path).map_err(|e| (3, format!("{}: {e}", path.display())))?;
            serde_json::from_str(&text).map_err(|e| (3, format!("options JSON: {e}")))?
        }
        None => json!({}),
    };
    let mut positions: Vec<leviathan_core::options::OptionPosition> = Vec::new();
    let mut contracts: BTreeMap<String, leviathan_core::options::OptionContract> = BTreeMap::new();
    let mut seen_positions: BTreeSet<String> = BTreeSet::new();
    if let Some(pv) = value.get("positions") {
        let positions_val = pv
            .as_array()
            .ok_or_else(|| (3, "options JSON 'positions' must be an array".to_string()))?;
        for (i, p) in positions_val.iter().enumerate() {
            let contract_val = p
                .get("contract")
                .ok_or_else(|| (3, format!("options position {i} missing contract")))?;
            let contract: leviathan_core::options::OptionContract =
                serde_json::from_value(contract_val.clone())
                    .map_err(|e| (3, format!("options position {i} contract: {e}")))?;
            let qty = p
                .get("qty")
                .and_then(|v| v.as_f64())
                .ok_or_else(|| (3, format!("options position {i} missing qty")))?;
            let avg_price = p
                .get("avg_price")
                .and_then(|v| v.as_f64())
                .ok_or_else(|| (3, format!("options position {i} missing avg_price")))?;
            crate::options_io::register_contract(&mut contracts, &contract).map_err(|e| (3, e))?;
            if !seen_positions.insert(contract.symbol.clone()) {
                return Err((
                    3,
                    format!("options: duplicate position for {}", contract.symbol),
                ));
            }
            positions.push(
                leviathan_core::options::OptionPosition::new(contract, qty, avg_price)
                    .map_err(|e| (3, e))?,
            );
        }
    }
    let mut quotes: Vec<leviathan_core::options::OptionQuote> = match value.get("quotes") {
        Some(q) => {
            serde_json::from_value(q.clone()).map_err(|e| (3, format!("options quotes: {e}")))?
        }
        None => Vec::new(),
    };
    let chain_rows = match &args.options_chain {
        Some(path) => crate::options_io::load_option_chain(path).map_err(|e| (3, e))?,
        None => Vec::new(),
    };
    let chain_row_count = chain_rows.len();
    for row in &chain_rows {
        let contract = row.contract();
        crate::options_io::register_contract(&mut contracts, &contract).map_err(|e| (3, e))?;
        quotes.push(row.quote());
        if let Some(pos) = row.position_if_present().map_err(|e| (3, e))? {
            if !seen_positions.insert(pos.contract.symbol.clone()) {
                return Err((
                    3,
                    format!("options: duplicate position for {}", pos.contract.symbol),
                ));
            }
            positions.push(pos);
        }
    }
    let mut trade_rows_count = 0usize;
    if let Some(path) = &args.options_trades {
        let trades = crate::options_io::load_option_trades(path).map_err(|e| (3, e))?;
        trade_rows_count = trades.len();
        let trade_positions =
            leviathan_core::options::positions_from_option_trades(&trades, &contracts)
                .map_err(|e| (3, e))?;
        for pos in trade_positions {
            if !seen_positions.insert(pos.contract.symbol.clone()) {
                return Err((
                    3,
                    format!("options: duplicate position for {}", pos.contract.symbol),
                ));
            }
            positions.push(pos);
        }
    }
    if positions.is_empty() {
        return Err((
            3,
            "options: no positions provided (use --options positions, chain qty/avg_price, or --options-trades)"
                .to_string(),
        ));
    }
    let pricing = value.get("pricing").cloned().unwrap_or(Value::Null);
    let rate = pricing.get("rate").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let dividend_yield = pricing
        .get("dividend_yield")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let use_american = pricing
        .get("use_american")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let exercise_cfg = value.get("exercise").cloned().unwrap_or(Value::Null);
    let early_exercise = exercise_cfg
        .get("early_exercise")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let exercise_vol = exercise_cfg.get("vol").and_then(|v| v.as_f64());
    let exercise_steps = exercise_cfg
        .get("steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(200)
        .max(1) as usize;
    let data = load_data(args, spec).map_err(|e| (3, e))?;
    let bar_ts = data.ts.clone();
    let bar_close = data.bars[0].close.clone();
    let settlement_ts = bar_ts
        .last()
        .copied()
        .ok_or_else(|| (3, "empty underlying data".to_string()))?;
    let underlying_close_at = |ts_ns: i64| -> Option<f64> {
        let idx = bar_ts.partition_point(|&t| t <= ts_ns);
        if idx == 0 {
            None
        } else {
            Some(bar_close[idx - 1])
        }
    };
    let settlement_price = bar_close
        .last()
        .copied()
        .ok_or_else(|| (3, "empty underlying data".to_string()))?;
    let mut rows = Vec::new();
    let mut total_pnl = 0.0f64;
    let mut total_mid_pnl = 0.0f64;
    let mut quotes_mode = false;
    for pos in &positions {
        let mut row = json!({
            "symbol": pos.contract.symbol,
            "underlying": pos.contract.underlying,
            "strike": pos.contract.strike,
            "right": pos.contract.right,
            "qty": pos.qty,
            "avg_price": pos.avg_price,
            "settlement_price": settlement_price,
            "intrinsic": pos.contract.intrinsic(settlement_price),
        });
        let mut quote_iv = None;
        if !quotes.is_empty() {
            quotes_mode = true;
            let rep = pos
                .replay_quotes(
                    &quotes,
                    underlying_close_at,
                    rate,
                    dividend_yield,
                    use_american,
                )
                .map_err(|e| (3, e))?;
            quote_iv = rep.implied_vol;
            total_mid_pnl += rep.mid_pnl_usd;
            row["quote_replay"] = json!({
                "quotes": rep.quotes,
                "first_ts_ns": rep.first_ts_ns,
                "last_ts_ns": rep.last_ts_ns,
                "last_bid": rep.last_bid,
                "last_ask": rep.last_ask,
                "last_mid": py_round(rep.last_mid, 6),
                "mid_pnl_usd": py_round(rep.mid_pnl_usd, 6),
                "implied_vol": rep.implied_vol.map(|v| py_round(v, 6)),
                "model_price": rep.model_price.map(|v| py_round(v, 6)),
                "greeks": rep.greeks,
            });
        }
        let t_years = if pos.contract.expiry_ns > settlement_ts {
            (pos.contract.expiry_ns - settlement_ts) as f64 / (365.25 * 24.0 * 3600.0 * 1e9)
        } else {
            0.0
        };
        let vol = exercise_vol.or(quote_iv);
        let outcome = pos
            .settle_exercise(
                settlement_price,
                early_exercise,
                t_years,
                vol,
                rate,
                dividend_yield,
                exercise_steps,
            )
            .map_err(|e| (3, e))?;
        row["pnl_usd"] = json!(py_round(outcome.pnl_usd, 6));
        row["exercise_action"] = json!(outcome.action);
        row["cash_settled"] = json!(outcome.cash_settled);
        row["settlement_cash_flow_usd"] = json!(py_round(outcome.cash_flow_usd, 6));
        row["underlying_delivery_qty"] = json!(outcome.underlying_delivery_qty);
        total_pnl += outcome.pnl_usd;
        rows.push(row);
    }
    let result = json!({
        "engine": "leviathan",
        "engine_version": env!("CARGO_PKG_VERSION"),
        "spec_id": spec.id,
        "spec_hash": spec.spec_hash(),
        "backend": "leviathan",
        "execution": "options",
        "quotes_mode": quotes_mode,
        "settlement_underlying_price": settlement_price,
        "options_chain_rows": chain_row_count,
        "options_trade_rows": trade_rows_count,
        "early_exercise": early_exercise,
        "positions": rows,
        "total_pnl_usd": py_round(total_pnl, 6),
        "total_mid_pnl_usd": if quotes_mode { Some(py_round(total_mid_pnl, 6)) } else { None },
        "data_fingerprint": data.fingerprint,
    });
    if let Some(out_dir) = &args.out {
        fs::create_dir_all(out_dir).map_err(|e| (4, format!("{}: {e}", out_dir.display())))?;
        let pretty = serde_json::to_string_pretty(&result).unwrap_or_default();
        fs::write(out_dir.join("result.json"), format!("{pretty}\n"))
            .map_err(|e| (4, format!("{}: {e}", out_dir.join("result.json").display())))?;
    }
    if !args.quiet {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    }
    log.log(
        "options",
        &format!(
            "positions={} quotes_mode={} total_pnl={total_pnl:.2}",
            positions.len(),
            quotes_mode
        ),
    );
    Ok(0)
}

fn fmt_val(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Inspect a real data file (`.scid`, `.depth`, `.parquet`).
pub fn inspect(args: &InspectArgs) -> Result<i32, String> {
    let path = &args.data;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let out: Value = match ext.as_str() {
        "scid" => {
            let f = ScidFile::open(path)?;
            let n = f.len();
            let take = args.records.min(n);
            let mut ts_inc = true;
            let mut prev = i64::MIN;
            // Fast sample validation + first/last.
            let mut sample = Vec::new();
            for i in 0..take {
                let r = f.record(i);
                if i > 0 && r.ts_ns < prev {
                    ts_inc = false;
                }
                prev = r.ts_ns;
                sample.push(json!({
                    "ts_ns": r.ts_ns, "open": r.open, "high": r.high, "low": r.low,
                    "close": r.close, "num_trades": r.num_trades, "total_vol": r.total_vol,
                    "bid_vol": r.bid_vol, "ask_vol": r.ask_vol,
                }));
            }
            let first = f.record(0);
            let last = f.record(n - 1);
            json!({
                "format": "scid", "path": path.display().to_string(),
                "header_size": f.header.header_size, "record_size": f.header.record_size,
                "version": f.header.version, "count": n,
                "first": {"ts_ns": first.ts_ns, "open": first.open, "high": first.high, "low": first.low, "close": first.close},
                "last": {"ts_ns": last.ts_ns, "open": last.open, "high": last.high, "low": last.low, "close": last.close},
                "sample_monotonic": ts_inc,
                "sample": sample,
            })
        }
        "depth" => {
            let r = leviathan_data::DepthReader::open(path)?;
            let recs = r.read_limit(args.records.min(r.count))?;
            let sample: Vec<Value> = recs
                .iter()
                .map(|d| {
                    json!({
                        "ts_ns": d.ts_ns, "command": d.command, "flags": d.flags,
                        "num_orders": d.num_orders, "price_raw": d.price_raw, "quantity": d.quantity,
                    })
                })
                .collect();
            json!({
                "format": "depth", "path": path.display().to_string(),
                "count": r.count, "header_size": 64, "record_size": 24,
                "sample": sample,
            })
        }
        "parquet" | "pq" => match read_bars_parquet_with_extras(path) {
            Ok((bars, extras)) => json!({
                "format": "parquet", "path": path.display().to_string(),
                "rows": bars.len(),
                "first_ts": bars.ts.first(), "last_ts": bars.ts.last(),
                "first_close": bars.close.first(), "last_close": bars.close.last(),
                "extra_columns": extras.keys().collect::<Vec<_>>(),
                "validated": true,
            }),
            Err(_) => {
                let (rows, columns) = leviathan_data::parquet_file_info(path)?;
                json!({
                    "format": "parquet", "path": path.display().to_string(),
                    "rows": rows,
                    "columns": columns,
                    "validated": false,
                })
            }
        },
        _ => return Err(format!("unsupported data extension for {}", path.display())),
    };
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!("leviathan inspect {}", path.display());
        if let Some(obj) = out.as_object() {
            for (k, v) in obj {
                if k == "sample" {
                    println!(
                        "  sample: {} record(s)",
                        v.as_array().map(|a| a.len()).unwrap_or(0)
                    );
                } else {
                    println!("  {k}: {}", fmt_val(v));
                }
            }
        }
    }
    Ok(0)
}
