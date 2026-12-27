#![allow(
    clippy::needless_range_loop,
    clippy::excessive_precision,
    clippy::approx_constant
)]
//! Metrics, drawdown statistics, Gate A/B evaluation, walk-forward splits,
//! stress comparison, Monte Carlo block bootstrap, DSR and PBO/CSCV.

use chrono::NaiveDate;
use leviathan_core::py_round;
use serde::{Deserialize, Serialize};

pub const TRADING_DAYS_PER_MONTH: f64 = 21.0;
pub const PERIOD_MONTH_THRESHOLD_DAYS: usize = 60;

#[inline]
fn finite_or_none(v: f64) -> Option<f64> {
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

#[inline]
fn round_opt(v: f64, digits: i32) -> Option<f64> {
    finite_or_none(v).map(|x| py_round(x, digits))
}

#[inline]
fn round_num(v: f64, digits: i32) -> f64 {
    if v.is_finite() {
        py_round(v, digits)
    } else {
        0.0
    }
}

/// Normalize a statistic without capping: finite -> raw, NaN with zero mean ->
/// 0.0, NaN/inf with non-zero mean -> undefined (NaN).
fn stat_value(raw: f64, mean: f64) -> f64 {
    if raw.is_nan() {
        if mean.abs() <= 1e-15 {
            0.0
        } else {
            f64::NAN
        }
    } else if raw.is_infinite() {
        f64::NAN
    } else {
        raw
    }
}

fn is_constant(x: &[f64]) -> bool {
    let mut first: Option<f64> = None;
    for &v in x {
        if v.is_finite() {
            match first {
                None => first = Some(v),
                Some(f) if f != v => return false,
                _ => {}
            }
        }
    }
    true
}

pub fn mean(x: &[f64]) -> f64 {
    if x.is_empty() {
        0.0
    } else {
        x.iter().sum::<f64>() / x.len() as f64
    }
}

/// Sample standard deviation (ddof=1) matching NumPy `np.std(x, ddof=1)`.
pub fn std_ddof1(x: &[f64]) -> f64 {
    if x.len() < 2 {
        return f64::NAN;
    }
    let m = mean(x);
    let ss: f64 = x.iter().map(|&v| (v - m) * (v - m)).sum();
    (ss / (x.len() - 1) as f64).sqrt()
}

/// Population standard deviation (ddof=0) matching NumPy `np.std(x)`.
pub fn std_ddof0(x: &[f64]) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    let m = mean(x);
    let ss: f64 = x.iter().map(|&v| (v - m) * (v - m)).sum();
    (ss / x.len() as f64).sqrt()
}

pub fn daily_returns(eq_day_last: &[f64], base: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(eq_day_last.len());
    let mut prev = base;
    for &v in eq_day_last {
        out.push(v / prev - 1.0);
        prev = v;
    }
    out
}

pub fn sharpe_from_daily(daily_ret: &[f64], periods_per_year: f64) -> f64 {
    let x: Vec<f64> = daily_ret
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if x.len() < 2 {
        return f64::NAN;
    }
    let m = mean(&x);
    let sd = std_ddof1(&x);
    if sd == 0.0 || is_constant(&x) {
        if m == 0.0 {
            return 0.0;
        }
        return f64::NAN;
    }
    m / sd * periods_per_year.sqrt()
}

pub fn sortino_from_daily(daily_ret: &[f64]) -> f64 {
    let x: Vec<f64> = daily_ret
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if x.len() < 2 {
        return f64::NAN;
    }
    let m = mean(&x);
    let adj: Vec<f64> = x.iter().map(|&v| v.min(0.0)).collect();
    let down = (adj.iter().map(|v| v * v).sum::<f64>() / adj.len() as f64).sqrt() * 252f64.sqrt();
    if down == 0.0 {
        return if m == 0.0 { 0.0 } else { f64::NAN };
    }
    m * 252.0 / down
}

pub fn calmar_from_daily(daily_ret: &[f64]) -> f64 {
    let x: Vec<f64> = daily_ret
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if x.len() < 2 {
        return f64::NAN;
    }
    let mut cum = Vec::with_capacity(x.len());
    let mut c = 1.0;
    for &r in &x {
        c *= 1.0 + r;
        cum.push(c);
    }
    let mut peak = f64::NEG_INFINITY;
    let mut mdd = 0.0f64;
    for &v in &cum {
        if v > peak {
            peak = v;
        }
        let dd = v / peak - 1.0;
        if dd < mdd {
            mdd = dd;
        }
    }
    if mdd == 0.0 {
        return if mean(&x) == 0.0 { 0.0 } else { f64::NAN };
    }
    let end_value = *cum.last().unwrap();
    let ann = end_value.powf(252.0 / x.len() as f64) - 1.0;
    if !ann.is_finite() {
        return f64::NAN;
    }
    ann / mdd.abs()
}

pub fn raw_daily_sharpe(daily_ret: &[f64]) -> f64 {
    let x: Vec<f64> = daily_ret
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if x.len() < 2 {
        return f64::NAN;
    }
    let sd = std_ddof1(&x);
    if sd == 0.0 || is_constant(&x) {
        return f64::NAN;
    }
    mean(&x) / sd
}

