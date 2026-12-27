#![allow(clippy::needless_range_loop)]
//! Feature registry and streaming feature computation (L1 + derived rolling /
//! session / CME day features matching `python/shared/features.py`).

use std::collections::BTreeMap;

use leviathan_data::calendar::{chicago_minute_of_day, trading_day_id};
use leviathan_data::scid::BarColumns;

pub type FeatureTable = BTreeMap<String, Vec<f64>>;

/// Base columns always available to rule expressions.
pub const BASE_COLUMNS: &[&str] = &[
    "open",
    "high",
    "low",
    "close",
    "volume",
    "buy_vol",
    "sell_vol",
    "num_trades",
    "trade_count",
    "mid",
    "vwap",
    "microprice",
    "microprice_dev",
    "spread_ticks",
    "delta_norm",
    "trade_imbalance",
    "cvd",
    "bar_index",
];

/// Derived features computed over the combined multi-day bar table.
pub const DERIVED_FEATURES: &[&str] = &[
    "session_vwap",
    "cum_delta_norm",
    "prior_day_high",
    "prior_day_low",
    "prior_day_close",
    "session_open",
    "prev_high_20",
    "prev_low_20",
    "sma_20",
    "atr_14",
    "rel_volume_20",
    "rth_minute",
    "or_high_30m",
    "or_low_30m",
    "ema_9",
    "ema_21",
    "rsi_14",
    "bb_std_20",
    "bb_width_20",
    "macd_hist",
    "rth_open",
    "on_high",
    "on_low",
    "rth_gap_pts",
];

/// Known feature names accepted in a strategy spec.
pub const KNOWN_FEATURES: &[&str] = &[
    "microprice_dev",
    "ofi",
    "delta_norm",
    "spread_ticks",
    "depth_imbalance",
    "obi",
    "trade_imbalance",
    "trade_count",
    "volume",
    "mid",
    "vwap",
    "session_vwap",
    "cum_delta_norm",
    "prior_day_high",
    "prior_day_low",
    "prior_day_close",
    "session_open",
    "prev_high_20",
    "prev_low_20",
    "sma_20",
    "atr_14",
    "rel_volume_20",
    "rth_minute",
    "or_high_30m",
    "or_low_30m",
    "ema_9",
    "ema_21",
    "rsi_14",
    "bb_std_20",
    "bb_width_20",
    "macd_hist",
    "rth_open",
    "on_high",
    "on_low",
    "rth_gap_pts",
    "cvd",
    "open",
    "high",
    "low",
    "close",
    "buy_vol",
    "sell_vol",
    "num_trades",
    "bar_index",
];

pub fn is_known_feature(name: &str) -> bool {
    KNOWN_FEATURES.contains(&name)
}

