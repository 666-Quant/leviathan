//! Continuous futures contract stitching with deterministic roll adjustment.
//!
//! Contract legs are ordered oldest to newest and sliced by explicit CME
//! trading-day roll dates (contract i keeps trading days
//! `[roll_dates[i-1], roll_dates[i])`). Earlier legs are back-adjusted to the
//! newest leg using either a ratio factor or a price difference at the roll
//! boundary (previous leg last close vs next leg first open/close).

use chrono::NaiveDate;

use crate::calendar::trading_day;
use crate::scid::BarColumns;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceAdjust {
    None,
    Ratio,
    Difference,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollReference {
    Open,
    Close,
}

/// Stitch ordered contract bar tables into one continuous back-adjusted series.
///
/// `roll_dates` must have length `legs.len() - 1` (empty for one leg) and be
/// strictly increasing. Each leg is sliced by CME trading-day labels
/// (`trading_day(ts)`); empty segments, duplicate/non-monotonic timestamps and
/// overlapping legs fail closed. Volume/orderflow fields are concatenated
/// without scaling; OHLC is adjusted for earlier legs when `adjust != None`.
pub fn stitch_contracts(
    legs: &[BarColumns],
    roll_dates: &[NaiveDate],
    adjust: PriceAdjust,
    roll_ref: RollReference,
) -> Result<BarColumns, String> {
    if legs.is_empty() {
        return Err("continuous: at least one contract leg is required".into());
    }
    if legs.len() == 1 {
        if !roll_dates.is_empty() {
            return Err("continuous: roll_dates must be empty for a single leg".into());
        }
        let out = legs[0].clone();
        out.validate("continuous single leg")?;
        return Ok(out);
    }
    if roll_dates.len() + 1 != legs.len() {
        return Err(format!(
            "continuous: roll_dates length {} != legs-1 {}",
            roll_dates.len(),
            legs.len() - 1
        ));
    }
    for i in 1..roll_dates.len() {
        if roll_dates[i] <= roll_dates[i - 1] {
            return Err("continuous: roll_dates must be strictly increasing".into());
        }
    }
    let mut segs: Vec<BarColumns> = Vec::with_capacity(legs.len());
    for (i, leg) in legs.iter().enumerate() {
        leg.validate(&format!("continuous leg {i}"))?;
        let lo = if i > 0 { Some(roll_dates[i - 1]) } else { None };
        let hi = if i + 1 < legs.len() {
            Some(roll_dates[i])
        } else {
            None
        };
        let mut idx = Vec::new();
        for (j, &ts) in leg.ts.iter().enumerate() {
            let d = trading_day(ts);
            if lo.is_none_or(|b| d >= b) && hi.is_none_or(|b| d < b) {
                idx.push(j);
            }
        }
        if idx.is_empty() {
            return Err(format!(
                "continuous: leg {i} has no bars in its active range [{:?}, {:?})",
                lo, hi
            ));
        }
        let pick = |v: &Vec<f64>| -> Vec<f64> { idx.iter().map(|&j| v[j]).collect() };
        let seg = BarColumns {
            ts: idx.iter().map(|&j| leg.ts[j]).collect(),
            open: pick(&leg.open),
            high: pick(&leg.high),
            low: pick(&leg.low),
            close: pick(&leg.close),
            volume: pick(&leg.volume),
            buy_vol: pick(&leg.buy_vol),
            sell_vol: pick(&leg.sell_vol),
            num_trades: pick(&leg.num_trades),
        };
        seg.validate(&format!("continuous leg {i} slice"))?;
        segs.push(seg);
    }
    for i in 0..segs.len() - 1 {
        if segs[i + 1].ts[0] <= *segs[i].ts.last().unwrap() {
            return Err(format!(
                "continuous: legs {i} and {} overlap or are out of order",
                i + 1
            ));
        }
    }
    if adjust != PriceAdjust::None {
        let k = segs.len();
        let mut ratios = vec![1.0f64; k];
        let mut offsets = vec![0.0f64; k];
        for i in (0..k - 1).rev() {
            let old_ref = *segs[i].close.last().unwrap();
            let new_ref = match roll_ref {
                RollReference::Open => segs[i + 1].open[0],
                RollReference::Close => segs[i + 1].close[0],
            };
            if !(old_ref.is_finite() && old_ref > 0.0) {
                return Err(format!("continuous: invalid roll close in leg {i}"));
            }
            if !(new_ref.is_finite() && new_ref > 0.0) {
                return Err(format!(
                    "continuous: invalid roll reference in leg {}",
                    i + 1
                ));
            }
            match adjust {
                PriceAdjust::Ratio => ratios[i] = ratios[i + 1] * (new_ref / old_ref),
                PriceAdjust::Difference => offsets[i] = offsets[i + 1] + (new_ref - old_ref),
                PriceAdjust::None => {}
            }
        }
        fn scale_col(v: &mut [f64], f: f64) {
            for x in v.iter_mut() {
                *x *= f;
            }
        }
        fn add_col(v: &mut [f64], off: f64) {
            for x in v.iter_mut() {
                *x += off;
            }
        }
        for i in 0..k {
            if adjust == PriceAdjust::Ratio && ratios[i] != 1.0 {
                let f = ratios[i];
                let seg = &mut segs[i];
                scale_col(&mut seg.open, f);
                scale_col(&mut seg.high, f);
                scale_col(&mut seg.low, f);
                scale_col(&mut seg.close, f);
            } else if adjust == PriceAdjust::Difference && offsets[i] != 0.0 {
                let off = offsets[i];
                let seg = &mut segs[i];
                add_col(&mut seg.open, off);
                add_col(&mut seg.high, off);
                add_col(&mut seg.low, off);
                add_col(&mut seg.close, off);
            }
        }
    }
    let mut out = BarColumns::default();
    for seg in segs {
        out.ts.extend(seg.ts);
        out.open.extend(seg.open);
        out.high.extend(seg.high);
        out.low.extend(seg.low);
        out.close.extend(seg.close);
        out.volume.extend(seg.volume);
        out.buy_vol.extend(seg.buy_vol);
        out.sell_vol.extend(seg.sell_vol);
        out.num_trades.extend(seg.num_trades);
    }
    out.validate("continuous stitched")?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    // 2026-01-05/06/07/08 at 18:00 UTC (12:00 Chicago) => CME trading-day labels equal UTC dates.
    fn ts(day: u32) -> i64 {
        let base = 1767571200i64; // 2026-01-05 00:00 UTC
        (base + (day as i64 - 5) * 86400 + 18 * 3600) * 1_000_000_000
    }

    fn leg(days: &[u32], closes: &[f64], opens: &[f64]) -> BarColumns {
        let n = days.len();
        BarColumns {
            ts: days.iter().map(|&d| ts(d)).collect(),
            open: opens.to_vec(),
            high: opens
                .iter()
                .zip(closes)
                .map(|(o, c)| o.max(*c) + 1.0)
                .collect(),
            low: opens
                .iter()
                .zip(closes)
                .map(|(o, c)| o.min(*c) - 1.0)
                .collect(),
            close: closes.to_vec(),
            volume: vec![10.0; n],
            buy_vol: vec![6.0; n],
            sell_vol: vec![4.0; n],
            num_trades: vec![1.0; n],
        }
    }

    #[test]
    fn ratio_difference_and_none() {
        let a = leg(&[5, 6], &[100.0, 102.0], &[99.0, 100.0]);
        let b = leg(&[7, 8], &[112.0, 114.0], &[110.0, 111.0]);
        let rolls = [date(2026, 1, 7)];
        let ratio = stitch_contracts(
            &[a.clone(), b.clone()],
            &rolls,
            PriceAdjust::Ratio,
            RollReference::Open,
        )
        .unwrap();
        assert_eq!(ratio.len(), 4);
        let f = 110.0 / 102.0;
        assert!((ratio.close[0] - 100.0 * f).abs() < 1e-12);
        assert!((ratio.close[1] - 102.0 * f).abs() < 1e-12);
        assert!((ratio.close[2] - 112.0).abs() < 1e-12);
        let diff = stitch_contracts(
            &[a.clone(), b.clone()],
            &rolls,
            PriceAdjust::Difference,
            RollReference::Open,
        )
        .unwrap();
        assert!((diff.close[0] - 108.0).abs() < 1e-12);
        assert!((diff.close[1] - 110.0).abs() < 1e-12);
        let none =
            stitch_contracts(&[a, b], &rolls, PriceAdjust::None, RollReference::Open).unwrap();
        assert!((none.close[1] - 102.0).abs() < 1e-12);
        assert!((none.close[2] - 112.0).abs() < 1e-12);
        assert_eq!(none.volume, vec![10.0; 4]);
    }

    #[test]
    fn validation_fails_closed() {
        let a = leg(&[5, 6], &[100.0, 102.0], &[99.0, 100.0]);
        let b = leg(&[7, 8], &[110.0, 112.0], &[108.0, 109.0]);
        assert!(stitch_contracts(
            std::slice::from_ref(&a),
            &[date(2026, 1, 7)],
            PriceAdjust::Ratio,
            RollReference::Open
        )
        .is_err());
        assert!(stitch_contracts(
            &[a.clone(), b.clone()],
            &[],
            PriceAdjust::Ratio,
            RollReference::Open
        )
        .is_err());
        assert!(stitch_contracts(
            &[a, b],
            &[date(2026, 1, 5)],
            PriceAdjust::Ratio,
            RollReference::Open
        )
        .is_err());
    }
}
