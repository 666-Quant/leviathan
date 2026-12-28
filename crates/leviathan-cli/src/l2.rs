//! L2 `.depth` replay into per-bar feature columns.

use std::collections::BTreeMap;

use leviathan_core::l2::{DepthEvent, L2BarSnapshot, L2FeatureState, L2Features};
use leviathan_data::depth::{validate_depth_record, DepthReader};

/// Replay a real Sierra `.depth` file into per-bar L2 feature columns aligned
/// to `bar_ts`. Fail-closed: missing, truncated, non-monotonic or unknown
/// command files are rejected; no synthetic depth is generated.
#[allow(clippy::type_complexity)]
pub fn replay_depth_features(
    depth_path: &std::path::Path,
    bar_ts: &[i64],
    tf_ns: i64,
    price_multiplier: f64,
    tick_size: f64,
    queue_position: bool,
    liquidity_consumption: bool,
) -> Result<
    (
        BTreeMap<String, Vec<f64>>,
        Vec<L2BarSnapshot>,
        Vec<Vec<L2BarSnapshot>>,
    ),
    String,
> {
    if !price_multiplier.is_finite() || price_multiplier <= 0.0 {
        return Err("L2: price_multiplier must be finite and positive".into());
    }
    if !tick_size.is_finite() || tick_size <= 0.0 {
        return Err("L2: tick_size must be finite and positive".into());
    }
    if tf_ns <= 0 {
        return Err("L2: timeframe must be positive".into());
    }
    let _ = (queue_position, liquidity_consumption);
    let reader = DepthReader::open(depth_path)?;
    let mut state = L2FeatureState::new();
    let mut by_bucket: BTreeMap<i64, L2Features> = BTreeMap::new();
    let mut snap_by_bucket: BTreeMap<i64, L2BarSnapshot> = BTreeMap::new();
    let mut path_by_bucket: BTreeMap<i64, Vec<L2BarSnapshot>> = BTreeMap::new();
    let mut last_ts = i64::MIN;
    for idx in 0..reader.count {
        let rec = reader.record(idx);
        validate_depth_record(&rec, idx)?;
        if idx > 0 && rec.ts_ns < last_ts {
            return Err(format!(
                "depth {}: non-monotonic timestamp at record {idx}",
                depth_path.display()
            ));
        }
        last_ts = rec.ts_ns;
        let event = DepthEvent {
            ts_ns: rec.ts_ns,
            command: rec.command,
            flags: rec.flags,
            num_orders: rec.num_orders,
            price: rec.price_raw as f64,
            quantity: rec.quantity,
        };
        if let Some(feat) = state.apply(&event, price_multiplier, tick_size, 10)? {
            let bucket = rec.ts_ns.div_euclid(tf_ns) * tf_ns;
            by_bucket.insert(bucket, feat);
            let snap = L2BarSnapshot::from_book(&state.book, rec.ts_ns);
            snap_by_bucket.insert(bucket, snap);
            let path = path_by_bucket.entry(bucket).or_default();
            // Preserve distinct chronological book states within the bar.
            if path.last().map(|s| s.ts_ns) != Some(snap.ts_ns) {
                path.push(snap);
            }
        }
    }
    if by_bucket.is_empty() {
        return Err(format!(
            "depth {}: no valid top-of-book snapshots produced",
            depth_path.display()
        ));
    }
    let n = bar_ts.len();
    let nan = || vec![f64::NAN; n];
    let mut obi = nan();
    let mut depth_imbalance = nan();
    let mut ofi = nan();
    let mut spread_ticks = nan();
    let mut microprice_dev = nan();
    let mut bid = nan();
    let mut ask = nan();
    let mut mid = nan();
    let mut spread = nan();
    let mut bid_qty = nan();
    let mut ask_qty = nan();
    let mut matched = 0usize;
    let mut snapshots: Vec<L2BarSnapshot> = Vec::with_capacity(n);
    let mut intrabar_paths: Vec<Vec<L2BarSnapshot>> = Vec::with_capacity(n);
    let mut last_snapshot = L2BarSnapshot::default();
    for (i, &ts) in bar_ts.iter().enumerate() {
        let bucket = ts.div_euclid(tf_ns) * tf_ns;
        let feat = by_bucket.range(..=bucket).next_back().map(|(_, f)| *f);
        if let Some(f) = feat {
            obi[i] = f.obi;
            depth_imbalance[i] = f.depth_imbalance;
            ofi[i] = f.ofi;
            spread_ticks[i] = f.spread_ticks;
            microprice_dev[i] = if tick_size > 0.0 {
                (f.microprice - f.mid) / tick_size
            } else {
                f64::NAN
            };
            bid[i] = f.bid;
            ask[i] = f.ask;
            mid[i] = f.mid;
            spread[i] = f.spread;
            bid_qty[i] = f.bid_qty;
            ask_qty[i] = f.ask_qty;
            if f.ts_ns.div_euclid(tf_ns) * tf_ns == bucket {
                matched += 1;
            }
        }
        if let Some((_, snap)) = snap_by_bucket.range(..=bucket).next_back() {
            last_snapshot = *snap;
        }
        let mut bar_snap = last_snapshot;
        bar_snap.ts_ns = ts;
        snapshots.push(bar_snap);
        let mut path = path_by_bucket.get(&bucket).cloned().unwrap_or_default();
        // Only use snapshots from this bar's own bucket; if none exist, leave
        // empty so the engine falls back to bar OHLC high-first replay.
        if path.is_empty() {
            path.clear();
        }
        intrabar_paths.push(path);
    }
    if matched == 0 {
        return Err(format!(
            "depth {}: no book snapshots align with bar timestamps",
            depth_path.display()
        ));
    }
    let mut out = BTreeMap::new();
    out.insert("obi".to_string(), obi);
    out.insert("depth_imbalance".to_string(), depth_imbalance);
    out.insert("ofi".to_string(), ofi);
    out.insert("spread_ticks".to_string(), spread_ticks);
    out.insert("microprice_dev".to_string(), microprice_dev);
    out.insert("l2_bid".to_string(), bid);
    out.insert("l2_ask".to_string(), ask);
    out.insert("l2_mid".to_string(), mid);
    out.insert("l2_spread".to_string(), spread);
    out.insert("l2_bid_qty".to_string(), bid_qty);
    out.insert("l2_ask_qty".to_string(), ask_qty);
    Ok((out, snapshots, intrabar_paths))
}
