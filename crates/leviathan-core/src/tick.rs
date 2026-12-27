//! Tick execution engine.
//!
//! Signals are still evaluated at bar close; orders, brackets and exits are
//! processed against the real tick stream (Sierra `.scid` records treated as
//! bid/ask extremes with mid = (low + high) / 2) in file order.
//!
//! Semantics mirror the Stage 2 tick kernel:
//! * a tick is valid when `low > 0`, `high > low` and the spread is >= 1 tick;
//! * market orders fill at the tick mid ± `slippage_ticks`;
//! * stop-market exits fill at the triggering tick mid ± slippage;
//! * take-profit limits fill at the target price with no slippage;
//! * delayed brackets reject a stop already crossed at activation;
//! * the last open position is synthetically closed at the last mid ± slippage.
#![allow(clippy::unnecessary_unwrap)]

use crate::bitset::{BitSet, SignalBits};
use crate::engine::{EngineConfig, EngineOutput, ExitReason, Sizing, Trade, BUY, SELL};
use crate::types::{money_round, py_round, round_tick, Instrument};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tick {
    pub ts_ns: i64,
    /// Bid-side extreme of the record (used with `high` to build the mid).
    pub low: f64,
    /// Ask-side extreme of the record.
    pub high: f64,
}

#[derive(Clone, Copy, Debug)]
struct TickOrder {
    side: i32,
    qty: i64,
    ready_ts: i64,
}

#[derive(Clone, Copy, Debug)]
struct TickPos {
    side: i32,
    qty: i64,
    entry_price: f64,
    entry_ts: i64,
    entry_bar: usize,
    entry_fee: f64,
}

#[derive(Clone, Copy, Debug)]
struct TickBracket {
    side: i32,
    target: Option<f64>,
    stop: Option<f64>,
    ready_ts: i64,
    delivered: bool,
}

struct TickSim<'a> {
    bar_ts: &'a [i64],
    signals: &'a SignalBits,
    instrument: &'a Instrument,
    config: &'a EngineConfig,
    timeframe_ns: i64,
    tick: f64,
    prec: i32,
    mult: f64,
    fee_unit: f64,
    slip: f64,
    latency_ns: i64,
    balance: f64,
    eq: Vec<f64>,
    positions: Vec<i8>,
    cash: Vec<f64>,
    trades: Vec<Trade>,
    pos: Option<TickPos>,
    pending_entry: Option<TickOrder>,
    pending_exit: Option<TickOrder>,
    bracket: Option<TickBracket>,
    last_mid: f64,
    last_tick_ts: i64,
    bi: usize,
}

impl<'a> TickSim<'a> {
    fn new(
        bar_ts: &'a [i64],
        bar_close: &[f64],
        signals: &'a SignalBits,
        instrument: &'a Instrument,
        config: &'a EngineConfig,
        timeframe_ns: i64,
    ) -> Result<Self, String> {
        let n = bar_ts.len();
        if n == 0 {
            return Err("leviathan tick engine: empty bar slice".into());
        }
        if bar_close.len() != n || signals.len() != n {
            return Err("leviathan tick engine: bar/signal length mismatch".into());
        }
        if timeframe_ns <= 0 {
            return Err("leviathan tick engine: timeframe_ns must be > 0".into());
        }
        if !instrument.tick_size.is_finite() || instrument.tick_size <= 0.0 {
            return Err("leviathan tick engine: invalid tick size".into());
        }
        Ok(Self {
            bar_ts,
            signals,
            instrument,
            config,
            timeframe_ns,
            tick: instrument.tick_size,
            prec: instrument.price_precision,
            mult: instrument.multiplier,
            fee_unit: instrument.fee_per_side * config.fee_multiplier,
            slip: (config.slippage_ticks.max(0) as f64) * instrument.tick_size,
            latency_ns: config.latency_ns.max(0),
            balance: config.init_cash,
            eq: vec![0.0; n],
            positions: vec![0; n],
            cash: vec![0.0; n],
            trades: Vec::new(),
            pos: None,
            pending_entry: None,
            pending_exit: None,
            bracket: None,
            last_mid: bar_close[0],
            last_tick_ts: bar_ts[0],
            bi: 0,
        })
    }

