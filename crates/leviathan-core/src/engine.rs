//! Stage 2 deterministic bar execution engine.
//!
//! This is a clean-room Rust implementation of the frozen Stage 2 contract
//! (see `docs/SEMANTICS.md`). It intentionally preserves the exact rounding,
//! event ordering and state-machine transitions of the Stage 2 oracle so that
//! trades and equity are bit-exact for single-symbol runs.
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::unnecessary_unwrap
)]

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bitset::{BitSet, SignalBits};
use crate::l2::L2BarSnapshot;
use crate::types::{money_round, py_round, round_bar_value, round_tick, Instrument, Px};

pub const BUY: i32 = 1;
pub const SELL: i32 = -1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Bar,
    Tick,
    L2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason {
    #[default]
    Signal,
    Stop,
    Target,
    EndOfData,
    MarginCall,
}

/// Optional deterministic financing / short-borrow / margin accounting.
/// All defaults are zero/None and leave engine outputs bit-exact.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountingConfig {
    /// Annual financing rate charged on long notional (e.g. 0.05 = 5%).
    pub financing_annual_rate: f64,
    /// Annual borrow rate charged on short notional.
    pub short_borrow_rate: f64,
    /// Minimum equity / gross notional required to open a new position.
    pub initial_margin_pct: Option<f64>,
    /// Liquidation threshold: equity <= gross_notional * maintenance_margin_pct.
    pub maintenance_margin_pct: Option<f64>,
}

impl Default for AccountingConfig {
    fn default() -> Self {
        Self {
            financing_annual_rate: 0.0,
            short_borrow_rate: 0.0,
            initial_margin_pct: None,
            maintenance_margin_pct: None,
        }
    }
}

impl AccountingConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.financing_annual_rate.is_finite() || self.financing_annual_rate < 0.0 {
            return Err("accounting.financing_annual_rate must be finite and >= 0".into());
        }
        if !self.short_borrow_rate.is_finite() || self.short_borrow_rate < 0.0 {
            return Err("accounting.short_borrow_rate must be finite and >= 0".into());
        }
        for (name, val) in [
            ("initial_margin_pct", self.initial_margin_pct),
            ("maintenance_margin_pct", self.maintenance_margin_pct),
        ] {
            if let Some(p) = val {
                if !p.is_finite() || p <= 0.0 || p >= 1.0 {
                    return Err(format!("accounting.{name} must be in (0, 1)"));
                }
            }
        }
        Ok(())
    }
    pub fn is_active(&self) -> bool {
        self.financing_annual_rate != 0.0
            || self.short_borrow_rate != 0.0
            || self.initial_margin_pct.is_some()
            || self.maintenance_margin_pct.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Sizing {
    FixedContracts {
        contracts: i64,
    },
    RiskPct {
        /// Risk per trade in percent of the per-symbol equity sleeve (legacy
        /// `risk_per_trade_pct` semantics: 0.2 means 0.2%).
        risk_per_trade_pct: f64,
        contracts: i64,
        max_contracts: i64,
    },
}

impl Default for Sizing {
    fn default() -> Self {
        Sizing::FixedContracts { contracts: 1 }
    }
}

impl Sizing {
    pub fn risk_mode(&self) -> bool {
        matches!(self, Sizing::RiskPct { .. })
    }
    pub fn contracts(&self) -> i64 {
        match self {
            Sizing::FixedContracts { contracts } => *contracts,
            Sizing::RiskPct { contracts, .. } => *contracts,
        }
    }
    pub fn max_contracts(&self) -> i64 {
        match self {
            Sizing::FixedContracts { contracts } => *contracts,
            Sizing::RiskPct { max_contracts, .. } => *max_contracts,
        }
    }
    pub fn risk_pct(&self) -> f64 {
        match self {
            Sizing::FixedContracts { .. } => 0.0,
            Sizing::RiskPct {
                risk_per_trade_pct, ..
            } => *risk_per_trade_pct,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineConfig {
    pub stop_ticks: Option<f64>,
    pub target_ticks: Option<f64>,
    pub init_cash: f64,
    pub fee_multiplier: f64,
    pub slippage_ticks: i64,
    pub latency_ns: i64,
    pub sizing: Sizing,
    pub mode: ExecutionMode,
    /// If false, per-bar position/cash series are not stored (equity and
    /// trades are always produced).
    pub collect_series: bool,
    /// Optional financing/borrow/margin accounting overlay (default inactive).
    pub accounting: AccountingConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            stop_ticks: None,
            target_ticks: None,
            init_cash: 100_000.0,
            fee_multiplier: 1.0,
            slippage_ticks: 1,
            latency_ns: 0,
            sizing: Sizing::default(),
            mode: ExecutionMode::Bar,
            collect_series: true,
            accounting: AccountingConfig::default(),
        }
    }
}

/// Per-symbol bar input. All price slices must have the same length as the
/// shared timestamp slice.
pub struct SymbolInput<'a> {
    pub instrument: Instrument,
    pub open: &'a [f64],
    pub high: &'a [f64],
    pub low: &'a [f64],
    pub close: &'a [f64],
    pub signals: SignalBits,
    /// Optional per-bar real L2 book snapshots (single-symbol L2 mode).
    pub l2_snapshots: Option<&'a [L2BarSnapshot]>,
    /// Optional per-bar chronological intrabar book snapshot paths for
    /// intrabar bracket replay (each inner Vec is ordered by ts_ns).
    pub l2_intrabar: Option<&'a [Vec<L2BarSnapshot>]>,
    /// When true, delivered brackets are evaluated on `l2_intrabar` snapshots
    /// instead of bar OHLC high-first (falls back to OHLC on bars with no path).
    pub l2_intrabar_replay: bool,
    /// When true, market orders require full displayed depth liquidity.
    pub l2_liquidity_consumption: bool,
    /// When true, bracket target exits require snapshot-level liquidity at the
    /// target price (conservative snapshot queue gate).
    pub l2_queue_position: bool,
}

impl<'a> SymbolInput<'a> {
    pub fn new(
        instrument: Instrument,
        open: &'a [f64],
        high: &'a [f64],
        low: &'a [f64],
        close: &'a [f64],
        signals: SignalBits,
    ) -> Self {
        Self {
            instrument,
            open,
            high,
            low,
            close,
            signals,
            l2_snapshots: None,
            l2_intrabar: None,
            l2_intrabar_replay: false,
            l2_liquidity_consumption: false,
            l2_queue_position: false,
        }
    }

    pub fn with_l2(
        mut self,
        snapshots: &'a [L2BarSnapshot],
        liquidity_consumption: bool,
        queue_position: bool,
    ) -> Self {
        self.l2_snapshots = Some(snapshots);
        self.l2_liquidity_consumption = liquidity_consumption;
        self.l2_queue_position = queue_position;
        self
    }

    pub fn with_l2_intrabar(mut self, paths: &'a [Vec<L2BarSnapshot>], replay: bool) -> Self {
        self.l2_intrabar = Some(paths);
        self.l2_intrabar_replay = replay;
        self
    }
}

/// One closed trade in the output schema.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    pub trade_id: usize,
    pub symbol_idx: usize,
    pub symbol: String,
    /// +1 long, -1 short.
    pub side: i32,
    pub qty: i64,
    pub entry_ts_ns: i64,
    pub exit_ts_ns: i64,
    pub entry_price: f64,
    pub exit_price: f64,
    pub fees_usd: f64,
    pub pnl_usd: f64,
    pub synthetic: bool,
    pub exit_reason: ExitReason,
    pub bars_held: i64,
}

