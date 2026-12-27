//! Shared primitive types and the deterministic rounding contract.

use serde::{Deserialize, Serialize};

/// Integer tick/scaled price (`price * 10^precision`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Px(pub i64);

impl Px {
    pub fn from_f64(value: f64, precision: i32) -> Self {
        let scale = 10f64.powi(precision.max(0));
        Px((value * scale).round_ties_even() as i64)
    }

    pub fn to_f64(self, precision: i32) -> f64 {
        self.0 as f64 / 10f64.powi(precision.max(0))
    }
}

/// Integer money in US cents.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Money(pub i64);

impl Money {
    pub fn from_usd(usd: f64) -> Self {
        Money((usd * 100.0).round_ties_even() as i64)
    }

    pub fn usd(self) -> f64 {
        self.0 as f64 / 100.0
    }
}

/// Match CPython `round(float, ndigits)` for finite values: shortest exact
/// decimal conversion with round-half-even, parsed back to f64.
#[inline]
pub fn py_round(v: f64, prec: i32) -> f64 {
    if !v.is_finite() {
        return v;
    }
    let p = if prec < 0 { 0 } else { prec as usize };
    // Fast path: exact integer cents/multiples avoid formatting in hot fills.
    let s = format!("{:.*}", p, v);
    s.parse::<f64>().unwrap_or(v)
}

/// Round a bar OHLC value exactly like Stage 2 `_round_array`: NumPy
/// round (`rint(v * 10^p) / 10^p`) with the Python scalar round fix-up on
/// decimal ties.
#[inline]
pub fn round_bar_value(v: f64, prec: i32, scale: f64) -> f64 {
    if !v.is_finite() {
        return v;
    }
    let scaled = v * scale;
    // Fast path: values already on the precision grid (common for tick-priced
    // instruments) avoid the fraction/tie checks. Kept below the magnitude
    // where the tie tolerance could reach 0.5.
    if scaled == scaled.trunc() && scaled.abs() < 1e8 {
        return if scaled == 0.0 { 0.0 } else { scaled / scale };
    }
    let frac = scaled - scaled.floor();
    let tol = 1e-9 * scaled.abs().max(1.0);
    if (frac - 0.5).abs() <= tol {
        return py_round(v, prec);
    }
    let r = scaled.round_ties_even() / scale;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// Round a USD value to cents (Stage 2 `_money`).
#[inline]
pub fn money_round(v: f64) -> f64 {
    py_round(v + 0.0, 2)
}

/// Snap a price to the instrument tick and price precision.
#[inline]
pub fn round_tick(v: f64, tick: f64, prec: i32) -> f64 {
    let mut x = v;
    if tick > 0.0 {
        let r = (x / tick).round_ties_even();
        let r = if r == 0.0 { 0.0 } else { r };
        x = r * tick;
    }
    py_round(x, prec)
}

/// Instrument metadata used by the execution and sizing engine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub symbol: String,
    pub tick_size: f64,
    pub tick_value: f64,
    pub multiplier: f64,
    pub price_precision: i32,
    pub fee_per_side: f64,
}

impl Instrument {
    pub fn new(
        symbol: impl Into<String>,
        tick_size: f64,
        tick_value: f64,
        multiplier: f64,
        price_precision: i32,
        fee_per_side: f64,
    ) -> Self {
        Self {
            symbol: symbol.into(),
            tick_size,
            tick_value,
            multiplier,
            price_precision,
            fee_per_side,
        }
    }
}

/// A single OHLC bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub ts_ns: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

impl Bar {
    #[inline]
    pub fn validate(&self) -> Result<(), String> {
        if self.ts_ns <= 0 {
            return Err("bar ts_ns must be positive".into());
        }
        for (name, v) in [
            ("open", self.open),
            ("high", self.high),
            ("low", self.low),
            ("close", self.close),
        ] {
            if !v.is_finite() || v <= 0.0 {
                return Err(format!("bar {name} must be finite and positive, got {v}"));
            }
        }
        if self.high < self.open.max(self.close) {
            return Err("bar high < max(open, close)".into());
        }
        if self.low > self.open.min(self.close) {
            return Err("bar low > min(open, close)".into());
        }
        Ok(())
    }
}