    #[inline]
    fn equity_now(&self) -> f64 {
        match self.pos {
            Some(p) => {
                self.balance
                    + (self.last_mid - p.entry_price) * (p.side as f64) * self.mult * (p.qty as f64)
            }
            None => self.balance,
        }
    }

    fn entry_qty(&self) -> i64 {
        let fixed = match &self.config.sizing {
            Sizing::FixedContracts { contracts } => *contracts,
            Sizing::RiskPct { contracts, .. } => *contracts,
        }
        .max(1);
        if let Sizing::RiskPct {
            risk_per_trade_pct,
            max_contracts,
            ..
        } = self.config.sizing
        {
            if let Some(st) = self.config.stop_ticks {
                if st > 0.0 {
                    let per_contract = st * self.instrument.tick_value;
                    if per_contract > 0.0 {
                        let risk_usd = self.equity_now() * risk_per_trade_pct / 100.0;
                        if risk_usd > 0.0 {
                            return ((risk_usd / per_contract).floor() as i64)
                                .max(1)
                                .min(max_contracts.max(1));
                        }
                    }
                }
            }
        }
        fixed
    }

    fn close_pos(
        &mut self,
        price_raw: f64,
        ts_ns: i64,
        reason: ExitReason,
        synthetic: bool,
        exit_bar: usize,
    ) {
        if let Some(p) = self.pos.take() {
            let px = py_round(price_raw, self.prec);
            let fee_exit = money_round(self.fee_unit * (p.qty as f64));
            let gross = (px - p.entry_price) * (p.side as f64) * self.mult * (p.qty as f64);
            self.balance += gross - fee_exit;
            let pnl = money_round(gross - p.entry_fee - fee_exit);
            let trade_id = self.trades.len();
            self.trades.push(Trade {
                trade_id,
                symbol_idx: 0,
                symbol: self.instrument.symbol.clone(),
                side: p.side,
                qty: p.qty,
                entry_ts_ns: p.entry_ts,
                exit_ts_ns: ts_ns,
                entry_price: p.entry_price,
                exit_price: px,
                fees_usd: p.entry_fee + fee_exit,
                pnl_usd: pnl,
                synthetic,
                exit_reason: reason,
                bars_held: (exit_bar as i64 - p.entry_bar as i64).max(0),
            });
        }
    }

    fn finish_bar(&mut self, i: usize) {
        let eqv = self.equity_now();
        self.eq[i] = eqv;
        self.positions[i] = self.pos.map_or(0, |p| if p.side > 0 { 1 } else { -1 });
        self.cash[i] = self.balance;
        let close_ts = self.bar_ts[i] + self.timeframe_ns;
        if self.pos.is_none() {
            self.pending_exit = None;
            if self.pending_entry.is_none() {
                let l = self.signals.long_entry.get(i);
                let s = self.signals.short_entry.get(i);
                if l && !s {
                    let q = self.entry_qty();
                    self.pending_entry = Some(TickOrder {
                        side: BUY,
                        qty: q,
                        ready_ts: close_ts + self.latency_ns,
                    });
                } else if s && !l {
                    let q = self.entry_qty();
                    self.pending_entry = Some(TickOrder {
                        side: SELL,
                        qty: q,
                        ready_ts: close_ts + self.latency_ns,
                    });
                }
            }
        } else if self.pending_exit.is_none() {
            let p = self.pos.unwrap();
            let exit_sig = if p.side > 0 {
                self.signals.long_exit.get(i)
            } else {
                self.signals.short_exit.get(i)
            };
            if exit_sig {
                let side = if p.side > 0 { SELL } else { BUY };
                self.pending_exit = Some(TickOrder {
                    side,
                    qty: p.qty,
                    ready_ts: close_ts + self.latency_ns,
                });
            }
        }
        self.bi = i + 1;
    }