impl Trade {
    pub fn side_label(&self) -> &'static str {
        if self.side > 0 {
            "LONG"
        } else {
            "SHORT"
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EngineOutput {
    /// Bar-level equity path (length = number of processed bars).
    pub equity: Vec<f64>,
    /// Bar-level net position sign (-1/0/+1) for single-symbol runs; for
    /// multi-symbol runs, the sign of the combined position.
    pub positions: Vec<i8>,
    /// Bar-level cash balance (single shared account).
    pub cash: Vec<f64>,
    pub trades: Vec<Trade>,
    pub total_init: f64,
    /// Final balance / equity after end-of-data close (legacy parity: the
    /// synthetic close is reported in trades but does not mutate the bar
    /// equity series).
    pub final_equity: f64,
}

#[derive(Clone, Copy, Debug)]
struct Position {
    side: i32,
    qty: i64,
    entry_price: f64,
    entry_ts: i64,
    entry_bar: usize,
    entry_fee: f64,
}

#[derive(Clone, Copy, Debug)]
struct OpenInfo {
    entry_side: i32,
    quantity: i64,
    avg_px_open: f64,
    ts_opened: i64,
    entry_bar: usize,
}

#[derive(Clone, Copy, Debug)]
struct PendingChild {
    side: i32,
    tp_ticks: Option<f64>,
    sl_ticks: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
struct Bracket {
    side: i32,
    qty: i64,
    target: Option<f64>,
    stop: Option<f64>,
    delivered: bool,
    deliver_ready_ts: i64,
    deliver_seq: i64,
    cancel_ready_ts: Option<i64>,
    cancel_seq: i64,
    filled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OrderKind {
    Entry,
    Exit,
}

#[derive(Clone, Copy, Debug)]
struct Order {
    kind: OrderKind,
    side: i32,
    qty: i64,
    oid: u64,
    ready_ts: i64,
    seq: i64,
}

#[derive(Clone, Debug)]
struct RawTrade {
    symbol_idx: usize,
    side: i32,
    qty: i64,
    entry_ts: i64,
    exit_ts: i64,
    entry_price: f64,
    exit_price: f64,
    fees_usd: f64,
    pnl_usd: f64,
    synthetic: bool,
    exit_reason: ExitReason,
    entry_bar: usize,
    exit_bar: usize,
}

struct SymbolState<'a> {
    instrument: Instrument,
    tick: f64,
    tick_value: f64,
    multiplier: f64,
    precision: i32,
    scale: f64,
    fee_base: f64,
    fee_unit: f64,
    o: &'a [f64],
    h: &'a [f64],
    l: &'a [f64],
    c: &'a [f64],
    signals: SignalBits,
    l2_snapshots: Option<&'a [L2BarSnapshot]>,
    l2_intrabar: Option<&'a [Vec<L2BarSnapshot>]>,
    l2_intrabar_replay: bool,
    l2_liquidity_consumption: bool,
    l2_queue_position: bool,
    last_close: f64,
    last_ts: i64,
    last_raw: Option<f64>,
    book_close: f64,
    pos: Option<Position>,
    open_info: Option<OpenInfo>,
    pending_entry: bool,
    pending_exit: bool,
    entry_ids: Vec<u64>,
    pending_child: Option<PendingChild>,
    bracket: Option<Bracket>,
    pending_orders: Vec<Order>,
    cur_o: f64,
    cur_h: f64,
    cur_l: f64,
    cur_c: f64,
}

struct Sim<'a> {
    n: usize,
    n_symbols: usize,
    ts: &'a [i64],
    symbols: Vec<SymbolState<'a>>,
    total_init: f64,
    balance: f64,
    stop_ticks: Option<f64>,
    target_ticks: Option<f64>,
    fee_multiplier: f64,
    slip_ticks: i64,
    latency_ns: i64,
    sizing: Sizing,
    accounting: AccountingConfig,
    acct_prev_ts: i64,
    acct_halted: bool,
    oidc: u64,
    seq: i64,
    trades: Vec<RawTrade>,
    eq: Vec<f64>,
    positions: Vec<i8>,
    cash: Vec<f64>,
    collect_series: bool,
    trade_id_counter: usize,
}

impl<'a> Sim<'a> {
    #[inline]
    fn equity(&self) -> f64 {
        let mut eq = self.balance;
        for st in &self.symbols {
            if let Some(pos) = st.pos {
                eq += (st.last_close - pos.entry_price)
                    * (pos.side as f64)
                    * st.multiplier
                    * (pos.qty as f64);
            }
        }
        eq
    }

    fn gross_notional(&self) -> f64 {
        self.symbols
            .iter()
            .filter_map(|st| {
                st.pos
                    .map(|p| (p.qty as f64) * st.last_close * st.multiplier)
            })
            .sum()
    }

    fn apply_accounting(&mut self, ts: i64, bar_idx: usize) {
        if !self.accounting.is_active() {
            return;
        }
        let dt_years = if self.acct_prev_ts != 0 {
            ((ts - self.acct_prev_ts).max(0) as f64) / (365.25 * 86_400.0 * 1e9)
        } else {
            0.0
        };
        self.acct_prev_ts = ts;
        let mut long_notional = 0.0f64;
        let mut short_notional = 0.0f64;
        for st in &self.symbols {
            if let Some(p) = st.pos {
                let n = (p.qty as f64) * st.last_close * st.multiplier;
                if p.side > 0 {
                    long_notional += n;
                } else {
                    short_notional += n;
                }
            }
        }
        let cost = long_notional * self.accounting.financing_annual_rate * dt_years
            + short_notional * self.accounting.short_borrow_rate * dt_years;
        if cost.is_finite() && cost != 0.0 {
            self.balance -= cost;
        }
        let gross = long_notional + short_notional;
        if !self.acct_halted && gross > 0.0 {
            if let Some(m) = self.accounting.maintenance_margin_pct {
                if self.equity() <= gross * m {
                    self.liquidate_all(ts, bar_idx);
                    self.acct_halted = true;
                }
            }
        }
    }

    fn liquidate_all(&mut self, ts: i64, bar_idx: usize) {
        for si in 0..self.n_symbols {
            let (pos_opt, tick, prec, fee_unit, last_close) = {
                let st = &self.symbols[si];
                (st.pos, st.tick, st.precision, st.fee_unit, st.last_close)
            };
            let Some(pos) = pos_opt else { continue };
            let slip = self.slip_ticks as f64 * tick;
            let raw = if pos.side > 0 {
                last_close - slip
            } else {
                last_close + slip
            };
            let px = py_round(raw, prec);
            let fee_exit = money_round(fee_unit * (pos.qty as f64));
            self.close_position(
                si,
                pos.qty,
                px,
                ts,
                fee_exit,
                ExitReason::MarginCall,
                bar_idx,
            );
            let st = &mut self.symbols[si];
            st.pending_orders.clear();
            st.pending_entry = false;
            st.pending_exit = false;
            st.bracket = None;
            st.pending_child = None;
            st.entry_ids.clear();
        }
    }

    #[inline]
    fn entry_qty(&self, si: usize) -> i64 {
        let fixed = self.sizing.contracts().max(1);
        if self.sizing.risk_mode() {
            if let Some(stop_ticks) = self.stop_ticks {
                if stop_ticks > 0.0 {
                    let per_contract = stop_ticks * self.symbols[si].tick_value;
                    if per_contract > 0.0 {
                        let sleeve = self.equity() / (self.n_symbols.max(1) as f64);
                        let risk_usd = sleeve * self.sizing.risk_pct() / 100.0;
                        if risk_usd > 0.0 {
                            let q = (risk_usd / per_contract).floor() as i64;
                            return q.min(self.sizing.max_contracts()).max(1);
                        }
                    }
                }
            }
        }
        fixed
    }

    fn open_position(
        &mut self,
        si: usize,
        side: i32,
        qty: i64,
        price: f64,
        ts: i64,
        fee: f64,
        bar_idx: usize,
    ) {
        let pos = Position {
            side,
            qty,
            entry_price: price,
            entry_ts: ts,
            entry_bar: bar_idx,
            entry_fee: fee,
        };
        self.balance -= fee;
        let st = &mut self.symbols[si];
        st.pos = Some(pos);
        st.open_info = Some(OpenInfo {
            entry_side: side,
            quantity: qty,
            avg_px_open: price,
            ts_opened: ts,
            entry_bar: bar_idx,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn close_position(
        &mut self,
        si: usize,
        qty_close: i64,
        price: f64,
        ts: i64,
        fee_exit: f64,
        reason: ExitReason,
        bar_idx: usize,
    ) {
        let (pos_opt, mult) = {
            let st = &self.symbols[si];
            (st.pos, st.multiplier)
        };
        let Some(mut pos) = pos_opt else {
            return;
        };
        let q = qty_close.min(pos.qty);
        let qty_f = q as f64;
        let gross = (price - pos.entry_price) * (pos.side as f64) * mult * qty_f;
        let entry_fee_alloc = if pos.qty != 0 {
            pos.entry_fee * (q as f64 / pos.qty as f64)
        } else {
            0.0
        };
        let exit_fee = if qty_close != 0 {
            fee_exit * (q as f64 / qty_close as f64)
        } else {
            0.0
        };
        self.balance += gross - exit_fee;
        let pnl = money_round(gross - entry_fee_alloc - exit_fee);
        self.trades.push(RawTrade {
            symbol_idx: si,
            side: pos.side,
            qty: q,
            entry_ts: pos.entry_ts,
            exit_ts: ts,
            entry_price: pos.entry_price,
            exit_price: price,
            fees_usd: entry_fee_alloc + exit_fee,
            pnl_usd: pnl,
            synthetic: false,
            exit_reason: reason,
            entry_bar: pos.entry_bar,
            exit_bar: bar_idx,
        });
        if q < pos.qty {
            pos.qty -= q;
            pos.entry_fee -= entry_fee_alloc;
            self.symbols[si].pos = Some(pos);
        } else {
            let st = &mut self.symbols[si];
            st.pos = None;
            st.pending_entry = false;
            st.pending_exit = false;
            st.entry_ids.clear();
            st.pending_child = None;
            st.open_info = None;
            st.bracket = None;
        }
    }

    fn trigger_bracket(&mut self, si: usize, price: f64, bar_idx: usize, which_target: bool) {
        let (side, qty, prec, tick, fee_unit, queue_gate) = {
            let st = &self.symbols[si];
            let Some(b) = st.bracket else {
                return;
            };
            let gate = if which_target && st.l2_queue_position {
                match st.l2_snapshots.and_then(|s| s.get(bar_idx)) {
                    Some(snap) => {
                        let exit_side = if b.side > 0 { SELL } else { BUY };
                        !snap.has_liquidity_at(exit_side, price, b.qty as f64)
                    }
                    None => true,
                }
            } else {
                false
            };
            (b.side, b.qty, st.precision, st.tick, st.fee_unit, gate)
        };
        if queue_gate {
            return;
        }
        let ts = self.ts[bar_idx];
        let slip = (self.slip_ticks as f64) * tick;
        let long = side == BUY;
        let raw_fill = if which_target {
            price
        } else if long {
            price - slip
        } else {
            price + slip
        };
        let fill = py_round(raw_fill, prec);
        let fee = money_round(fee_unit * (qty as f64));
        if let Some(b) = self.symbols[si].bracket.as_mut() {
            b.filled = true;
        }
        self.symbols[si].bracket = None;
        self.close_position(
            si,
            qty,
            fill,
            ts,
            fee,
            if which_target {
                ExitReason::Target
            } else {
                ExitReason::Stop
            },
            bar_idx,
        );
    }

    fn try_trigger(
        &mut self,
        si: usize,
        long: bool,
        target: Option<f64>,
        stop: Option<f64>,
        p: f64,
        bar_idx: usize,
    ) -> bool {
        if long {
            if let Some(t) = target {
                if p >= t {
                    self.trigger_bracket(si, p, bar_idx, true);
                    return true;
                }
            }
            if let Some(s) = stop {
                if p <= s {
                    self.trigger_bracket(si, p, bar_idx, false);
                    return true;
                }
            }
        } else {
            if let Some(s) = stop {
                if p >= s {
                    self.trigger_bracket(si, p, bar_idx, false);
                    return true;
                }
            }
            if let Some(t) = target {
                if p <= t {
                    self.trigger_bracket(si, p, bar_idx, true);
                    return true;
                }
            }
        }
        false
    }

    fn trigger_bracket_on_snapshot(
        &mut self,
        si: usize,
        snap: &L2BarSnapshot,
        bar_idx: usize,
        which_target: bool,
    ) {
        let (side, qty, prec, tick, fee_unit, queue_gate, target, stop) = {
            let st = &self.symbols[si];
            let Some(b) = st.bracket else { return };
            if b.filled {
                return;
            }
            let gate = which_target && st.l2_queue_position && b.target.is_some();
            (
                b.side,
                b.qty,
                st.precision,
                st.tick,
                st.fee_unit,
                gate,
                b.target,
                b.stop,
            )
        };
        let long = side == BUY;
        let exit_side = if long { SELL } else { BUY };
        let ts = self.ts[bar_idx];
        let fee = money_round(fee_unit * (qty as f64));
        let fill = if which_target {
            let Some(t) = target else { return };
            if queue_gate && !snap.has_liquidity_at(exit_side, t, qty as f64) {
                return;
            }
            py_round(t, prec)
        } else {
            let Some(s) = stop else { return };
            let vwap_fill = snap
                .depth_vwap(exit_side, qty as f64)
                .filter(|(_, filled, _)| *filled + 1e-9 >= qty as f64)
                .map(|(vwap, _, _)| py_round(vwap, prec));
            match vwap_fill {
                Some(px) => px,
                None => {
                    let slip = (self.slip_ticks as f64) * tick;
                    let raw = if long { s - slip } else { s + slip };
                    py_round(raw, prec)
                }
            }
        };
        if let Some(b) = self.symbols[si].bracket.as_mut() {
            b.filled = true;
        }
        self.symbols[si].bracket = None;
        self.close_position(
            si,
            qty,
            fill,
            ts,
            fee,
            if which_target {
                ExitReason::Target
            } else {
                ExitReason::Stop
            },
            bar_idx,
        );
    }

    fn process_ticks(&mut self, si: usize, bar_idx: usize) {
        let (o, h, l, c) = {
            let st = &self.symbols[si];
            (st.cur_o, st.cur_h, st.cur_l, st.cur_c)
        };
        if self.symbols[si].l2_intrabar_replay {
            if let Some(path) = self.symbols[si].l2_intrabar.and_then(|p| p.get(bar_idx)) {
                if !path.is_empty() {
                    for snap in path {
                        let Some(b) = self.symbols[si].bracket else {
                            break;
                        };
                        if !b.delivered || b.filled {
                            continue;
                        }
                        let Some((bid, ask)) = snap.best_bid_ask() else {
                            continue;
                        };
                        let long = b.side == BUY;
                        let target_hit = b
                            .target
                            .map(|t| if long { bid >= t } else { ask <= t })
                            .unwrap_or(false);
                        let stop_hit = b
                            .stop
                            .map(|s| if long { bid <= s } else { ask >= s })
                            .unwrap_or(false);
                        if long {
                            if target_hit {
                                self.trigger_bracket_on_snapshot(si, snap, bar_idx, true);
                            } else if stop_hit {
                                self.trigger_bracket_on_snapshot(si, snap, bar_idx, false);
                            }
                        } else if stop_hit {
                            self.trigger_bracket_on_snapshot(si, snap, bar_idx, false);
                        } else if target_hit {
                            self.trigger_bracket_on_snapshot(si, snap, bar_idx, true);
                        }
                    }
                    let st = &mut self.symbols[si];
                    st.last_raw = Some(c);
                    st.book_close = c;
                    return;
                }
            }
        }
        let b_opt = self.symbols[si].bracket;
        if let Some(b) = b_opt {
            if b.delivered {
                let long = b.side == BUY;
                let target = b.target;
                let stop = b.stop;
                let mut last = self.symbols[si].last_raw;
                let mut filled = false;
                if last.is_none() || o != last.unwrap() {
                    last = Some(o);
                    if self.try_trigger(si, long, target, stop, o, bar_idx) {
                        filled = true;
                    }
                }
                if !filled {
                    let lv = last.unwrap();
                    if h > lv {
                        last = Some(h);
                        if self.try_trigger(si, long, target, stop, h, bar_idx) {
                            filled = true;
                        }
                    }
                }
                if !filled {
                    let lv = last.unwrap();
                    if l < lv {
                        last = Some(l);
                        if self.try_trigger(si, long, target, stop, l, bar_idx) {
                            filled = true;
                        }
                    }
                }
                if !filled {
                    let lv = last.unwrap();
                    if c != lv {
                        self.try_trigger(si, long, target, stop, c, bar_idx);
                    }
                }
            }
        }
        let st = &mut self.symbols[si];
        st.last_raw = Some(c);
        st.book_close = c;
    }

    fn submit_pending_child(
        &mut self,
        si: usize,
        side: i32,
        qty: i64,
        fill_price: f64,
        clock_ts: i64,
    ) {
        let Some(child) = self.symbols[si].pending_child.take() else {
            return;
        };
        let (tick, prec) = {
            let st = &self.symbols[si];
            (st.tick, st.precision)
        };
        let long = child.side == BUY;
        let target = match child.tp_ticks {
            Some(tp) if tp != 0.0 => {
                let raw = fill_price + if long { tp * tick } else { -tp * tick };
                Some(round_tick(raw, tick, prec))
            }
            _ => None,
        };
        let stop = match child.sl_ticks {
            Some(sl) if sl != 0.0 => {
                let raw = fill_price - if long { sl * tick } else { -sl * tick };
                Some(round_tick(raw, tick, prec))
            }
            _ => None,
        };
        if target.is_some() || stop.is_some() {
            self.seq += 1;
            let seq = self.seq;
            let st = &mut self.symbols[si];
            st.bracket = Some(Bracket {
                side,
                qty,
                target,
                stop,
                delivered: false,
                deliver_ready_ts: clock_ts + self.latency_ns,
                deliver_seq: seq,
                cancel_ready_ts: None,
                cancel_seq: 0,
                filled: false,
            });
        }
    }

    fn fill_order(&mut self, si: usize, order: &Order, bar_idx: usize, clock_ts: i64) {
        let (close, prec, tick, fee_unit, l2_snap, l2_liq) = {
            let st = &self.symbols[si];
            (
                st.book_close,
                st.precision,
                st.tick,
                st.fee_unit,
                st.l2_snapshots.and_then(|s| s.get(bar_idx)),
                st.l2_liquidity_consumption,
            )
        };
        let side = order.side;
        let qty = order.qty;
        let slip = (self.slip_ticks as f64) * tick;
        let mut reject = false;
        let px = if let Some(snap) = l2_snap {
            match snap.depth_vwap(side, qty as f64) {
                Some((vwap, filled, _)) if filled + 1e-9 >= qty as f64 => py_round(vwap, prec),
                Some(_) | None => {
                    if l2_liq {
                        reject = true;
                        0.0
                    } else {
                        let raw_px = if side == BUY {
                            close + slip
                        } else {
                            close - slip
                        };
                        py_round(raw_px, prec)
                    }
                }
            }
        } else if l2_liq {
            reject = true;
            0.0
        } else {
            let raw_px = if side == BUY {
                close + slip
            } else {
                close - slip
            };
            py_round(raw_px, prec)
        };
        if reject {
            if order.kind == OrderKind::Entry {
                let st = &mut self.symbols[si];
                st.entry_ids.retain(|&x| x != order.oid);
                st.pending_entry = false;
                st.pending_child = None;
            } else {
                self.symbols[si].pending_exit = false;
            }
            return;
        }
        let fee = money_round(fee_unit * (qty as f64));
        if order.kind == OrderKind::Entry {
            let st = &mut self.symbols[si];
            if let Some(pos) = st.entry_ids.iter().position(|&x| x == order.oid) {
                st.entry_ids.remove(pos);
                st.pending_entry = false;
            }
        }
        let pos_opt = self.symbols[si].pos;
        let open_or_add = pos_opt.is_none()
            || pos_opt.is_some_and(|p| p.side > 0 && side == BUY)
            || pos_opt.is_some_and(|p| p.side < 0 && side == SELL);
        if open_or_add {
            if pos_opt.is_none() {
                self.open_position(si, side, qty, px, clock_ts, fee, bar_idx);
            } else {
                let mut pos = pos_opt.unwrap();
                let new_qty = pos.qty + qty;
                let entry_price =
                    (pos.entry_price * (pos.qty as f64) + px * (qty as f64)) / (new_qty as f64);
                pos.entry_price = entry_price;
                pos.qty = new_qty;
                pos.entry_fee += fee;
                self.balance -= fee;
                let st = &mut self.symbols[si];
                st.pos = Some(pos);
                if let Some(info) = st.open_info.as_mut() {
                    info.quantity = new_qty;
                    info.avg_px_open = entry_price;
                }
            }
            if order.kind == OrderKind::Entry && self.symbols[si].pending_child.is_some() {
                self.submit_pending_child(si, side, qty, px, clock_ts);
            }
            return;
        }
        let pos = pos_opt.unwrap();
        let close_qty = qty.min(pos.qty);
        let fee_close = if qty != 0 {
            fee * (close_qty as f64 / qty as f64)
        } else {
            0.0
        };
        self.close_position(
            si,
            close_qty,
            px,
            clock_ts,
            fee_close,
            ExitReason::Signal,
            bar_idx,
        );
        let rem = qty - close_qty;
        if rem > 0 {
            let fee_rem = if qty != 0 {
                fee * (rem as f64 / qty as f64)
            } else {
                0.0
            };
            self.open_position(si, side, rem, px, clock_ts, fee_rem, bar_idx);
        }
    }

    fn settle(&mut self, clock_ts: i64, bar_idx: usize) {
        #[derive(Clone, Copy)]
        enum Ev {
            Order(usize, usize),
            Deliver(usize),
            Cancel(usize),
        }
        for _ in 0..1000 {
            let mut best: Option<(i64, i64, Ev)> = None;
            {
                let consider = |t: i64, s: i64, ev: Ev, best: &mut Option<(i64, i64, Ev)>| {
                    if t <= clock_ts {
                        let key = (t, s);
                        match best {
                            Some((bt, bs, _)) if key >= (*bt, *bs) => {}
                            _ => *best = Some((t, s, ev)),
                        }
                    }
                };
                for si in 0..self.n_symbols {
                    let st = &self.symbols[si];
                    for (oi, o) in st.pending_orders.iter().enumerate() {
                        consider(o.ready_ts, o.seq, Ev::Order(si, oi), &mut best);
                    }
                    if let Some(b) = &st.bracket {
                        if !b.delivered && !b.filled {
                            consider(
                                b.deliver_ready_ts,
                                b.deliver_seq,
                                Ev::Deliver(si),
                                &mut best,
                            );
                        }
                        if !b.filled {
                            if let Some(ct) = b.cancel_ready_ts {
                                consider(ct, b.cancel_seq, Ev::Cancel(si), &mut best);
                            }
                        }
                    }
                }
            }
            let Some((_, _, ev)) = best else {
                break;
            };
            match ev {
                Ev::Order(si, oi) => {
                    if oi >= self.symbols[si].pending_orders.len() {
                        continue;
                    }
                    let order = self.symbols[si].pending_orders.remove(oi);
                    self.fill_order(si, &order, bar_idx, clock_ts);
                }
                Ev::Deliver(si) => {
                    let b_opt = self.symbols[si].bracket;
                    let Some(b) = b_opt else {
                        continue;
                    };
                    if b.filled {
                        continue;
                    }
                    let close = self.symbols[si].book_close;
                    let long = b.side == BUY;
                    if let Some(bb) = self.symbols[si].bracket.as_mut() {
                        bb.delivered = true;
                        if let Some(stop) = bb.stop {
                            if (long && close <= stop) || (!long && close >= stop) {
                                bb.stop = None;
                            }
                        }
                    }
                    if let Some(tgt) = b.target {
                        if (long && close >= tgt) || (!long && close <= tgt) {
                            let qty = b.qty;
                            let fee = money_round(self.symbols[si].fee_unit * (qty as f64));
                            let prec = self.symbols[si].precision;
                            if let Some(bb) = self.symbols[si].bracket.as_mut() {
                                bb.filled = true;
                            }
                            self.symbols[si].bracket = None;
                            self.close_position(
                                si,
                                qty,
                                py_round(close, prec),
                                clock_ts,
                                fee,
                                ExitReason::Target,
                                bar_idx,
                            );
                        }
                    }
                }
                Ev::Cancel(si) => {
                    let should_cancel = match &self.symbols[si].bracket {
                        Some(b) => !b.filled,
                        None => false,
                    };
                    if should_cancel {
                        self.symbols[si].bracket = None;
                    }
                }
            }
        }
    }

    #[inline]
    fn combined_position_sign(&self) -> i8 {
        let mut net = 0i64;
        for st in &self.symbols {
            if let Some(p) = st.pos {
                net += p.qty * (p.side as i64);
            }
        }
        if net > 0 {
            1
        } else if net < 0 {
            -1
        } else {
            0
        }
    }

    fn step(&mut self, i: usize, rounded: &[Vec<[f64; 4]>], local: usize) {
        let ts = self.ts[i];
        let single = self.n_symbols == 1;
        for si in 0..self.n_symbols {
            let bar = rounded[si][local];
            let (o_v, h_v, l_v, c) = (bar[0], bar[1], bar[2], bar[3]);
            {
                let st = &mut self.symbols[si];
                st.cur_o = o_v;
                st.cur_h = h_v;
                st.cur_l = l_v;
                st.cur_c = c;
            }
            let delivered = self.symbols[si].bracket.is_some_and(|b| b.delivered);
            if delivered {
                self.process_ticks(si, i);
            } else {
                let st = &mut self.symbols[si];
                st.last_raw = Some(c);
                st.book_close = c;
            }
            {
                let st = &mut self.symbols[si];
                st.last_close = c;
                st.last_ts = ts;
            }
            let pos = self.symbols[si].pos;
            let sig = &self.symbols[si].signals;
            let le = sig.long_entry.get_fast(i);
            let lx = sig.long_exit.get_fast(i);
            let se = sig.short_entry.get_fast(i);
            let sx = sig.short_exit.get_fast(i);
            if pos.is_none() {
                self.symbols[si].pending_exit = false;
                if !self.acct_halted && !self.symbols[si].pending_entry {
                    let side = if le && !se {
                        Some(BUY)
                    } else if se && !le {
                        Some(SELL)
                    } else {
                        None
                    };
                    let im_ok = side.is_some_and(|_| {
                        let qty = self.entry_qty(si);
                        match self.accounting.initial_margin_pct {
                            None => true,
                            Some(pct) => {
                                let new_notional = (qty as f64)
                                    * self.symbols[si].last_close
                                    * self.symbols[si].multiplier;
                                self.equity() >= (self.gross_notional() + new_notional) * pct
                            }
                        }
                    });
                    if let Some(side) = side.filter(|_| im_ok) {
                        let qty = self.entry_qty(si);
                        self.oidc += 1;
                        let oid = self.oidc;
                        self.symbols[si].pending_entry = true;
                        self.symbols[si].entry_ids.push(oid);
                        let has_tp = self.target_ticks.is_some_and(|v| v > 0.0);
                        let has_sl = self.stop_ticks.is_some_and(|v| v > 0.0);
                        if has_tp || has_sl {
                            self.symbols[si].pending_child = Some(PendingChild {
                                side,
                                tp_ticks: if has_tp { self.target_ticks } else { None },
                                sl_ticks: if has_sl { self.stop_ticks } else { None },
                            });
                        }
                        self.seq += 1;
                        let seq = self.seq;
                        self.symbols[si].pending_orders.push(Order {
                            kind: OrderKind::Entry,
                            side,
                            qty,
                            oid,
                            ready_ts: ts + self.latency_ns,
                            seq,
                        });
                    }
                }
            } else if !self.symbols[si].pending_exit {
                let pos = pos.unwrap();
                let exit_sig = if pos.side > 0 { lx } else { sx };
                if exit_sig {
                    let qty = pos.qty.abs();
                    let side = if pos.side > 0 { SELL } else { BUY };
                    self.oidc += 1;
                    self.symbols[si].pending_exit = true;
                    let has_bracket = self.symbols[si].bracket.is_some();
                    if has_bracket {
                        let need_cancel = self.symbols[si]
                            .bracket
                            .as_ref()
                            .is_some_and(|b| b.cancel_ready_ts.is_none());
                        if need_cancel {
                            self.seq += 1;
                            let seq = self.seq;
                            if let Some(b) = self.symbols[si].bracket.as_mut() {
                                b.cancel_ready_ts = Some(ts + self.latency_ns);
                                b.cancel_seq = seq;
                            }
                        }
                    }
                    self.seq += 1;
                    let seq = self.seq;
                    self.symbols[si].pending_orders.push(Order {
                        kind: OrderKind::Exit,
                        side,
                        qty,
                        oid: self.oidc,
                        ready_ts: ts + self.latency_ns,
                        seq,
                    });
                }
            }
            if single {
                let eqv = match self.symbols[0].pos {
                    None => self.balance,
                    Some(p) => {
                        self.balance
                            + (c - p.entry_price)
                                * (p.side as f64)
                                * self.symbols[0].multiplier
                                * (p.qty as f64)
                    }
                };
                self.eq[i] = eqv;
            } else {
                self.eq[i] = self.equity();
            }
            if self.collect_series {
                self.positions[i] = self.combined_position_sign();
                self.cash[i] = self.balance;
            }
            let mut need_settle = false;
            for si2 in 0..self.n_symbols {
                let st2 = &self.symbols[si2];
                if !st2.pending_orders.is_empty() {
                    need_settle = true;
                    break;
                }
                if let Some(b2) = &st2.bracket {
                    if !b2.delivered || b2.cancel_ready_ts.is_some() {
                        need_settle = true;
                        break;
                    }
                }
            }
            if need_settle {
                self.settle(ts, i);
            }
            if self.accounting.is_active() {
                self.apply_accounting(ts, i);
                self.eq[i] = self.equity();
                if self.collect_series {
                    self.positions[i] = self.combined_position_sign();
                    self.cash[i] = self.balance;
                }
            }
        }
    }

    fn finalize(&mut self) {
        let slip_ticks = self.slip_ticks;
        for si in 0..self.n_symbols {
            let (info_opt, last_close, last_ts, tick, mult, fee_base, precision) = {
                let st = &self.symbols[si];
                (
                    st.open_info,
                    st.last_close,
                    st.last_ts,
                    st.tick,
                    st.multiplier,
                    st.fee_base,
                    st.precision,
                )
            };
            let Some(info) = info_opt else {
                continue;
            };
            let slip = (slip_ticks as f64) * tick;
            let long = info.entry_side == BUY;
            let exit_px = if long {
                last_close - slip
            } else {
                last_close + slip
            };
            let exit_px = py_round(exit_px, precision);
            let qty = if info.quantity != 0 { info.quantity } else { 1 };
            let gross = if long {
                (exit_px - info.avg_px_open) * mult * (qty as f64)
            } else {
                (info.avg_px_open - exit_px) * mult * (qty as f64)
            };
            let commission = 2.0 * fee_base * self.fee_multiplier * (qty as f64);
            self.trades.push(RawTrade {
                symbol_idx: si,
                side: info.entry_side,
                qty,
                entry_ts: info.ts_opened,
                exit_ts: last_ts,
                entry_price: info.avg_px_open,
                exit_price: exit_px,
                fees_usd: commission,
                pnl_usd: gross - commission,
                synthetic: true,
                exit_reason: ExitReason::EndOfData,
                entry_bar: info.entry_bar,
                exit_bar: self.n.saturating_sub(1),
            });
        }
        let mut last = self.total_init;
        for v in self.eq.iter_mut() {
            if !v.is_finite() {
                *v = last;
            }
            last = *v;
        }
    }

    fn run(&mut self) {
        const CHUNK: usize = 131_072;
        #[derive(Clone, Copy)]
        struct RoundSpec<'a> {
            o: &'a [f64],
            h: &'a [f64],
            l: &'a [f64],
            c: &'a [f64],
            prec: i32,
            scale: f64,
        }
        impl RoundSpec<'_> {
            fn round(&self, start: usize, end: usize) -> Vec<[f64; 4]> {
                let o = &self.o[start..end];
                let h = &self.h[start..end];
                let l = &self.l[start..end];
                let c = &self.c[start..end];
                let prec = self.prec;
                let scale = self.scale;
                o.par_iter()
                    .zip(h.par_iter())
                    .zip(l.par_iter())
                    .zip(c.par_iter())
                    .map(|(((&ov, &hv), &lv), &cv)| {
                        [
                            round_bar_value(ov, prec, scale),
                            round_bar_value(hv, prec, scale),
                            round_bar_value(lv, prec, scale),
                            round_bar_value(cv, prec, scale),
                        ]
                    })
                    .collect()
            }
        }
        let specs: Vec<RoundSpec<'a>> = self
            .symbols
            .iter()
            .map(|st| RoundSpec {
                o: st.o,
                h: st.h,
                l: st.l,
                c: st.c,
                prec: st.precision,
                scale: st.scale,
            })
            .collect();
        let n = self.n;
        let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, Vec<Vec<[f64; 4]>>)>(2);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut i0 = 0usize;
                while i0 < n {
                    let i1 = (i0 + CHUNK).min(n);
                    let rounded: Vec<Vec<[f64; 4]>> =
                        specs.par_iter().map(|sp| sp.round(i0, i1)).collect();
                    if tx.send((i0, rounded)).is_err() {
                        break;
                    }
                    i0 = i1;
                }
            });
            let mut i0 = 0usize;
            while i0 < n {
                let (chunk_start, rounded) = rx.recv().expect("rounding producer");
                debug_assert_eq!(chunk_start, i0);
                let i1 = (i0 + CHUNK).min(n);
                for i in i0..i1 {
                    self.step(i, &rounded, i - i0);
                }
                i0 = i1;
            }
        });
        self.finalize();
    }
}