/// Bar-level max drawdown percent and longest drawdown duration in bars.
pub fn drawdown_stats(eq: &[f64]) -> (f64, usize) {
    let eq: Vec<f64> = eq.iter().copied().filter(|v| v.is_finite()).collect();
    if eq.is_empty() {
        return (0.0, 0);
    }
    let mut peak = f64::NEG_INFINITY;
    let mut mdd = 0.0f64;
    for &v in &eq {
        if v > peak {
            peak = v;
        }
        let dd = v / peak - 1.0;
        if dd < mdd {
            mdd = dd;
        }
    }
    let mdd_pct = mdd.abs() * 100.0;
    if mdd_pct == 0.0 || eq.len() < 2 {
        return (if mdd_pct.is_finite() { mdd_pct } else { 0.0 }, 0);
    }
    // Longest maximal run of bars where eq[i] < running peak[i-1]; duration =
    // run_length + 1 (the peak bar counts).
    let mut peak_prev = eq[0];
    let mut cur_run = 0usize;
    let mut max_run = 0usize;
    for i in 1..eq.len() {
        if eq[i] < peak_prev {
            cur_run += 1;
            if cur_run > max_run {
                max_run = cur_run;
            }
        } else {
            cur_run = 0;
        }
        if eq[i] > peak_prev {
            peak_prev = eq[i];
        }
    }
    (if mdd_pct.is_finite() { mdd_pct } else { 0.0 }, max_run + 1)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TradeStats {
    pub trades: usize,
    pub profit_factor: Option<f64>,
    pub win_rate: Option<f64>,
    pub avg_trade_usd: Option<f64>,
    pub avg_win_usd: Option<f64>,
    pub avg_loss_usd: Option<f64>,
    pub expectancy_usd: Option<f64>,
    pub gross_win_usd: f64,
    pub gross_loss_usd: f64,
    pub net_trade_pnl_usd: f64,
    pub top_trade_pnl_frac: Option<f64>,
}

pub fn trade_stats_from_pnls(trade_pnls: &[f64]) -> TradeStats {
    let pnls: Vec<f64> = trade_pnls
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    let n = pnls.len();
    if n == 0 {
        return TradeStats::default();
    }
    let wins: Vec<f64> = pnls.iter().copied().filter(|&v| v > 0.0).collect();
    let losses: Vec<f64> = pnls.iter().copied().filter(|&v| v < 0.0).collect();
    let net: f64 = pnls.iter().sum();
    let gross_win: f64 = wins.iter().sum();
    let gross_loss: f64 = -losses.iter().sum::<f64>();
    let pf = if gross_loss > 0.0 {
        Some(gross_win / gross_loss)
    } else if gross_win <= 0.0 {
        Some(0.0)
    } else {
        None
    };
    let top = pnls.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let top_frac = if net > 0.0 && top.is_finite() {
        Some(top / net)
    } else {
        None
    };
    let m = mean(&pnls);
    TradeStats {
        trades: n,
        profit_factor: pf,
        win_rate: Some(wins.len() as f64 / n as f64),
        avg_trade_usd: Some(m),
        avg_win_usd: if wins.is_empty() {
            None
        } else {
            Some(mean(&wins))
        },
        avg_loss_usd: if losses.is_empty() {
            None
        } else {
            Some(mean(&losses))
        },
        expectancy_usd: Some(m),
        gross_win_usd: gross_win,
        gross_loss_usd: gross_loss,
        net_trade_pnl_usd: if net.is_finite() { net } else { 0.0 },
        top_trade_pnl_frac: top_frac,
    }
}

/// Monthly return entry (for reporting).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MonthlyReturn {
    pub month: String,
    pub return_pct: f64,
}

/// Drawdown episode (bar-level).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DrawdownEpisode {
    pub start_idx: usize,
    pub end_idx: usize,
    pub depth_pct: f64,
    pub duration_bars: usize,
}

/// Find drawdown episodes from an equity curve.
pub fn drawdown_episodes(eq: &[f64]) -> Vec<DrawdownEpisode> {
    let mut out = Vec::new();
    if eq.is_empty() {
        return out;
    }
    let mut peak = eq[0];
    let mut peak_idx = 0usize;
    let mut in_dd = false;
    let mut trough = eq[0];
    let mut trough_idx = 0usize;
    for (i, &v) in eq.iter().enumerate().skip(1) {
        if v >= peak {
            if in_dd {
                let depth = (1.0 - trough / peak) * 100.0;
                out.push(DrawdownEpisode {
                    start_idx: peak_idx,
                    end_idx: i,
                    depth_pct: depth.max(0.0),
                    duration_bars: i - peak_idx,
                });
                in_dd = false;
            }
            if v > peak {
                peak = v;
                peak_idx = i;
                trough = v;
                trough_idx = i;
            }
        } else if v < peak {
            if !in_dd {
                in_dd = true;
                trough = v;
                trough_idx = i;
            } else if v < trough {
                trough = v;
                trough_idx = i;
            }
        }
    }
    if in_dd {
        let depth = (1.0 - trough / peak) * 100.0;
        out.push(DrawdownEpisode {
            start_idx: peak_idx,
            end_idx: trough_idx.max(peak_idx),
            depth_pct: depth.max(0.0),
            duration_bars: eq.len() - peak_idx,
        });
    }
    out
}

/// Period-end indices into the day-end array: monthly when the sample spans
/// >= 60 trading days, otherwise every trading day.
pub fn period_end_indices(day_ids: &[i32]) -> Vec<usize> {
    let n = day_ids.len();
    if n == 0 {
        return Vec::new();
    }
    if n < PERIOD_MONTH_THRESHOLD_DAYS {
        return (0..n).collect();
    }
    let mut out = Vec::new();
    for i in 0..n {
        let is_last = i + 1 == n || {
            let a = day_id_to_date(day_ids[i]);
            let b = day_id_to_date(day_ids[i + 1]);
            (a.year(), a.month()) != (b.year(), b.month())
        };
        if is_last {
            out.push(i);
        }
    }
    out
}

use chrono::Datelike;

pub fn day_id_to_date(day_id: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).unwrap() + chrono::Duration::days(day_id as i64)
}