    fn process_tick(&mut self, ts_ns: i64, mid: f64) {
        let current_bar = self.bi;
        // 1) Pending market orders become active after latency.
        if self.pending_entry.is_some() && self.pos.is_none() {
            let ord = self.pending_entry.unwrap();
            if ord.ready_ts <= ts_ns {
                self.pending_entry = None;
                let px_raw = if ord.side > 0 {
                    mid + self.slip
                } else {
                    mid - self.slip
                };
                let px = py_round(px_raw, self.prec);
                let fee = money_round(self.fee_unit * (ord.qty as f64));
                self.balance -= fee;
                self.pos = Some(TickPos {
                    side: ord.side,
                    qty: ord.qty,
                    entry_price: px,
                    entry_ts: ts_ns,
                    entry_bar: current_bar,
                    entry_fee: fee,
                });
                let target = self.config.target_ticks.filter(|x| *x > 0.0).map(|t| {
                    let raw = px
                        + if ord.side > 0 {
                            t * self.tick
                        } else {
                            -t * self.tick
                        };
                    round_tick(raw, self.tick, self.prec)
                });
                let stop = self.config.stop_ticks.filter(|x| *x > 0.0).map(|s| {
                    let raw = px
                        - if ord.side > 0 {
                            s * self.tick
                        } else {
                            -s * self.tick
                        };
                    round_tick(raw, self.tick, self.prec)
                });
                if target.is_some() || stop.is_some() {
                    self.bracket = Some(TickBracket {
                        side: ord.side,
                        target,
                        stop,
                        ready_ts: ts_ns + self.latency_ns,
                        delivered: false,
                    });
                }
            }
        }
        if self.pending_exit.is_some() && self.pos.is_some() {
            let ord = self.pending_exit.unwrap();
            if ord.ready_ts <= ts_ns {
                self.pending_exit = None;
                let p = self.pos.unwrap();
                let px_raw = if p.side > 0 {
                    mid - self.slip
                } else {
                    mid + self.slip
                };
                self.bracket = None;
                self.close_pos(px_raw, ts_ns, ExitReason::Signal, false, current_bar);
            }
        }
        // 2) Real tick path bracket evaluation.
        if self.pos.is_some() {
            if let Some(mut b) = self.bracket {
                let long = b.side > 0;
                if !b.delivered && ts_ns >= b.ready_ts {
                    b.delivered = true;
                    if let Some(s) = b.stop {
                        if (long && mid <= s) || (!long && mid >= s) {
                            b.stop = None;
                        }
                    }
                }
                if b.delivered {
                    let mut triggered: Option<(f64, ExitReason)> = None;
                    if long {
                        if let Some(t) = b.target {
                            if mid >= t {
                                triggered = Some((t, ExitReason::Target));
                            }
                        }
                        if triggered.is_none() {
                            if let Some(s) = b.stop {
                                if mid <= s {
                                    triggered = Some((mid - self.slip, ExitReason::Stop));
                                }
                            }
                        }
                    } else {
                        if let Some(s) = b.stop {
                            if mid >= s {
                                triggered = Some((mid + self.slip, ExitReason::Stop));
                            }
                        }
                        if triggered.is_none() {
                            if let Some(t) = b.target {
                                if mid <= t {
                                    triggered = Some((t, ExitReason::Target));
                                }
                            }
                        }
                    }
                    if let Some((px, reason)) = triggered {
                        self.bracket = None;
                        self.close_pos(px, ts_ns, reason, false, current_bar);
                    } else {
                        self.bracket = Some(b);
                    }
                } else {
                    self.bracket = Some(b);
                }
            }
        }
        if self.bracket.is_some() && self.pending_exit.is_none() && self.pos.is_none() {
            self.bracket = None;
        }
    }

    fn is_active(&self) -> bool {
        self.pos.is_some()
            || self.pending_entry.is_some()
            || self.pending_exit.is_some()
            || self.bracket.is_some()
    }