/// Run the Stage 2 bar engine over shared timestamps and per-symbol inputs.
pub fn run_bar_engine(
    ts: &[i64],
    inputs: Vec<SymbolInput<'_>>,
    config: &EngineConfig,
) -> Result<EngineOutput, String> {
    let n = ts.len();
    if n == 0 {
        return Err("leviathan: empty bar slice".into());
    }
    if inputs.is_empty() {
        return Err("leviathan: at least one symbol is required".into());
    }
    let n_symbols = inputs.len();
    let mut symbols = Vec::with_capacity(n_symbols);
    for (si, input) in inputs.into_iter().enumerate() {
        if input.open.len() != n
            || input.high.len() != n
            || input.low.len() != n
            || input.close.len() != n
        {
            return Err(format!(
                "leviathan: symbol {si} price columns length mismatch (expected {n})"
            ));
        }
        if input.signals.len() != n {
            return Err(format!(
                "leviathan: symbol {si} signal bitset length mismatch (expected {n}, got {})",
                input.signals.len()
            ));
        }
        let inst = input.instrument;
        if !inst.tick_size.is_finite()
            || inst.tick_size <= 0.0
            || !inst.tick_value.is_finite()
            || inst.tick_value <= 0.0
            || !inst.multiplier.is_finite()
            || inst.multiplier <= 0.0
        {
            return Err(format!(
                "leviathan: invalid instrument metadata for {}",
                inst.symbol
            ));
        }
        let precision = inst.price_precision;
        let scale = 10f64.powi(precision);
        let first_c = round_bar_value(input.close[0], precision, scale);
        let fee_unit = inst.fee_per_side * config.fee_multiplier;
        symbols.push(SymbolState {
            tick: inst.tick_size,
            tick_value: inst.tick_value,
            multiplier: inst.multiplier,
            precision,
            scale,
            fee_base: inst.fee_per_side,
            fee_unit,
            instrument: inst,
            o: input.open,
            h: input.high,
            l: input.low,
            c: input.close,
            signals: input.signals,
            l2_snapshots: input.l2_snapshots,
            l2_intrabar: input.l2_intrabar,
            l2_intrabar_replay: input.l2_intrabar_replay,
            l2_liquidity_consumption: input.l2_liquidity_consumption,
            l2_queue_position: input.l2_queue_position,
            last_close: first_c,
            last_ts: 0,
            last_raw: None,
            book_close: first_c,
            pos: None,
            open_info: None,
            pending_entry: false,
            pending_exit: false,
            entry_ids: Vec::new(),
            pending_child: None,
            bracket: None,
            pending_orders: Vec::new(),
            cur_o: 0.0,
            cur_h: 0.0,
            cur_l: 0.0,
            cur_c: 0.0,
        });
    }
    let total_init = config.init_cash * (n_symbols as f64);
    if !config.init_cash.is_finite() || config.init_cash <= 0.0 {
        return Err("leviathan: init_cash must be finite and positive".into());
    }
    let mut sim = Sim {
        n,
        n_symbols,
        ts,
        symbols,
        total_init,
        balance: total_init,
        stop_ticks: config.stop_ticks,
        target_ticks: config.target_ticks,
        fee_multiplier: config.fee_multiplier,
        slip_ticks: config.slippage_ticks.max(0),
        latency_ns: config.latency_ns.max(0),
        sizing: config.sizing,
        accounting: config.accounting,
        acct_prev_ts: 0,
        acct_halted: false,
        oidc: 0,
        seq: 0,
        trades: Vec::with_capacity(256),
        eq: vec![0.0; n],
        positions: if config.collect_series {
            vec![0; n]
        } else {
            Vec::new()
        },
        cash: if config.collect_series {
            vec![0.0; n]
        } else {
            Vec::new()
        },
        collect_series: config.collect_series,
        trade_id_counter: 0,
    };
    sim.run();
    let mut trades = Vec::with_capacity(sim.trades.len());
    for raw in &sim.trades {
        let trade_id = sim.trade_id_counter;
        sim.trade_id_counter += 1;
        trades.push(Trade {
            trade_id,
            symbol_idx: raw.symbol_idx,
            symbol: sim.symbols[raw.symbol_idx].instrument.symbol.clone(),
            side: raw.side,
            qty: raw.qty,
            entry_ts_ns: raw.entry_ts,
            exit_ts_ns: raw.exit_ts,
            entry_price: raw.entry_price,
            exit_price: raw.exit_price,
            fees_usd: raw.fees_usd,
            pnl_usd: raw.pnl_usd,
            synthetic: raw.synthetic,
            exit_reason: raw.exit_reason,
            bars_held: (raw.exit_bar as i64 - raw.entry_bar as i64).max(0),
        });
    }
    let final_equity = sim.eq.last().copied().unwrap_or(total_init);
    Ok(EngineOutput {
        equity: sim.eq,
        positions: sim.positions,
        cash: sim.cash,
        trades,
        total_init,
        final_equity,
    })
}