/// Full metric dictionary (field names match existing Stage 2 `metrics.py`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub trades: usize,
    pub trades_per_month: Option<f64>,
    pub net_return_pct: f64,
    pub net_sharpe: Option<f64>,
    pub sharpe_daily_raw: Option<f64>,
    pub sortino: Option<f64>,
    pub profit_factor: Option<f64>,
    pub max_drawdown_pct: f64,
    pub max_drawdown_duration_bars: usize,
    pub calmar: Option<f64>,
    pub win_rate: Option<f64>,
    pub avg_trade_usd: Option<f64>,
    pub avg_win_usd: Option<f64>,
    pub avg_loss_usd: Option<f64>,
    pub expectancy_usd: Option<f64>,
    pub gross_win_usd: f64,
    pub gross_loss_usd: f64,
    pub net_trade_pnl_usd: f64,
    pub top_trade_pnl_frac: Option<f64>,
    pub top_period_pnl_frac: Option<f64>,
    pub positive_periods: usize,
    pub n_periods: usize,
    pub n_days: usize,
    pub oos_sharpe: Option<f64>,
    pub oos_pnl_pct: Option<f64>,
}

/// Compute metrics from normalized equity (`eq` where initial capital = 1.0),
/// the day-end indices into `eq`, and trade PnLs. `cut_idx` marks the first OOS
/// bar when OOS metrics should be computed (`include_oos=true`).
pub fn compute_metrics(
    eq: &[f64],
    day_end_idx: &[usize],
    trade_pnls: &[f64],
    cut_idx: Option<usize>,
) -> Metrics {
    let eq_vec: Vec<f64> = if eq.is_empty() {
        vec![1.0]
    } else {
        eq.to_vec()
    };
    let eq_day_last: Vec<f64> = day_end_idx
        .iter()
        .filter_map(|&i| eq_vec.get(i).copied())
        .collect();
    let day_ids: Vec<i32> = (0..eq_day_last.len()).map(|i| i as i32).collect();
    // Period ends are passed via day grouping in compute_metrics_with_periods.
    let period_ends = period_end_indices(&day_ids);
    compute_metrics_with_periods(&eq_vec, &eq_day_last, &period_ends, trade_pnls, cut_idx)
}

/// Core metrics computation given day-end equity and period-end indices into
/// the day-end array.
pub fn compute_metrics_with_periods(
    eq: &[f64],
    eq_day_last: &[f64],
    period_end_day_idx: &[usize],
    trade_pnls: &[f64],
    cut_idx: Option<usize>,
) -> Metrics {
    let eq_vec: Vec<f64> = if eq.is_empty() {
        vec![1.0]
    } else {
        eq.to_vec()
    };
    let d_ret = daily_returns(eq_day_last, 1.0);
    let net_sharpe = stat_value(sharpe_from_daily(&d_ret, 252.0), mean(&d_ret));
    let net_ret_pct = (eq_vec.last().copied().unwrap_or(1.0) - 1.0) * 100.0;
    let (max_dd_pct, dd_duration) = drawdown_stats(&eq_vec);
    let calmar = calmar_from_daily(&d_ret);
    let raw_daily = raw_daily_sharpe(&d_ret);

    let period_last: Vec<f64> = period_end_day_idx
        .iter()
        .filter_map(|&i| eq_day_last.get(i).copied())
        .collect();
    let mut n_pos_periods = 0usize;
    let mut top_period_frac = None;
    if !period_last.is_empty() {
        let mut prev = 1.0;
        let mut period_pnl = Vec::with_capacity(period_last.len());
        for &v in &period_last {
            period_pnl.push(v - prev);
            prev = v;
        }
        n_pos_periods = period_pnl.iter().filter(|&&x| x > 0.0).count();
        let total_frac = eq_vec.last().copied().unwrap_or(1.0) - 1.0;
        if total_frac > 0.0 {
            let mx = period_pnl.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            top_period_frac = Some(mx / total_frac);
        }
    }

    let ts = trade_stats_from_pnls(trade_pnls);
    let n_days = d_ret.len();
    let tpm = if n_days > 0 {
        Some(ts.trades as f64 / (n_days as f64 / TRADING_DAYS_PER_MONTH))
    } else {
        None
    };

    let _ = cut_idx;
    let (oos_sharpe, oos_pnl_pct) = (None, None);

    Metrics {
        trades: ts.trades,
        trades_per_month: round_opt(tpm.unwrap_or(f64::NAN), 4),
        net_return_pct: round_num(net_ret_pct, 4),
        net_sharpe: round_opt(net_sharpe, 4),
        sharpe_daily_raw: round_opt(raw_daily, 6),
        sortino: round_opt(sortino_from_daily(&d_ret), 4),
        profit_factor: round_opt(ts.profit_factor.unwrap_or(f64::NAN), 4),
        max_drawdown_pct: round_num(max_dd_pct, 4),
        max_drawdown_duration_bars: dd_duration,
        calmar: round_opt(calmar, 4),
        win_rate: round_opt(ts.win_rate.unwrap_or(f64::NAN), 4),
        avg_trade_usd: round_opt(ts.avg_trade_usd.unwrap_or(f64::NAN), 4),
        avg_win_usd: round_opt(ts.avg_win_usd.unwrap_or(f64::NAN), 4),
        avg_loss_usd: round_opt(ts.avg_loss_usd.unwrap_or(f64::NAN), 4),
        expectancy_usd: round_opt(ts.expectancy_usd.unwrap_or(f64::NAN), 4),
        gross_win_usd: round_num(ts.gross_win_usd, 4),
        gross_loss_usd: round_num(ts.gross_loss_usd, 4),
        net_trade_pnl_usd: round_num(ts.net_trade_pnl_usd, 4),
        top_trade_pnl_frac: round_opt(ts.top_trade_pnl_frac.unwrap_or(f64::NAN), 4),
        top_period_pnl_frac: round_opt(top_period_frac.unwrap_or(f64::NAN), 4),
        positive_periods: n_pos_periods,
        n_periods: period_last.len(),
        n_days,
        oos_sharpe,
        oos_pnl_pct,
    }
}