    fn finalize(mut self) -> EngineOutput {
        if let Some(p) = self.pos.take() {
            let exit_px = if p.side > 0 {
                self.last_mid - self.slip
            } else {
                self.last_mid + self.slip
            };
            // Re-insert so close_pos uses the same bookkeeping path.
            self.pos = Some(p);
            let n = self.bar_ts.len();
            self.close_pos(
                exit_px,
                self.bar_ts[n - 1],
                ExitReason::EndOfData,
                true,
                n - 1,
            );
        }
        let mut last_eq = self.config.init_cash;
        for v in self.eq.iter_mut() {
            if !v.is_finite() {
                *v = last_eq;
            }
            last_eq = *v;
        }
        let final_equity = self.eq.last().copied().unwrap_or(self.config.init_cash);
        EngineOutput {
            equity: self.eq,
            positions: self.positions,
            cash: self.cash,
            trades: self.trades,
            total_init: self.config.init_cash,
            final_equity,
        }
    }
}

/// Run the tick execution engine for a single symbol.
///
/// `bar_ts` must contain the bar timestamps (bucket start) aligned with
/// `signals` and `bar_close`; `timeframe_ns` is the bar duration used to
/// compute the signal close timestamp (`bar_ts + timeframe_ns`).
pub fn run_tick_engine<I>(
    bar_ts: &[i64],
    bar_close: &[f64],
    signals: &SignalBits,
    instrument: &Instrument,
    config: &EngineConfig,
    timeframe_ns: i64,
    ticks: I,
) -> Result<EngineOutput, String>
where
    I: IntoIterator<Item = Tick>,
{
    let mut sim = TickSim::new(bar_ts, bar_close, signals, instrument, config, timeframe_ns)?;
    let tick = sim.tick;
    let timeframe_ns = sim.timeframe_ns;
    let n = bar_ts.len();
    let mut last_bucket = i64::MIN;
    for t in ticks {
        if !(t.low.is_finite() && t.high.is_finite() && t.low > 0.0 && t.high > t.low) {
            continue;
        }
        let spread = ((t.high - t.low) / tick).round();
        if spread < 1.0 {
            continue;
        }
        let mid = (t.low + t.high) / 2.0;
        let bucket = t.ts_ns.div_euclid(timeframe_ns) * timeframe_ns;
        if bucket != last_bucket {
            while sim.bi < n && bucket > sim.bar_ts[sim.bi] {
                let i = sim.bi;
                sim.finish_bar(i);
            }
            last_bucket = bucket;
        }
        if sim.bi < n && bucket == sim.bar_ts[sim.bi] {
            sim.last_mid = mid;
            sim.last_tick_ts = t.ts_ns;
            if sim.is_active() {
                sim.process_tick(t.ts_ns, mid);
            }
        }
    }
    while sim.bi < sim.bar_ts.len() {
        let i = sim.bi;
        sim.finish_bar(i);
    }
    Ok(sim.finalize())
}

/// Helper returning a `BitSet` from a boolean vector for tick callers.
pub fn bitset_from_flags(flags: &[bool]) -> BitSet {
    BitSet::from_bools(flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_engine_basic_entry_exit() {
        let tf = 1_000_000_000i64;
        let base = 1_700_000_000_000_000_000i64;
        let bar_ts = [base, base + tf, base + 2 * tf];
        let bar_close = [100.0, 100.0, 100.0];
        let signals = SignalBits {
            long_entry: BitSet::from_bools(&[true, false, false]),
            long_exit: BitSet::from_bools(&[false, true, false]),
            short_entry: BitSet::from_bools(&[false, false, false]),
            short_exit: BitSet::from_bools(&[false, false, false]),
        };
        let inst = Instrument::new("MES", 0.25, 1.25, 5.0, 2, 0.94);
        let cfg = EngineConfig {
            stop_ticks: Some(8.0),
            target_ticks: Some(16.0),
            init_cash: 100_000.0,
            slippage_ticks: 0,
            latency_ns: 0,
            ..Default::default()
        };
        let ticks = [
            Tick {
                ts_ns: base + 10,
                low: 100.0,
                high: 100.25 + 0.25,
            },
            Tick {
                ts_ns: base + tf + 10,
                low: 100.0,
                high: 100.5,
            },
            Tick {
                ts_ns: base + 2 * tf + 10,
                low: 99.0,
                high: 99.5,
            },
        ];
        let out = run_tick_engine(&bar_ts, &bar_close, &signals, &inst, &cfg, tf, ticks).unwrap();
        assert_eq!(out.equity.len(), 3);
        assert!(!out.trades.is_empty());
    }
}