/// Helper for tests/tools: build `SignalBits` from boolean vectors.
pub fn signals_from_bools(
    le: &[bool],
    lx: &[bool],
    se: &[bool],
    sx: &[bool],
) -> Result<SignalBits, String> {
    let n = le.len();
    if lx.len() != n || se.len() != n || sx.len() != n {
        return Err("signal arrays must have equal length".into());
    }
    Ok(SignalBits {
        long_entry: BitSet::from_bools(le),
        long_exit: BitSet::from_bools(lx),
        short_entry: BitSet::from_bools(se),
        short_exit: BitSet::from_bools(sx),
    })
}

/// Convert a decimal price to scaled integer ticks for reporting/fixed-point
/// consumers.
pub fn price_to_ticks(price: f64, tick_size: f64) -> Px {
    Px((price / tick_size).round_ties_even() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst() -> Instrument {
        Instrument::new("MNQ", 0.25, 0.5, 2.0, 2, 0.94)
    }

    #[test]
    fn python_round_matches_half_even_ties() {
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(py_round(1.005, 2), 1.0);
        assert_eq!(py_round(2.5, 0), 2.0);
        assert_eq!(py_round(3.5, 0), 4.0);
        assert_eq!(py_round(-2.5, 0), -2.0);
        assert_eq!(py_round(100.53, 2), 100.53);
        assert_eq!(money_round(1.005), 1.0);
        assert_eq!(money_round(-0.0), 0.0);
    }

    #[test]
    fn round_bar_value_matches_stage2_round_array() {
        for prec in [0i32, 2, 4, 6] {
            let scale = 10f64.powi(prec);
            assert_eq!(round_bar_value(2.675, prec, scale), py_round(2.675, prec));
            assert_eq!(round_bar_value(1.005, prec, scale), py_round(1.005, prec));
            assert_eq!(
                round_bar_value(100.123456, prec, scale),
                py_round(100.123456, prec)
            );
        }
        assert_eq!(round_tick(100.53, 0.25, 2), 100.5);
        assert_eq!(round_tick(101.13, 0.25, 2), 101.25);
    }

    #[test]
    fn delayed_bracket_stop_rejected_when_already_in_market() {
        let n = 8;
        let base = 1_700_000_000_000_000_000i64;
        let ts: Vec<i64> = (0..n).map(|i| base + i as i64 * 1_000_000_000).collect();
        let o = [100.0, 100.0, 98.0, 97.0, 98.0, 99.0, 99.0, 99.0];
        let h = [100.0, 100.0, 98.0, 98.0, 99.0, 99.0, 99.0, 99.0];
        let l = [100.0, 100.0, 97.0, 97.0, 98.0, 99.0, 99.0, 99.0];
        let c = [100.0, 100.0, 97.0, 97.0, 98.0, 99.0, 99.0, 99.0];
        let mut le = [false; 8];
        le[0] = true;
        let mut lx = [false; 8];
        lx[4] = true;
        let se = [false; 8];
        let sx = [false; 8];
        let signals = signals_from_bools(&le, &lx, &se, &sx).unwrap();
        let cfg = EngineConfig {
            stop_ticks: Some(4.0),
            target_ticks: Some(20.0),
            init_cash: 100_000.0,
            fee_multiplier: 1.0,
            slippage_ticks: 0,
            latency_ns: 2_000_000,
            sizing: Sizing::FixedContracts { contracts: 1 },
            ..Default::default()
        };
        let out = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst(), &o, &h, &l, &c, signals)],
            &cfg,
        )
        .unwrap();
        assert_eq!(out.trades.len(), 1);
        let tr = &out.trades[0];
        assert_eq!(tr.entry_ts_ns, ts[1]);
        assert_eq!(tr.exit_ts_ns, ts[5]);
        assert_eq!(tr.exit_price, 99.0);

        let cfg0 = EngineConfig {
            latency_ns: 0,
            ..cfg
        };
        let signals = signals_from_bools(&le, &lx, &se, &sx).unwrap();
        let out0 = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst(), &o, &h, &l, &c, signals)],
            &cfg0,
        )
        .unwrap();
        assert_eq!(out0.trades.len(), 1);
        assert_eq!(out0.trades[0].exit_ts_ns, ts[2]);
        assert_eq!(out0.trades[0].exit_price, 98.0);
    }

    #[test]
    fn bracket_high_low_equity_regression() {
        let n = 80;
        let base = 1_700_000_000_000_000_000i64;
        let ts: Vec<i64> = (0..n).map(|i| base + i as i64 * 1_000_000_000).collect();
        let o = vec![100.0; n];
        let mut h = vec![100.25; n];
        let mut l = vec![99.75; n];
        let c = vec![100.0; n];
        l[8] = 98.75;
        h[14] = 101.75;
        l[24] = 98.75;
        h[32] = 101.75;
        let mut le = vec![false; n];
        for i in [1usize, 11, 21, 29] {
            le[i] = true;
        }
        let lx = vec![false; n];
        let se = vec![false; n];
        let sx = vec![false; n];
        let signals = signals_from_bools(&le, &lx, &se, &sx).unwrap();
        let cfg = EngineConfig {
            stop_ticks: Some(4.0),
            target_ticks: Some(6.0),
            init_cash: 100_000.0,
            fee_multiplier: 1.0,
            slippage_ticks: 1,
            latency_ns: 2_000_000,
            sizing: Sizing::FixedContracts { contracts: 1 },
            ..Default::default()
        };
        let out = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst(), &o, &h, &l, &c, signals)],
            &cfg,
        )
        .unwrap();
        assert_eq!(out.trades.len(), 4);
        let exits: Vec<i64> = out.trades.iter().map(|t| t.exit_ts_ns).collect();
        assert_eq!(exits, vec![ts[8], ts[14], ts[24], ts[32]]);
    }

    #[test]
    fn accounting_financing_and_margin_call() {
        let n = 6;
        let day = 86_400_000_000_000i64;
        let base = 1_767_571_200_000_000_000i64; // 2026-01-05 00:00 UTC
        let ts: Vec<i64> = (0..n).map(|i| base + i as i64 * day).collect();
        let o = [100.0, 100.0, 100.0, 100.0, 100.0, 100.0];
        let h = [100.0, 100.0, 100.0, 100.0, 100.0, 100.0];
        let l = [100.0, 100.0, 100.0, 100.0, 100.0, 100.0];
        let c = [100.0, 100.0, 100.0, 100.0, 100.0, 100.0];
        let mut le = [false; 6];
        le[0] = true;
        let lx = [false; 6];
        let se = [false; 6];
        let sx = [false; 6];
        let sig = signals_from_bools(&le, &lx, &se, &sx).unwrap();
        let base_cfg = EngineConfig {
            init_cash: 1000.0,
            latency_ns: 0,
            slippage_ticks: 0,
            ..Default::default()
        };
        let out0 = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst(), &o, &h, &l, &c, sig.clone())],
            &base_cfg,
        )
        .unwrap();
        let cfg = EngineConfig {
            accounting: AccountingConfig {
                financing_annual_rate: 3.65,
                ..Default::default()
            },
            ..base_cfg
        };
        let out1 = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst(), &o, &h, &l, &c, sig.clone())],
            &cfg,
        )
        .unwrap();
        assert!(out1.final_equity < out0.final_equity - 1.0);

        // Maintenance margin breach liquidates and halts new entries.
        let falling = [100.0, 90.0, 80.0, 70.0, 60.0, 50.0];
        let sig2 =
            signals_from_bools(&[true, false, false, false, false, true], &lx, &se, &sx).unwrap();
        let mcfg = EngineConfig {
            init_cash: 100.0,
            accounting: AccountingConfig {
                maintenance_margin_pct: Some(0.4),
                ..Default::default()
            },
            ..base_cfg
        };
        let out2 = run_bar_engine(
            &ts,
            vec![SymbolInput::new(
                inst(),
                &falling,
                &falling,
                &falling,
                &falling,
                sig2,
            )],
            &mcfg,
        )
        .unwrap();
        assert_eq!(out2.trades.len(), 1);
        assert_eq!(out2.trades[0].exit_reason, ExitReason::MarginCall);
        // Default config is inactive and preserves baseline.
        assert!(!AccountingConfig::default().is_active());
    }

    fn snap(ts_ns: i64, bid: f64, ask: f64, bqty: f64, aqty: f64) -> L2BarSnapshot {
        let mut s = L2BarSnapshot {
            ts_ns,
            bid_len: 1,
            ask_len: 1,
            ..Default::default()
        };
        s.bids[0] = crate::l2::L2Level {
            price: bid,
            qty: bqty,
        };
        s.asks[0] = crate::l2::L2Level {
            price: ask,
            qty: aqty,
        };
        s
    }

    #[test]
    fn intrabar_l2_bracket_stop_uses_depth_path_vwap() {
        let n = 3;
        let base = 1_700_000_000_000_000_000i64;
        let ts: Vec<i64> = (0..n).map(|i| base + i as i64 * 1_000_000_000).collect();
        let o = [100.0, 100.0, 100.0];
        let h = [100.0, 101.0, 100.0];
        let l = [100.0, 98.0, 100.0];
        let c = [100.0, 100.0, 100.0];
        let sig = signals_from_bools(&[true, false, false], &[false; 3], &[false; 3], &[false; 3])
            .unwrap();
        // Bar 1 bar-OHLC would stop at 98.0; chronological snapshots see bid
        // 100.0 then 98.5 and stop fills at the snapshot depth-VWAP 98.5.
        let bar_snaps: Vec<L2BarSnapshot> = vec![
            snap(ts[0], 100.0, 100.25, 10.0, 10.0),
            snap(ts[1], 100.0, 100.25, 10.0, 10.0),
            snap(ts[2], 100.0, 100.25, 10.0, 10.0),
        ];
        let mut path0 = vec![];
        let path1 = vec![
            snap(ts[1] + 1, 100.0, 100.25, 10.0, 10.0),
            snap(ts[1] + 2, 98.5, 98.75, 10.0, 10.0),
        ];
        let path2 = vec![];
        path0.clear();
        let paths = vec![path0, path1, path2];
        let cfg = EngineConfig {
            stop_ticks: Some(4.0),   // 1.0 point -> stop 99.0
            target_ticks: Some(8.0), // 2.0 points -> target 102.0
            init_cash: 1000.0,
            latency_ns: 0,
            slippage_ticks: 0,
            mode: ExecutionMode::L2,
            ..Default::default()
        };
        let mut input = SymbolInput::new(inst(), &o, &h, &l, &c, sig)
            .with_l2(&bar_snaps, false, false)
            .with_l2_intrabar(&paths, true);
        input = input.with_l2_intrabar(&paths, true);
        let out = run_bar_engine(&ts, vec![input], &cfg).unwrap();
        assert_eq!(out.trades.len(), 1);
        assert_eq!(out.trades[0].exit_reason, ExitReason::Stop);
        assert!((out.trades[0].exit_price - 98.5).abs() < 1e-9);
    }
}