/// Build the feature table for a bar table.
///
/// `extra_columns` carries precomputed columns (e.g. from a feature-bars
/// Parquet with L2 `obi`/`depth_imbalance`/`ofi`/`microprice_dev`); they are
/// merged as-is. Only columns named in `requested` plus the base OHLCV columns
/// are materialized unless a derived feature requires the shared derived pass.
pub fn build_feature_table(
    bars: &BarColumns,
    extra_columns: &BTreeMap<String, Vec<f64>>,
    requested: &[String],
) -> Result<FeatureTable, String> {
    let n = bars.len();
    for (name, col) in extra_columns {
        if col.len() != n {
            return Err(format!(
                "feature column {name} length {} != bar count {n}",
                col.len()
            ));
        }
    }
    let mut out: FeatureTable = BTreeMap::new();

    // Base OHLCV columns.
    out.insert("open".into(), bars.open.clone());
    out.insert("high".into(), bars.high.clone());
    out.insert("low".into(), bars.low.clone());
    out.insert("close".into(), bars.close.clone());
    out.insert("volume".into(), bars.volume.clone());
    out.insert("buy_vol".into(), bars.buy_vol.clone());
    out.insert("sell_vol".into(), bars.sell_vol.clone());
    out.insert("num_trades".into(), bars.num_trades.clone());
    out.insert("trade_count".into(), bars.num_trades.clone());
    out.insert(
        "bar_index".into(),
        (0..n).map(|i| i as f64).collect::<Vec<f64>>(),
    );

    let get_extra = |name: &str| -> Option<&Vec<f64>> { extra_columns.get(name) };

    // mid / vwap / microprice / spread / delta features.
    let mid = if let Some(v) = get_extra("mid") {
        v.clone()
    } else {
        (0..n).map(|i| (bars.high[i] + bars.low[i]) / 2.0).collect()
    };
    let vwap = if let Some(v) = get_extra("vwap") {
        v.clone()
    } else {
        (0..n)
            .map(|i| (bars.high[i] + bars.low[i] + bars.close[i]) / 3.0)
            .collect()
    };
    let microprice = if let Some(v) = get_extra("microprice") {
        v.clone()
    } else {
        mid.clone()
    };
    let mut microprice_dev = Vec::with_capacity(n);
    let mut spread_ticks = Vec::with_capacity(n);
    let mut delta_norm = Vec::with_capacity(n);
    let mut trade_imbalance = Vec::with_capacity(n);
    let mut cvd = Vec::with_capacity(n);
    let mut cum_delta = 0.0f64;
    // Spread ticks from approximate per-bar high-low range when no L2/quote
    // column exists; precomputed parquet columns override below.
    let tick_guess = bars
        .high
        .iter()
        .zip(bars.low.iter())
        .map(|(h, l)| (h - l).abs())
        .filter(|x| *x > 0.0)
        .fold(f64::INFINITY, f64::min);
    let tick = if tick_guess.is_finite() && tick_guess > 0.0 {
        tick_guess
    } else {
        0.25
    };
    for i in 0..n {
        microprice_dev.push((microprice[i] - mid[i]) / tick);
        spread_ticks.push(((bars.high[i] - bars.low[i]) / tick).round());
        let v = bars.volume[i];
        let d = if v > 0.0 && v.is_finite() {
            (bars.buy_vol[i] - bars.sell_vol[i]) / v
        } else {
            0.0
        };
        delta_norm.push(if d.is_finite() { d } else { 0.0 });
        let denom = bars.buy_vol[i] + bars.sell_vol[i];
        let ti = if denom > 0.0 {
            (bars.buy_vol[i] - bars.sell_vol[i]) / denom
        } else {
            0.0
        };
        trade_imbalance.push(ti);
        cum_delta += bars.buy_vol[i] - bars.sell_vol[i];
        cvd.push(cum_delta);
    }
    out.insert("mid".into(), mid.clone());
    out.insert("vwap".into(), vwap.clone());
    out.insert("microprice".into(), microprice.clone());
    out.insert(
        "microprice_dev".into(),
        get_extra("microprice_dev")
            .cloned()
            .unwrap_or(microprice_dev),
    );
    out.insert(
        "spread_ticks".into(),
        get_extra("spread_ticks").cloned().unwrap_or(spread_ticks),
    );
    out.insert(
        "delta_norm".into(),
        get_extra("delta_norm").cloned().unwrap_or(delta_norm),
    );
    out.insert("trade_imbalance".into(), trade_imbalance);
    out.insert("cvd".into(), cvd);
    for name in ["ofi", "depth_imbalance", "obi"] {
        if let Some(col) = get_extra(name) {
            out.insert(name.into(), col.clone());
        } else if requested.iter().any(|r| r == name) {
            return Err(format!(
                "feature {name:?} requires real L2/quote columns (not available in L1 data)"
            ));
        }
    }
    for (name, col) in extra_columns {
        out.insert(name.clone(), col.clone());
    }

    let needs_derived = requested
        .iter()
        .any(|r| DERIVED_FEATURES.contains(&r.as_str()));
    if needs_derived {
        compute_derived(bars, &mid, &vwap, &mut out);
    }

    // Unknown requested feature fails closed (except known base/derived names).
    for name in requested {
        if !out.contains_key(name) && !KNOWN_FEATURES.contains(&name.as_str()) {
            return Err(format!("unknown feature {name:?}"));
        }
        if !out.contains_key(name) {
            return Err(format!(
                "feature {name:?} is known but unavailable in this data mode"
            ));
        }
    }
    Ok(out)
}

fn nans(n: usize) -> Vec<f64> {
    vec![f64::NAN; n]
}

