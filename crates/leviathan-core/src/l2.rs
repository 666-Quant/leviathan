//! L2 order-book replay, depth features and simple depth-VWAP execution.
//!
//! No synthetic depth is ever created. Callers must feed real Sierra `.depth`
//! records; an empty/invalid stream fails closed in the data layer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

const PRICE_KEY_SCALE: f64 = 1_000_000.0;

#[inline]
fn price_key(price: f64) -> i64 {
    (price * PRICE_KEY_SCALE).round() as i64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepthCommand {
    Noop,
    Clear,
    AddBid,
    AddAsk,
    ModifyBid,
    ModifyAsk,
    DeleteBid,
    DeleteAsk,
}

impl DepthCommand {
    pub fn from_u8(v: u8) -> Result<Self, String> {
        match v {
            0 => Ok(DepthCommand::Noop),
            1 => Ok(DepthCommand::Clear),
            2 => Ok(DepthCommand::AddBid),
            3 => Ok(DepthCommand::AddAsk),
            4 => Ok(DepthCommand::ModifyBid),
            5 => Ok(DepthCommand::ModifyAsk),
            6 => Ok(DepthCommand::DeleteBid),
            7 => Ok(DepthCommand::DeleteAsk),
            other => Err(format!("unknown depth command {other}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthEvent {
    pub ts_ns: i64,
    pub command: u8,
    pub flags: u8,
    pub num_orders: u16,
    pub price: f64,
    pub quantity: u32,
}

impl DepthEvent {
    /// Decode a 24-byte Sierra depth record; `ts_ns` is supplied by the caller
    /// after epoch conversion.
    pub fn decode(ts_ns: i64, bytes: &[u8; 24]) -> Self {
        Self {
            ts_ns,
            command: bytes[8],
            flags: bytes[9],
            num_orders: u16::from_le_bytes([bytes[10], bytes[11]]),
            price: f32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as f64,
            quantity: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BookLevel {
    pub price: f64,
    pub qty: u32,
    pub num_orders: u32,
}

#[derive(Clone, Debug, Default)]
pub struct L2Book {
    bids: BTreeMap<i64, (f64, u32, u32)>,
    asks: BTreeMap<i64, (f64, u32, u32)>,
    pub last_ts_ns: i64,
    pub applied_events: u64,
}

impl L2Book {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.bids.clear();
        self.asks.clear();
    }

    /// Apply one scaled depth event. `price_multiplier` converts raw Sierra
    /// prices into instrument prices (must come from real metadata/config).
    pub fn apply_scaled(
        &mut self,
        event: &DepthEvent,
        price_multiplier: f64,
    ) -> Result<(), String> {
        if !price_multiplier.is_finite() || price_multiplier <= 0.0 {
            return Err("depth: invalid price_multiplier".into());
        }
        let cmd = DepthCommand::from_u8(event.command)?;
        let price = event.price * price_multiplier;
        if cmd != DepthCommand::Clear
            && cmd != DepthCommand::Noop
            && (!price.is_finite() || price <= 0.0)
        {
            return Err(format!(
                "depth: invalid price {} at ts {}",
                event.price, event.ts_ns
            ));
        }
        if event.ts_ns < self.last_ts_ns && self.last_ts_ns != 0 {
            return Err("depth: non-monotonic timestamp".into());
        }
        self.last_ts_ns = event.ts_ns;
        self.applied_events += 1;
        match cmd {
            DepthCommand::Noop => {}
            DepthCommand::Clear => self.clear(),
            DepthCommand::AddBid => {
                self.bids.insert(
                    price_key(price),
                    (price, event.quantity, event.num_orders as u32),
                );
            }
            DepthCommand::AddAsk => {
                self.asks.insert(
                    price_key(price),
                    (price, event.quantity, event.num_orders as u32),
                );
            }
            DepthCommand::ModifyBid => {
                if let Some(level) = self.bids.get_mut(&price_key(price)) {
                    level.1 = event.quantity;
                    level.2 = event.num_orders as u32;
                }
            }
            DepthCommand::ModifyAsk => {
                if let Some(level) = self.asks.get_mut(&price_key(price)) {
                    level.1 = event.quantity;
                    level.2 = event.num_orders as u32;
                }
            }
            DepthCommand::DeleteBid => {
                self.bids.remove(&price_key(price));
            }
            DepthCommand::DeleteAsk => {
                self.asks.remove(&price_key(price));
            }
        }
        Ok(())
    }

    pub fn best_bid(&self) -> Option<BookLevel> {
        self.bids
            .iter()
            .next_back()
            .map(|(_, (price, qty, orders))| BookLevel {
                price: *price,
                qty: *qty,
                num_orders: *orders,
            })
    }

    pub fn best_ask(&self) -> Option<BookLevel> {
        self.asks
            .iter()
            .next()
            .map(|(_, (price, qty, orders))| BookLevel {
                price: *price,
                qty: *qty,
                num_orders: *orders,
            })
    }

    pub fn mid(&self) -> Option<f64> {
        match (self.best_bid(), self.best_ask()) {
            (Some(b), Some(a)) => Some((b.price + a.price) / 2.0),
            _ => None,
        }
    }

    pub fn best_bid_ask(&self) -> Option<(f64, f64)> {
        match (self.best_bid(), self.best_ask()) {
            (Some(b), Some(a)) => Some((b.price, a.price)),
            _ => None,
        }
    }

    pub fn bid_levels(&self, n: usize) -> Vec<BookLevel> {
        self.bids
            .iter()
            .rev()
            .take(n)
            .map(|(_, (price, qty, orders))| BookLevel {
                price: *price,
                qty: *qty,
                num_orders: *orders,
            })
            .collect()
    }

    pub fn ask_levels(&self, n: usize) -> Vec<BookLevel> {
        self.asks
            .iter()
            .take(n)
            .map(|(_, (price, qty, orders))| BookLevel {
                price: *price,
                qty: *qty,
                num_orders: *orders,
            })
            .collect()
    }

    pub fn imbalance(&self, n: usize) -> Option<f64> {
        let b: u64 = self.bid_levels(n).iter().map(|l| l.qty as u64).sum();
        let a: u64 = self.ask_levels(n).iter().map(|l| l.qty as u64).sum();
        if b + a == 0 {
            return None;
        }
        Some((b as f64 - a as f64) / (b as f64 + a as f64))
    }

    pub fn microprice(&self) -> Option<f64> {
        let b = self.best_bid()?;
        let a = self.best_ask()?;
        let denom = b.qty as f64 + a.qty as f64;
        if denom <= 0.0 {
            return Some((b.price + a.price) / 2.0);
        }
        Some((b.price * a.qty as f64 + a.price * b.qty as f64) / denom)
    }

    /// Depth-VWAP execution for `qty` contracts on the given side
    /// (`side > 0` buys lifting asks, `side < 0` sells hitting bids).
    /// Returns `(vwap, filled_qty, worst_price)`; unfilled remainder past the
    /// available book is reported in `filled_qty < qty` (no synthetic levels).
    pub fn depth_vwap(&self, side: i32, qty: f64) -> Option<(f64, f64, f64)> {
        if qty <= 0.0 || !qty.is_finite() {
            return None;
        }
        let levels: Vec<BookLevel> = if side > 0 {
            self.ask_levels(usize::MAX)
        } else {
            self.bid_levels(usize::MAX)
        };
        let mut remaining = qty;
        let mut notional = 0.0;
        let mut filled = 0.0;
        let mut worst = 0.0;
        for lvl in levels {
            if remaining <= 0.0 {
                break;
            }
            let take = remaining.min(lvl.qty as f64);
            notional += take * lvl.price;
            filled += take;
            remaining -= take;
            worst = lvl.price;
        }
        if filled <= 0.0 {
            return None;
        }
        Some((notional / filled, filled, worst))
    }
}

/// Maximum programmable depth level count per bar snapshot.
pub const L2_SNAPSHOT_LEVELS: usize = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct L2Level {
    pub price: f64,
    pub qty: f64,
}

/// Per-bar top-N book snapshot used by the execution engine for depth-VWAP
/// market fills and (optional) snapshot-level liquidity gating. Only real
/// replayed book levels are stored; empty levels have qty=0.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct L2BarSnapshot {
    pub ts_ns: i64,
    pub bids: [L2Level; L2_SNAPSHOT_LEVELS],
    pub asks: [L2Level; L2_SNAPSHOT_LEVELS],
    pub bid_len: u8,
    pub ask_len: u8,
}

impl Default for L2BarSnapshot {
    fn default() -> Self {
        Self {
            ts_ns: 0,
            bids: [L2Level::default(); L2_SNAPSHOT_LEVELS],
            asks: [L2Level::default(); L2_SNAPSHOT_LEVELS],
            bid_len: 0,
            ask_len: 0,
        }
    }
}

impl L2BarSnapshot {
    pub fn from_book(book: &L2Book, ts_ns: i64) -> Self {
        let mut snap = Self {
            ts_ns,
            ..Default::default()
        };
        let bids = book.bid_levels(L2_SNAPSHOT_LEVELS);
        let asks = book.ask_levels(L2_SNAPSHOT_LEVELS);
        snap.bid_len = bids.len().min(L2_SNAPSHOT_LEVELS) as u8;
        snap.ask_len = asks.len().min(L2_SNAPSHOT_LEVELS) as u8;
        for (i, l) in bids.iter().take(L2_SNAPSHOT_LEVELS).enumerate() {
            snap.bids[i] = L2Level {
                price: l.price,
                qty: l.qty as f64,
            };
        }
        for (i, l) in asks.iter().take(L2_SNAPSHOT_LEVELS).enumerate() {
            snap.asks[i] = L2Level {
                price: l.price,
                qty: l.qty as f64,
            };
        }
        snap
    }

    pub fn best_bid(&self) -> Option<f64> {
        self.bids[..self.bid_len as usize]
            .iter()
            .find(|l| l.qty > 0.0 && l.price > 0.0)
            .map(|l| l.price)
    }

    pub fn best_ask(&self) -> Option<f64> {
        self.asks[..self.ask_len as usize]
            .iter()
            .find(|l| l.qty > 0.0 && l.price > 0.0)
            .map(|l| l.price)
    }

    pub fn best_bid_ask(&self) -> Option<(f64, f64)> {
        Some((self.best_bid()?, self.best_ask()?))
    }

    /// Depth-VWAP against the stored real levels (side > 0 buys asks, side < 0
    /// sells bids). Returns `(vwap, filled_qty, worst_price)`. Unfilled remainder
    /// is reported via `filled_qty < qty`; no synthetic liquidity is added.
    pub fn depth_vwap(&self, side: i32, qty: f64) -> Option<(f64, f64, f64)> {
        if qty <= 0.0 || !qty.is_finite() {
            return None;
        }
        let levels: &[L2Level] = if side > 0 {
            &self.asks[..self.ask_len as usize]
        } else {
            &self.bids[..self.bid_len as usize]
        };
        let mut remaining = qty;
        let mut notional = 0.0;
        let mut filled = 0.0;
        let mut worst = 0.0;
        for l in levels {
            if remaining <= 0.0 {
                break;
            }
            if l.qty <= 0.0 {
                continue;
            }
            let take = remaining.min(l.qty);
            notional += take * l.price;
            filled += take;
            remaining -= take;
            worst = l.price;
        }
        if filled <= 0.0 {
            return None;
        }
        Some((notional / filled, filled, worst))
    }

    /// Snapshot-level liquidity check for a limit/target exit: the exit side
    /// must show at least `qty` at `price` or better (sell -> bids >= price,
    /// buy -> asks <= price). Used when queue-position gating is enabled.
    pub fn has_liquidity_at(&self, side: i32, price: f64, qty: f64) -> bool {
        let mut avail = 0.0;
        if side > 0 {
            for l in &self.asks[..self.ask_len as usize] {
                if l.price <= price + 1e-9 {
                    avail += l.qty;
                }
            }
        } else {
            for l in &self.bids[..self.bid_len as usize] {
                if l.price >= price - 1e-9 {
                    avail += l.qty;
                }
            }
        }
        avail + 1e-9 >= qty
    }
}

/// Streaming L2 feature state (top-of-book, spread, imbalance, OFI, microprice).
#[derive(Clone, Debug, Default)]
pub struct L2FeatureState {
    pub book: L2Book,
    pub prev_bid: Option<BookLevel>,
    pub prev_ask: Option<BookLevel>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct L2Features {
    pub ts_ns: i64,
    pub bid: f64,
    pub ask: f64,
    pub mid: f64,
    pub microprice: f64,
    pub spread: f64,
    pub spread_ticks: f64,
    pub obi: f64,
    pub depth_imbalance: f64,
    pub ofi: f64,
    pub bid_qty: f64,
    pub ask_qty: f64,
}

impl L2FeatureState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(
        &mut self,
        event: &DepthEvent,
        price_multiplier: f64,
        tick_size: f64,
        depth_levels: usize,
    ) -> Result<Option<L2Features>, String> {
        self.book.apply_scaled(event, price_multiplier)?;
        let Some((bid, ask)) = self.book.best_bid_ask() else {
            return Ok(None);
        };
        let bb = self.book.best_bid().unwrap();
        let ba = self.book.best_ask().unwrap();
        let mid = (bid + ask) / 2.0;
        let microprice = self.book.microprice().unwrap_or(mid);
        let obi = self.book.imbalance(depth_levels).unwrap_or(0.0);
        let mut ofi = 0.0;
        if let (Some(pb), Some(pa)) = (self.prev_bid, self.prev_ask) {
            let bid_flow = if bid > pb.price {
                bb.qty as f64
            } else if bid < pb.price {
                -(pb.qty as f64)
            } else {
                bb.qty as f64 - pb.qty as f64
            };
            let ask_flow = if ask < pa.price {
                ba.qty as f64
            } else if ask > pa.price {
                -(pa.qty as f64)
            } else {
                ba.qty as f64 - pa.qty as f64
            };
            ofi = bid_flow - ask_flow;
        }
        self.prev_bid = Some(bb);
        self.prev_ask = Some(ba);
        Ok(Some(L2Features {
            ts_ns: event.ts_ns,
            bid,
            ask,
            mid,
            microprice,
            spread: ask - bid,
            spread_ticks: if tick_size > 0.0 {
                (ask - bid) / tick_size
            } else {
                0.0
            },
            obi,
            depth_imbalance: obi,
            ofi,
            bid_qty: bb.qty as f64,
            ask_qty: ba.qty as f64,
        }))
    }
}

/// Explicit L2 execution knobs. Queue position / liquidity consumption are
/// opt-in and default to off (book-only immediate fills).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct L2ExecutionConfig {
    pub price_multiplier: f64,
    pub tick_size: f64,
    pub top_n: usize,
    pub queue_position: bool,
    pub liquidity_consumption: bool,
}

impl Default for L2ExecutionConfig {
    fn default() -> Self {
        Self {
            price_multiplier: 1.0,
            tick_size: 0.25,
            top_n: 10,
            queue_position: false,
            liquidity_consumption: false,
        }
    }
}

/// Execute a market order against the current L2 book (fail-closed when empty).
pub fn execute_market_order(book: &L2Book, side: i32, qty: f64) -> Result<(f64, f64, f64), String> {
    book.depth_vwap(side, qty)
        .ok_or_else(|| "L2 execution: no liquidity on book side".to_string())
}

/// Execute a limit order against the current book: fills if the limit is
/// marketable at the BBO, otherwise returns `None` (resting order not modelled
/// without an explicit queue model).
pub fn execute_marketable_limit(
    book: &L2Book,
    side: i32,
    qty: f64,
    limit_price: f64,
) -> Result<Option<(f64, f64)>, String> {
    let Some((bid, ask)) = book.best_bid_ask() else {
        return Ok(None);
    };
    if side > 0 && limit_price >= ask {
        let (vwap, filled, _) = execute_market_order(book, side, qty)?;
        return Ok(Some((vwap, filled)));
    }
    if side < 0 && limit_price <= bid {
        let (vwap, filled, _) = execute_market_order(book, side, qty)?;
        return Ok(Some((vwap, filled)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(ts: i64, cmd: u8, price: f64, qty: u32) -> DepthEvent {
        DepthEvent {
            ts_ns: ts,
            command: cmd,
            flags: 0,
            num_orders: 1,
            price,
            quantity: qty,
        }
    }

    #[test]
    fn book_replay_and_vwap() {
        let mut book = L2Book::new();
        for e in [
            ev(1, 2, 100.0, 10),
            ev(2, 2, 99.75, 20),
            ev(3, 3, 100.25, 5),
            ev(4, 3, 100.5, 15),
        ] {
            book.apply_scaled(&e, 1.0).unwrap();
        }
        assert_eq!(book.best_bid().unwrap().price, 100.0);
        assert_eq!(book.best_ask().unwrap().price, 100.25);
        assert_eq!(book.mid(), Some(100.125));
        let (vwap, filled, worst) = book.depth_vwap(1, 10.0).unwrap();
        assert_eq!(filled, 10.0);
        assert_eq!(worst, 100.5);
        assert!((vwap - (5.0 * 100.25 + 5.0 * 100.5) / 10.0).abs() < 1e-12);
        // delete / modify
        book.apply_scaled(&ev(5, 6, 100.0, 0), 1.0).unwrap();
        assert_eq!(book.best_bid().unwrap().price, 99.75);
        book.apply_scaled(&ev(6, 4, 99.75, 3), 1.0).unwrap();
        assert_eq!(book.best_bid().unwrap().qty, 3);
        book.apply_scaled(&ev(7, 1, 0.0, 0), 1.0).unwrap();
        assert!(book.mid().is_none());
        assert!(book.apply_scaled(&ev(8, 9, 100.0, 1), 1.0).is_err());
    }

    #[test]
    fn bar_snapshot_depth_vwap_and_liquidity_gate() {
        let mut book = L2Book::new();
        for e in [
            ev(1, 2, 100.0, 4),
            ev(2, 2, 99.75, 10),
            ev(3, 3, 100.25, 3),
            ev(4, 3, 100.5, 10),
        ] {
            book.apply_scaled(&e, 1.0).unwrap();
        }
        let snap = L2BarSnapshot::from_book(&book, 5);
        assert_eq!(snap.bid_len, 2);
        assert_eq!(snap.ask_len, 2);
        let (vwap, filled, worst) = snap.depth_vwap(1, 5.0).unwrap();
        assert_eq!(filled, 5.0);
        assert_eq!(worst, 100.5);
        assert!((vwap - (3.0 * 100.25 + 2.0 * 100.5) / 5.0).abs() < 1e-12);
        // only 3 offered at 100.25; a 5-lot cannot fully fill
        let (_, filled2, _) = snap.depth_vwap(1, 5.0).unwrap();
        assert_eq!(filled2, 5.0);
        let (_, small, _) = snap.depth_vwap(1, 2.0).unwrap();
        assert_eq!(small, 2.0);
        assert!(snap.has_liquidity_at(-1, 100.0, 4.0));
        assert!(!snap.has_liquidity_at(-1, 100.0, 5.0));
        assert!(snap.has_liquidity_at(1, 100.5, 13.0));
        assert!(!snap.has_liquidity_at(1, 100.5, 14.0));
        // reuse L2 execution helper
        let (_, _, w) = execute_market_order(&book, -1, 6.0).unwrap();
        assert_eq!(w, 99.75);
    }

    #[test]
    fn features_track_ofi_and_imbalance() {
        let mut st = L2FeatureState::new();
        st.apply(&ev(1, 2, 100.0, 10), 1.0, 0.25, 5).unwrap();
        let f = st
            .apply(&ev(2, 3, 100.25, 10), 1.0, 0.25, 5)
            .unwrap()
            .unwrap();
        assert_eq!(f.spread_ticks, 1.0);
        assert_eq!(f.obi, 0.0);
        let f2 = st
            .apply(&ev(3, 2, 100.0, 30), 1.0, 0.25, 5)
            .unwrap()
            .unwrap();
        assert!(f2.obi > 0.0);
        assert!(f2.ofi > 0.0);
    }
}