/// Compute metrics with explicit OOS day selection. `eq_day_idx` are the bar
/// indices of each day end; `cut_bar_idx` marks the first OOS bar.
pub fn compute_metrics_full(
    eq: &[f64],
    eq_day_idx: &[usize],
    day_ids: &[i32],
    trade_pnls: &[f64],
    cut_bar_idx: Option<usize>,
) -> Metrics {
    let eq_vec: Vec<f64> = if eq.is_empty() {
        vec![1.0]
    } else {
        eq.to_vec()
    };
    let eq_day_last: Vec<f64> = eq_day_idx
        .iter()
        .filter_map(|&i| eq_vec.get(i).copied())
        .collect();
    let period_ends = period_end_indices(day_ids);
    let mut m = compute_metrics_with_periods(&eq_vec, &eq_day_last, &period_ends, trade_pnls, None);
    if let Some(cut) = cut_bar_idx {
        // OOS days are those whose day-end bar index is >= cut.
        let oos_positions: Vec<usize> = eq_day_idx
            .iter()
            .enumerate()
            .filter(|(_, &idx)| idx >= cut)
            .map(|(i, _)| i)
            .collect();
        if !oos_positions.is_empty() && eq_vec.len() > 1 {
            let c = cut.clamp(1, eq_vec.len() - 1);
            let base_oos = eq_vec[c - 1];
            let oos_last: Vec<f64> = oos_positions.iter().map(|&i| eq_day_last[i]).collect();
            let oos_daily = daily_returns(&oos_last, base_oos);
            m.oos_sharpe = round_opt(sharpe_from_daily(&oos_daily, 252.0), 4);
            m.oos_pnl_pct = Some(round_num(
                (eq_vec.last().copied().unwrap_or(1.0) / base_oos - 1.0) * 100.0,
                4,
            ));
        } else {
            m.oos_sharpe = None;
            m.oos_pnl_pct = Some(0.0);
        }
    }
    m
}

/// Compute monthly returns from day-end equity and day ids.
pub fn monthly_returns(eq_day_last: &[f64], day_ids: &[i32]) -> Vec<MonthlyReturn> {
    let n = eq_day_last.len().min(day_ids.len());
    let mut out = Vec::new();
    if n == 0 {
        return out;
    }
    let mut month_start_val = 1.0;
    let mut i = 0;
    while i < n {
        let d = day_id_to_date(day_ids[i]);
        let y = d.year();
        let m = d.month();
        let mut j = i + 1;
        while j < n {
            let dj = day_id_to_date(day_ids[j]);
            if dj.year() == y && dj.month() == m {
                j += 1;
            } else {
                break;
            }
        }
        let end_val = eq_day_last[j - 1];
        out.push(MonthlyReturn {
            month: format!("{y:04}-{m:02}"),
            return_pct: round_num((end_val / month_start_val - 1.0) * 100.0, 4),
        });
        month_start_val = end_val;
        i = j;
    }
    out
}