/// Compute all derived features (matching `add_derived_features`).
fn compute_derived(bars: &BarColumns, mid: &[f64], vwap: &[f64], out: &mut FeatureTable) {
    let n = bars.len();
    let ts = &bars.ts;
    let closes = &bars.close;
    let highs = &bars.high;
    let lows = &bars.low;
    let vols = &bars.volume;
    let buys = &bars.buy_vol;
    let sells = &bars.sell_vol;

    let mut svwap = nans(n);
    let mut cd_norm = nans(n);
    let mut prior_dh = nans(n);
    let mut prior_dl = nans(n);
    let mut prior_dc = nans(n);
    let mut session_open = nans(n);
    let mut rth_minute = nans(n);
    let mut or_high = nans(n);
    let mut or_low = nans(n);
    let mut prev_high = nans(n);
    let mut prev_low = nans(n);
    let mut sma20 = nans(n);
    let mut atr14 = nans(n);
    let mut rel_vol = nans(n);
    let mut ema9_arr = nans(n);
    let mut ema21_arr = nans(n);
    let mut rsi14_arr = nans(n);
    let mut bb_std = nans(n);
    let mut bb_width = nans(n);
    let mut macd_hist = nans(n);
    let mut rth_open_arr = nans(n);
    let mut on_high_arr = nans(n);
    let mut on_low_arr = nans(n);
    let mut rth_gap = nans(n);

    // Day runs by CME trading day.
    let day_ids: Vec<i32> = ts.iter().map(|&t| trading_day_id(t)).collect();
    let minutes: Vec<i64> = ts.iter().map(|&t| chicago_minute_of_day(t)).collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < n {
        let mut j = i + 1;
        while j < n && day_ids[j] == day_ids[i] {
            j += 1;
        }
        runs.push((i, j));
        i = j;
    }
    // Precompute per-run aggregates.
    struct DayAgg {
        start: usize,
        end: usize,
        dh: f64,
        dl: f64,
        dc: f64,
        do_: f64,
        oh: f64,
        ol: f64,
        has_or: bool,
        onh: f64,
        onl: f64,
        has_on: bool,
        rth_open: f64,
        has_rth_open: bool,
    }
    let mut aggs: Vec<DayAgg> = Vec::with_capacity(runs.len());
    for &(s, e) in &runs {
        let mut dh = f64::NEG_INFINITY;
        let mut dl = f64::INFINITY;
        for k in s..e {
            if highs[k].is_finite() && highs[k] > dh {
                dh = highs[k];
            }
            if lows[k].is_finite() && lows[k] < dl {
                dl = lows[k];
            }
        }
        let dc = closes[e - 1];
        let do_ = closes[s];
        let mut oh = f64::NEG_INFINITY;
        let mut ol = f64::INFINITY;
        let mut has_or = false;
        let mut onh = f64::NEG_INFINITY;
        let mut onl = f64::INFINITY;
        let mut has_on = false;
        let mut rth_open = f64::NAN;
        let mut has_rth_open = false;
        for k in s..e {
            let m = minutes[k];
            if (510..540).contains(&m) {
                has_or = true;
                if highs[k] > oh {
                    oh = highs[k];
                }
                if lows[k] < ol {
                    ol = lows[k];
                }
            }
            if !(510..1020).contains(&m) {
                has_on = true;
                if highs[k] > onh {
                    onh = highs[k];
                }
                if lows[k] < onl {
                    onl = lows[k];
                }
            }
            if !has_rth_open && (510..900).contains(&m) {
                rth_open = closes[k];
                has_rth_open = true;
            }
        }
        aggs.push(DayAgg {
            start: s,
            end: e,
            dh,
            dl,
            dc,
            do_,
            oh,
            ol,
            has_or,
            onh,
            onl,
            has_on,
            rth_open,
            has_rth_open,
        });
    }
    let mut prev_agg: Option<(f64, f64, f64)> = None;
    for agg in &aggs {
        let mut cvol = 0.0;
        let mut cnotional = 0.0;
        let mut cdelta = 0.0;
        for k in agg.start..agg.end {
            let v = if vols[k].is_finite() && vols[k] > 0.0 {
                vols[k]
            } else {
                0.0
            };
            let pv = if vwap[k].is_finite() { vwap[k] } else { mid[k] };
            let b = if buys[k].is_finite() { buys[k] } else { 0.0 };
            let sv = if sells[k].is_finite() { sells[k] } else { 0.0 };
            cvol += v;
            cnotional += pv * v;
            cdelta += b - sv;
            svwap[k] = if cvol > 0.0 { cnotional / cvol } else { mid[k] };
            cd_norm[k] = if cvol > 0.0 { cdelta / cvol } else { 0.0 };
            session_open[k] = agg.do_;
            let prior_close = if let Some((_, _, dc)) = prev_agg {
                prior_dh[k] = prev_agg.unwrap().0;
                prior_dl[k] = prev_agg.unwrap().1;
                prior_dc[k] = dc;
                dc
            } else {
                f64::NAN
            };
            let m = minutes[k];
            rth_minute[k] = m as f64;
            if m >= 540 && agg.has_or {
                or_high[k] = agg.oh;
                or_low[k] = agg.ol;
            }
            if agg.has_rth_open && m >= 510 {
                rth_open_arr[k] = agg.rth_open;
                rth_gap[k] = if prior_close.is_finite() {
                    agg.rth_open - prior_close
                } else {
                    f64::NAN
                };
            }
            if m >= 510 && agg.has_on {
                on_high_arr[k] = agg.onh;
                on_low_arr[k] = agg.onl;
            }
        }
        prev_agg = Some((agg.dh, agg.dl, agg.dc));
    }

    // True range.
    let mut tr = vec![0.0f64; n];
    for k in 0..n {
        let pc = if k > 0 { closes[k - 1] } else { closes[k] };
        tr[k] = (highs[k] - lows[k])
            .max((highs[k] - pc).abs())
            .max((lows[k] - pc).abs());
    }

    let mut csum = 0.0f64;
    let mut trsum = 0.0f64;
    let mut sum_gain = 0.0f64;
    let mut sum_loss = 0.0f64;
    let mut e9 = closes[0];
    let mut e21 = closes[0];
    let mut e12 = closes[0];
    let mut e26 = closes[0];
    let mut sig = 0.0f64;
    let a9 = 2.0 / 10.0;
    let a21 = 2.0 / 22.0;
    let a12 = 2.0 / 13.0;
    let a26 = 2.0 / 27.0;
    let mut ph_buf: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    let mut pl_buf: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for k in 0..n {
        let c = closes[k];
        let v = if vols[k].is_finite() { vols[k] } else { 0.0 };
        csum += c;
        trsum += tr[k];
        if k >= 20 {
            csum -= closes[k - 20];
        }
        if k >= 14 {
            trsum -= tr[k - 14];
        }
        if k > 0 {
            let diff = c - closes[k - 1];
            if diff > 0.0 {
                sum_gain += diff;
            } else if diff < 0.0 {
                sum_loss += -diff;
            }
            if k >= 15 {
                let od = closes[k - 14] - closes[k - 15];
                if od > 0.0 {
                    sum_gain -= od;
                } else if od < 0.0 {
                    sum_loss -= -od;
                }
            }
        }
        e9 = a9 * c + (1.0 - a9) * e9;
        e21 = a21 * c + (1.0 - a21) * e21;
        e12 = a12 * c + (1.0 - a12) * e12;
        e26 = a26 * c + (1.0 - a26) * e26;
        let macd_line = e12 - e26;
        sig = a9 * macd_line + (1.0 - a9) * sig;
        if k >= 20 {
            while let Some(&front) = ph_buf.front() {
                if front < k - 20 {
                    ph_buf.pop_front();
                } else {
                    break;
                }
            }
            while let Some(&front) = pl_buf.front() {
                if front < k - 20 {
                    pl_buf.pop_front();
                } else {
                    break;
                }
            }
            // Window is [k-20, k-1]; the monotonic deques hold candidate indices
            // pushed at the end of previous iterations.
            let ph = ph_buf
                .front()
                .map(|&idx| highs[idx])
                .unwrap_or(f64::NEG_INFINITY);
            let pl = pl_buf
                .front()
                .map(|&idx| lows[idx])
                .unwrap_or(f64::INFINITY);
            prev_high[k] = ph;
            prev_low[k] = pl;
        }
        if k >= 19 {
            let mean = csum / 20.0;
            sma20[k] = mean;
            let mut ss = 0.0;
            for j in (k - 19)..=k {
                let d = closes[j] - mean;
                ss += d * d;
            }
            let std = (ss / 20.0).sqrt();
            bb_std[k] = std;
            bb_width[k] = if mean != 0.0 {
                4.0 * std / mean
            } else {
                f64::NAN
            };
        }
        if k >= 13 {
            atr14[k] = trsum / 14.0;
        }
        if k >= 14 {
            let ag = sum_gain / 14.0;
            let al = sum_loss / 14.0;
            rsi14_arr[k] = if al == 0.0 {
                if ag == 0.0 {
                    50.0
                } else {
                    100.0
                }
            } else {
                100.0 - 100.0 / (1.0 + ag / al)
            };
        }
        if k >= 20 {
            let mut pvsum = 0.0;
            for j in (k - 20)..k {
                if vols[j].is_finite() {
                    pvsum += vols[j];
                }
            }
            let pvmean = pvsum / 20.0;
            rel_vol[k] = if pvmean > 0.0 { v / pvmean } else { f64::NAN };
        }
        ema9_arr[k] = e9;
        ema21_arr[k] = e21;
        macd_hist[k] = macd_line - sig;
        // maintain monotonic deques for prior 20-bar high/low
        while let Some(&last) = ph_buf.back() {
            if highs[last] <= highs[k] {
                ph_buf.pop_back();
            } else {
                break;
            }
        }
        ph_buf.push_back(k);
        while let Some(&last) = pl_buf.back() {
            if lows[last] >= lows[k] {
                pl_buf.pop_back();
            } else {
                break;
            }
        }
        pl_buf.push_back(k);
    }

    out.insert("session_vwap".into(), svwap);
    out.insert("cum_delta_norm".into(), cd_norm);
    out.insert("prior_day_high".into(), prior_dh);
    out.insert("prior_day_low".into(), prior_dl);
    out.insert("prior_day_close".into(), prior_dc);
    out.insert("session_open".into(), session_open);
    out.insert("prev_high_20".into(), prev_high);
    out.insert("prev_low_20".into(), prev_low);
    out.insert("sma_20".into(), sma20);
    out.insert("atr_14".into(), atr14);
    out.insert("rel_volume_20".into(), rel_vol);
    out.insert("rth_minute".into(), rth_minute);
    out.insert("or_high_30m".into(), or_high);
    out.insert("or_low_30m".into(), or_low);
    out.insert("ema_9".into(), ema9_arr);
    out.insert("ema_21".into(), ema21_arr);
    out.insert("rsi_14".into(), rsi14_arr);
    out.insert("bb_std_20".into(), bb_std);
    out.insert("bb_width_20".into(), bb_width);
    out.insert("macd_hist".into(), macd_hist);
    out.insert("rth_open".into(), rth_open_arr);
    out.insert("on_high".into(), on_high_arr);
    out.insert("on_low".into(), on_low_arr);
    out.insert("rth_gap_pts".into(), rth_gap);
}