// ---------------------------------------------------------------------------
// Gate evaluation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GateThresholds {
    pub min_trades: Option<f64>,
    pub min_net_sharpe: Option<f64>,
    pub min_profit_factor: Option<f64>,
    pub max_drawdown_pct: Option<f64>,
    pub min_net_return_pct: Option<f64>,
    pub min_win_rate: Option<f64>,
    pub min_oos_sharpe: Option<f64>,
    pub min_calmar: Option<f64>,
    pub max_top_trade_frac: Option<f64>,
    pub min_dsr: Option<f64>,
    pub max_pbo: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GateCheck {
    pub name: String,
    pub value: Option<f64>,
    pub threshold: f64,
    pub op: String,
    pub passed: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GateResult {
    pub status: String,
    pub checks: Vec<GateCheck>,
    pub reasons: Vec<String>,
}

impl GateResult {
    pub fn passed(&self) -> bool {
        self.status == "PASS"
    }
}

fn push_check(
    checks: &mut Vec<GateCheck>,
    reasons: &mut Vec<String>,
    name: &str,
    value: Option<f64>,
    threshold: Option<f64>,
    op: &str,
) {
    let Some(t) = threshold else {
        return;
    };
    let (passed, reason) = match value {
        None => (
            false,
            Some(format!(
                "{name}: metric is undefined/null (threshold {op} {t})"
            )),
        ),
        Some(v) => {
            let ok = if op == ">=" { v >= t } else { v <= t };
            let reason = if ok {
                None
            } else {
                Some(format!("{name}: {v} is not {op} {t}"))
            };
            (ok, reason)
        }
    };
    if let Some(r) = &reason {
        reasons.push(r.clone());
    }
    checks.push(GateCheck {
        name: name.to_string(),
        value,
        threshold: t,
        op: op.to_string(),
        passed,
        reason,
    });
}

/// Evaluate Gate A/Gate B thresholds. `null`/undefined metrics fail their
/// check; no metric is clipped. Optional extra values (DSR, PBO, stress pass)
/// are supplied by the caller.
pub fn evaluate_gate(
    thresholds: &GateThresholds,
    metrics: &Metrics,
    dsr: Option<f64>,
    pbo: Option<f64>,
) -> GateResult {
    let mut checks = Vec::new();
    let mut reasons = Vec::new();
    push_check(
        &mut checks,
        &mut reasons,
        "trades",
        Some(metrics.trades as f64),
        thresholds.min_trades,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "net_sharpe",
        metrics.net_sharpe,
        thresholds.min_net_sharpe,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "profit_factor",
        metrics.profit_factor,
        thresholds.min_profit_factor,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "max_drawdown_pct",
        Some(metrics.max_drawdown_pct),
        thresholds.max_drawdown_pct,
        "<=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "net_return_pct",
        Some(metrics.net_return_pct),
        thresholds.min_net_return_pct,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "win_rate",
        metrics.win_rate,
        thresholds.min_win_rate,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "oos_sharpe",
        metrics.oos_sharpe,
        thresholds.min_oos_sharpe,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "calmar",
        metrics.calmar,
        thresholds.min_calmar,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "top_trade_pnl_frac",
        metrics.top_trade_pnl_frac,
        thresholds.max_top_trade_frac,
        "<=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "dsr",
        dsr,
        thresholds.min_dsr,
        ">=",
    );
    push_check(
        &mut checks,
        &mut reasons,
        "pbo",
        pbo,
        thresholds.max_pbo,
        "<=",
    );
    let status = if reasons.is_empty() { "PASS" } else { "FAIL" };
    GateResult {
        status: status.to_string(),
        checks,
        reasons,
    }
}

// ---------------------------------------------------------------------------
// Walk-forward
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct WalkForwardFold {
    pub train_start: usize,
    pub train_end: usize,
    pub test_start: usize,
    pub test_end: usize,
}

/// Split `n_units` (trading days or bars) into rolling/anchored walk-forward
/// folds. Returns an empty list when the sample is too small.
pub fn walk_forward_splits(
    n_units: usize,
    windows: usize,
    anchored: bool,
    min_train_frac: f64,
) -> Vec<WalkForwardFold> {
    if windows == 0 || n_units < 3 {
        return Vec::new();
    }
    let min_train = ((n_units as f64) * min_train_frac.clamp(0.05, 0.95)).ceil() as usize;
    let min_train = min_train.max(1);
    let remaining = n_units.saturating_sub(min_train);
    if remaining < windows {
        return Vec::new();
    }
    let fold_size = remaining / windows;
    let mut out = Vec::with_capacity(windows);
    for w in 0..windows {
        let test_start = min_train + w * fold_size;
        let test_end = if w + 1 == windows {
            n_units
        } else {
            test_start + fold_size
        };
        let train_start = if anchored {
            0
        } else {
            // rolling: keep 2x min_train history or everything before test
            test_start.saturating_sub(min_train)
        };
        let train_end = test_start;
        if train_end > train_start && test_end > test_start {
            out.push(WalkForwardFold {
                train_start,
                train_end,
                test_start,
                test_end,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Deterministic PRNG and Monte Carlo block bootstrap
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9e3779b97f4a7c15),
        }
    }
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    pub fn next_usize(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct McResult {
    pub paths: usize,
    pub block_days: usize,
    pub seed: u64,
    pub n_days: usize,
    pub mean_total_return_pct: f64,
    pub p05_total_return_pct: f64,
    pub p50_total_return_pct: f64,
    pub p95_total_return_pct: f64,
    pub mean_sharpe: Option<f64>,
    pub p05_sharpe: Option<f64>,
    pub p95_sharpe: Option<f64>,
    pub mean_max_dd_pct: f64,
    pub p95_max_dd_pct: f64,
    pub prob_negative_return: f64,
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = (q.clamp(0.0, 1.0)) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// Circular block bootstrap over daily returns. Deterministic for a given seed.
pub fn monte_carlo_block_bootstrap(
    daily_ret: &[f64],
    paths: usize,
    block_days: usize,
    seed: u64,
) -> McResult {
    let x: Vec<f64> = daily_ret
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    let n = x.len();
    if n == 0 || paths == 0 {
        return McResult {
            paths,
            block_days: block_days.max(1),
            seed,
            n_days: n,
            mean_total_return_pct: 0.0,
            p05_total_return_pct: 0.0,
            p50_total_return_pct: 0.0,
            p95_total_return_pct: 0.0,
            mean_sharpe: None,
            p05_sharpe: None,
            p95_sharpe: None,
            mean_max_dd_pct: 0.0,
            p95_max_dd_pct: 0.0,
            prob_negative_return: 0.0,
        };
    }
    let block = block_days.max(1).min(n);
    let mut rng = SplitMix64::new(seed);
    let mut totals = Vec::with_capacity(paths);
    let mut sharpes = Vec::with_capacity(paths);
    let mut mdds = Vec::with_capacity(paths);
    let mut neg = 0usize;
    let mut sample = Vec::with_capacity(n);
    for _ in 0..paths {
        sample.clear();
        while sample.len() < n {
            let start = rng.next_usize(n);
            for j in 0..block {
                if sample.len() >= n {
                    break;
                }
                sample.push(x[(start + j) % n]);
            }
        }
        let mut eq = 1.0;
        let mut peak = 1.0;
        let mut mdd = 0.0f64;
        for &r in &sample {
            eq *= 1.0 + r;
            if eq > peak {
                peak = eq;
            }
            let dd = (1.0 - eq / peak) * 100.0;
            if dd > mdd {
                mdd = dd;
            }
        }
        let total = (eq - 1.0) * 100.0;
        if total < 0.0 {
            neg += 1;
        }
        totals.push(total);
        sharpes.push(sharpe_from_daily(&sample, 252.0));
        mdds.push(mdd);
    }
    let mean_total = mean(&totals);
    totals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    mdds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let finite_sharpes: Vec<f64> = sharpes.iter().copied().filter(|v| v.is_finite()).collect();
    let mut sorted_sharpes = finite_sharpes.clone();
    sorted_sharpes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    McResult {
        paths,
        block_days: block,
        seed,
        n_days: n,
        mean_total_return_pct: round_num(mean_total, 4),
        p05_total_return_pct: round_num(percentile(&totals, 0.05), 4),
        p50_total_return_pct: round_num(percentile(&totals, 0.50), 4),
        p95_total_return_pct: round_num(percentile(&totals, 0.95), 4),
        mean_sharpe: round_opt(mean(&finite_sharpes), 4),
        p05_sharpe: round_opt(percentile(&sorted_sharpes, 0.05), 4),
        p95_sharpe: round_opt(percentile(&sorted_sharpes, 0.95), 4),
        mean_max_dd_pct: round_num(mean(&mdds), 4),
        p95_max_dd_pct: round_num(percentile(&mdds, 0.95), 4),
        prob_negative_return: round_num(neg as f64 / paths as f64, 4),
    }
}

// ---------------------------------------------------------------------------
// DSR (Bailey & Lopez de Prado)
// ---------------------------------------------------------------------------

fn norm_cdf(x: f64) -> f64 {
    0.5 * (1.0 + erf_approx(x / std::f64::consts::SQRT_2))
}

fn erf_approx(x: f64) -> f64 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let y = 1.0
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
            + 0.254829592)
            * t
            * (-x * x).exp();
    sign * y
}

/// Inverse standard normal CDF (Acklam's rational approximation).
fn norm_ppf(p: f64) -> f64 {
    if p <= 0.0 {
        return f64::NEG_INFINITY;
    }
    if p >= 1.0 {
        return f64::INFINITY;
    }
    let a = [
        -3.969683028665376e+01,
        2.209460984245205e+02,
        -2.759285104469687e+02,
        1.383577518672690e+02,
        -3.066479806614716e+01,
        2.506628277459239e+00,
    ];
    let b = [
        -5.447609879822406e+01,
        1.615858368580409e+02,
        -1.556989798598866e+02,
        6.680131188771972e+01,
        -1.328068155288572e+01,
    ];
    let c = [
        -7.784894002430293e-03,
        -3.223964580411365e-01,
        -2.400758277161838e+00,
        -2.549732539343734e+00,
        4.374664141464968e+00,
        2.938163982698783e+00,
    ];
    let d = [
        7.784695709041462e-03,
        3.224671290700398e-01,
        2.445134137142996e+00,
        3.754408661907416e+00,
    ];
    let plow = 0.02425;
    let phigh = 1.0 - plow;
    if p < plow {
        let q = (-2.0 * p.ln()).sqrt();
        (((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
            / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0)
    } else if p <= phigh {
        let q = p - 0.5;
        let r = q * q;
        (((((a[0] * r + a[1]) * r + a[2]) * r + a[3]) * r + a[4]) * r + a[5]) * q
            / (((((b[0] * r + b[1]) * r + b[2]) * r + b[3]) * r + b[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
            / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0)
    }
}

/// Deflated Sharpe Ratio from a return series. `sr` is the non-annualized
/// Sharpe ratio (mean/std of per-period returns). `skew` and `kurtosis` are the
/// sample skewness and raw kurtosis (normal = 3). `n_trials` and
/// `sr_variance` control the expected maximum Sharpe under the null; when
/// `n_trials <= 1` the threshold is 0.
pub fn deflated_sharpe_ratio_from_returns(
    returns: &[f64],
    n_trials: usize,
    sr_variance: Option<f64>,
) -> Result<f64, String> {
    let x: Vec<f64> = returns.iter().copied().filter(|v| v.is_finite()).collect();
    let n = x.len();
    if n < 3 {
        return Err("DSR requires at least 3 return observations".into());
    }
    let m = mean(&x);
    let sd = std_ddof1(&x);
    if !sd.is_finite() || sd <= 1e-12 {
        return Err("DSR: return series has zero/non-finite volatility".into());
    }
    let sr = m / sd;
    let d: Vec<f64> = x.iter().map(|&v| v - m).collect();
    let m2 = d.iter().map(|v| v * v).sum::<f64>() / n as f64;
    if m2 <= 0.0 {
        return Err("DSR: degenerate return moments".into());
    }
    let skew = d.iter().map(|v| v * v * v).sum::<f64>() / n as f64 / m2.powf(1.5);
    let kurtosis = d.iter().map(|v| v * v * v * v).sum::<f64>() / n as f64 / (m2 * m2);
    let n_trials = n_trials.max(1);
    let var = sr_variance.unwrap_or(0.0);
    if !var.is_finite() || var < 0.0 {
        return Err("DSR: sr_variance must be finite and >= 0".into());
    }
    let sr0 = if n_trials > 1 && var > 1e-18 {
        let gamma = 0.5772156649015329;
        let z1 = norm_ppf(1.0 - 1.0 / n_trials as f64);
        let z2 = norm_ppf(1.0 - 1.0 / (n_trials as f64 * std::f64::consts::E));
        var.sqrt() * ((1.0 - gamma) * z1 + gamma * z2)
    } else {
        0.0
    };
    let denom_sq = 1.0 - skew * sr + (kurtosis - 1.0) / 4.0 * sr * sr;
    if !denom_sq.is_finite() || denom_sq <= 0.0 {
        return Err("DSR: invalid variance term".into());
    }
    let z = (sr - sr0) * ((n - 1) as f64).sqrt() / denom_sq.sqrt();
    Ok(norm_cdf(z))
}
/// Convenience DSR from daily returns with defaults.
pub fn deflated_sharpe_ratio(
    daily_ret: &[f64],
    n_trials: usize,
    sr_variance: Option<f64>,
) -> Result<f64, String> {
    deflated_sharpe_ratio_from_returns(daily_ret, n_trials, sr_variance)
}

// ---------------------------------------------------------------------------
// PBO / CSCV
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PboResult {
    pub pbo: f64,
    pub n_strategies: usize,
    pub n_observations: usize,
    pub n_blocks: usize,
    pub n_combinations: usize,
    pub max_combos: usize,
    pub median_oos_rank: Option<f64>,
}

/// Balanced block combinations of `k` from `0..n`; full enumeration when it
/// fits under `limit`, otherwise deterministic SplitMix64 sampling.
fn combinations(n: usize, k: usize, limit: usize, seed: u64) -> Vec<Vec<usize>> {
    let mut all: Vec<Vec<usize>> = Vec::new();
    let total = binomial_upper(n, k);
    if total <= limit as u128 {
        let mut cur = Vec::with_capacity(k);
        fn rec(n: usize, k: usize, start: usize, cur: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
            if cur.len() == k {
                out.push(cur.clone());
                return;
            }
            let need = k - cur.len();
            for i in start..=(n - need) {
                cur.push(i);
                rec(n, k, i + 1, cur, out);
                cur.pop();
            }
        }
        rec(n, k, 0, &mut cur, &mut all);
        return all;
    }
    let mut rng = SplitMix64::new(seed);
    let mut seen = std::collections::BTreeSet::new();
    let mut attempts = 0usize;
    while all.len() < limit && attempts < limit * 80 + 2000 {
        attempts += 1;
        let mut idx: Vec<usize> = (0..n).collect();
        let mut picked = Vec::with_capacity(k);
        for i in 0..k {
            let j = i + rng.next_usize(n - i);
            idx.swap(i, j);
            picked.push(idx[i]);
        }
        picked.sort_unstable();
        if seen.insert(picked.clone()) {
            all.push(picked);
        }
    }
    all
}

fn binomial_upper(n: usize, k: usize) -> u128 {
    let k = k.min(n - k);
    let mut res: u128 = 1;
    for i in 0..k {
        res = res.saturating_mul((n - i) as u128) / (i + 1) as u128;
        if res > 1_000_000_000_000 {
            return res;
        }
    }
    res
}

fn ndarray_split(n_days: usize, s_blocks: usize) -> Vec<Vec<usize>> {
    // Matches numpy.array_split(np.arange(n_days), s_blocks).
    let base = n_days / s_blocks;
    let rem = n_days % s_blocks;
    let mut out = Vec::with_capacity(s_blocks);
    let mut start = 0usize;
    for i in 0..s_blocks {
        let len = base + usize::from(i < rem);
        out.push((start..start + len).collect());
        start += len;
    }
    out
}

/// Probability of Backtest Overfitting via Combinatorially Symmetric
/// Cross-Validation (CSCV), aligned with the desk's `validate.compute_pbo`
/// algorithm: 16 balanced blocks when possible (8/even fallback), in-sample
/// Sharpe selection, OOS Sharpe rank with 0.5 tie handling and rank clamp.
/// `returns[t][s]` is the per-period return of strategy `s` at time `t`
/// (rows = observations, columns = strategies; transpose for the legacy
/// `daily_ret` N-strategies x T-days orientation).
pub fn pbo_cscv(returns: &[Vec<f64>], max_combos: usize, seed: u64) -> Result<PboResult, String> {
    if returns.is_empty() {
        return Err("PBO: empty returns matrix".into());
    }
    let n_days = returns.len();
    let n_strats = returns[0].len();
    if n_strats < 2 {
        return Err("PBO: at least 2 strategies are required".into());
    }
    for (i, row) in returns.iter().enumerate() {
        if row.len() != n_strats {
            return Err(format!("PBO: row {i} has wrong strategy count"));
        }
        if row.iter().any(|v| !v.is_finite()) {
            return Err(format!("PBO: non-finite return in row {i}"));
        }
    }
    let s_blocks = if n_days >= 16 {
        16
    } else if n_days.is_multiple_of(2) {
        n_days
    } else {
        n_days.saturating_sub(1)
    };
    if s_blocks < 2 {
        return Err("PBO: at least 2 observations (even) are required".into());
    }
    // Legacy matrix orientation: strategies x days.
    let mut mat = vec![vec![0.0f64; n_days]; n_strats];
    for t in 0..n_days {
        for s in 0..n_strats {
            mat[s][t] = returns[t][s];
        }
    }
    let day_blocks = ndarray_split(n_days, s_blocks);
    let half = s_blocks / 2;
    let max_combos = max_combos.max(1);
    let mut combos = combinations(s_blocks, half, max_combos, seed.wrapping_add(1));
    if combos.is_empty() {
        return Err("PBO: no valid combinations".into());
    }
    combos.sort();
    let mut pbo_hits = 0usize;
    let mut ranks: Vec<f64> = Vec::new();
    for is_idx in &combos {
        let mut is_days: Vec<usize> = Vec::new();
        let mut oos_days: Vec<usize> = Vec::new();
        for b in 0..s_blocks {
            if is_idx.contains(&b) {
                is_days.extend_from_slice(&day_blocks[b]);
            } else {
                oos_days.extend_from_slice(&day_blocks[b]);
            }
        }
        if is_days.len() < 2 || oos_days.len() < 2 {
            continue;
        }
        let mut is_sr = vec![0.0f64; n_strats];
        let mut oos_sr = vec![0.0f64; n_strats];
        for s in 0..n_strats {
            let is_vals: Vec<f64> = is_days.iter().map(|&t| mat[s][t]).collect();
            let oos_vals: Vec<f64> = oos_days.iter().map(|&t| mat[s][t]).collect();
            let is_m = mean(&is_vals);
            let is_sd = std_ddof1(&is_vals);
            is_sr[s] = if is_sd > 1e-12 { is_m / is_sd } else { 0.0 };
            let oos_m = mean(&oos_vals);
            let oos_sd = std_ddof1(&oos_vals);
            oos_sr[s] = if oos_sd > 1e-12 { oos_m / oos_sd } else { 0.0 };
        }
        let mut best = 0usize;
        for s in 1..n_strats {
            if is_sr[s] > is_sr[best] {
                best = s;
            }
        }
        let oos_best = oos_sr[best];
        let less = oos_sr.iter().filter(|&&v| v < oos_best).count() as f64;
        let equal = oos_sr.iter().filter(|&&v| v == oos_best).count() as f64;
        let mut rank = (less + 0.5 * equal) / n_strats as f64;
        let clamp_lo = 1.0 / (2.0 * n_strats as f64);
        let clamp_hi = 1.0 - clamp_lo;
        rank = rank.clamp(clamp_lo, clamp_hi);
        ranks.push(rank);
        if (rank / (1.0 - rank)).ln() <= 0.0 {
            pbo_hits += 1;
        }
    }
    let n_splits = ranks.len();
    if n_splits == 0 {
        return Err("PBO: no valid combinations".into());
    }
    let mut sorted = ranks.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if sorted.len() % 2 == 1 {
        sorted[sorted.len() / 2]
    } else {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    };
    Ok(PboResult {
        pbo: pbo_hits as f64 / n_splits as f64,
        n_strategies: n_strats,
        n_observations: n_days,
        n_blocks: s_blocks,
        n_combinations: n_splits,
        max_combos,
        median_oos_rank: Some(median),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharpe_and_drawdown_basic() {
        let r = [0.01, -0.01, 0.02, 0.0];
        let s = sharpe_from_daily(&r, 252.0);
        assert!(s.is_finite());
        let (dd, dur) = drawdown_stats(&[1.0, 1.2, 0.9, 1.0, 1.3]);
        assert!((dd - 25.0).abs() < 1e-9);
        assert_eq!(dur, 3);
        assert_eq!(sharpe_from_daily(&[0.0, 0.0, 0.0], 252.0), 0.0);
        assert!(sharpe_from_daily(&[0.01, 0.01, 0.01], 252.0).is_nan());
    }

    #[test]
    fn trade_stats_match_known_values() {
        let ts = trade_stats_from_pnls(&[100.0, -50.0, -25.0, 75.0]);
        assert_eq!(ts.trades, 4);
        assert_eq!(ts.win_rate, Some(0.5));
        assert_eq!(ts.profit_factor, Some(175.0 / 75.0));
        assert_eq!(ts.gross_win_usd, 175.0);
        assert_eq!(ts.gross_loss_usd, 75.0);
        assert_eq!(ts.top_trade_pnl_frac, Some(1.0));
        let empty = trade_stats_from_pnls(&[]);
        assert_eq!(empty.trades, 0);
        assert!(empty.profit_factor.is_none());
    }

    #[test]
    fn gate_null_fails_and_thresholds_work() {
        let m = Metrics {
            trades: 10,
            trades_per_month: Some(1.0),
            net_return_pct: 5.0,
            net_sharpe: None,
            sharpe_daily_raw: None,
            sortino: None,
            profit_factor: Some(1.5),
            max_drawdown_pct: 10.0,
            max_drawdown_duration_bars: 5,
            calmar: None,
            win_rate: Some(0.5),
            avg_trade_usd: Some(1.0),
            avg_win_usd: Some(2.0),
            avg_loss_usd: Some(-1.0),
            expectancy_usd: Some(1.0),
            gross_win_usd: 20.0,
            gross_loss_usd: 10.0,
            net_trade_pnl_usd: 10.0,
            top_trade_pnl_frac: Some(0.2),
            top_period_pnl_frac: None,
            positive_periods: 1,
            n_periods: 1,
            n_days: 10,
            oos_sharpe: None,
            oos_pnl_pct: None,
        };
        let th = GateThresholds {
            min_trades: Some(5.0),
            min_net_sharpe: Some(1.0),
            max_drawdown_pct: Some(20.0),
            ..Default::default()
        };
        let g = evaluate_gate(&th, &m, None, None);
        assert!(!g.passed());
        assert!(g.reasons.iter().any(|r| r.contains("net_sharpe")));
        assert!(g.checks.iter().find(|c| c.name == "trades").unwrap().passed);
    }

    #[test]
    fn walk_forward_splits_have_order() {
        let folds = walk_forward_splits(100, 4, false, 0.5);
        assert_eq!(folds.len(), 4);
        for f in &folds {
            assert!(f.train_start < f.train_end);
            assert_eq!(f.train_end, f.test_start);
            assert!(f.test_start < f.test_end);
        }
        assert_eq!(folds[0].test_start, 50);
        assert_eq!(folds[3].test_end, 100);
        let anchored = walk_forward_splits(100, 4, true, 0.5);
        assert!(anchored.iter().all(|f| f.train_start == 0));
    }

    #[test]
    fn mc_is_deterministic_and_bounded() {
        let r = [0.01, -0.005, 0.02, 0.0, -0.01, 0.015, 0.003, -0.002];
        let a = monte_carlo_block_bootstrap(&r, 100, 3, 42);
        let b = monte_carlo_block_bootstrap(&r, 100, 3, 42);
        assert_eq!(a, b);
        assert!(a.p05_total_return_pct <= a.p50_total_return_pct);
        assert!(a.p50_total_return_pct <= a.p95_total_return_pct);
    }

    #[test]
    fn dsr_and_pbo_smoke() {
        let r: Vec<f64> = (0..100)
            .map(|i| 0.001 + if i % 2 == 0 { 0.01 } else { -0.008 })
            .collect();
        let dsr = deflated_sharpe_ratio(&r, 1, None).unwrap();
        assert!((0.0..=1.0).contains(&dsr));
        // Two strategies, one clearly better.
        let mut matrix = Vec::new();
        for t in 0..40 {
            matrix.push(vec![
                0.01 + if t % 2 == 0 { 0.005 } else { -0.002 },
                -0.002 + if t % 2 == 0 { 0.001 } else { -0.001 },
            ]);
        }
        let p = pbo_cscv(&matrix, 1000, 42).unwrap();
        assert!((0.0..=1.0).contains(&p.pbo));
        assert!(p.n_combinations > 0);
    }
}