/// Convenience wrapper used by CLI/tests.
pub fn compute_features(
    bars: &BarColumns,
    extra_columns: &BTreeMap<String, Vec<f64>>,
    requested: &[String],
) -> Result<FeatureTable, String> {
    build_feature_table(bars, extra_columns, requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars() -> BarColumns {
        let n = 60;
        let mut b = BarColumns::default();
        for i in 0..n {
            let c = 100.0 + (i as f64) * 0.1;
            b.ts.push(1_700_000_000_000_000_000 + i as i64 * 1_000_000_000);
            b.open.push(c - 0.05);
            b.high.push(c + 0.2);
            b.low.push(c - 0.2);
            b.close.push(c);
            b.volume.push(10.0 + i as f64);
            b.buy_vol.push(6.0);
            b.sell_vol.push(4.0);
            b.num_trades.push(10.0);
        }
        b
    }

    #[test]
    fn rolling_features_match_shape() {
        let b = bars();
        let req: Vec<String> = [
            "sma_20",
            "ema_9",
            "rsi_14",
            "atr_14",
            "prev_high_20",
            "session_vwap",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let tab = build_feature_table(&b, &BTreeMap::new(), &req).unwrap();
        let n = b.len();
        for k in req {
            assert_eq!(tab[&k].len(), n);
        }
        assert!(tab["sma_20"][18].is_nan());
        assert!((tab["sma_20"][19] - 100.95).abs() < 1e-9);
        assert!(tab["atr_14"][13].is_finite());
        assert!(tab["prev_high_20"][20].is_finite());
        assert!((tab["ema_9"][0] - 100.0).abs() < 1e-12);
    }

    #[test]
    fn missing_l2_feature_fails_closed() {
        let b = bars();
        let req = vec!["obi".to_string()];
        assert!(build_feature_table(&b, &BTreeMap::new(), &req).is_err());
    }
}
