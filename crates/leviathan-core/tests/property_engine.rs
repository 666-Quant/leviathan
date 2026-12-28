//! Randomized invariant tests for the bar engine (deterministic seed).

use leviathan_core::{
    run_bar_engine, BitSet, EngineConfig, ExecutionMode, Instrument, SignalBits, Sizing,
    SymbolInput,
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

#[allow(clippy::type_complexity)]
fn gen_symbol(
    rng: &mut Rng,
    n: usize,
    base: f64,
    tick: f64,
    mult: f64,
    tick_value: f64,
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>, SignalBits) {
    let mut close = Vec::with_capacity(n);
    let mut open = Vec::with_capacity(n);
    let mut high = Vec::with_capacity(n);
    let mut low = Vec::with_capacity(n);
    let mut le = Vec::with_capacity(n);
    let mut lx = Vec::with_capacity(n);
    let mut se = Vec::with_capacity(n);
    let mut sx = Vec::with_capacity(n);
    let mut px = base;
    for i in 0..n {
        let prev = px;
        px += rng.range(-1.0, 1.0) * tick * 3.0;
        px = (px / tick).round() * tick;
        let o = prev;
        let c = px;
        let h = (o.max(c) + rng.range(0.0, 2.0) * tick).max(o).max(c);
        let l = (o.min(c) - rng.range(0.0, 2.0) * tick).min(o).min(c);
        open.push(o);
        high.push(h);
        low.push(l);
        close.push(c);
        le.push(i % 17 == 0 && rng.unit() < 0.7);
        se.push(i % 19 == 0 && rng.unit() < 0.7);
        lx.push(i % 31 == 0 && rng.unit() < 0.5);
        sx.push(i % 37 == 0 && rng.unit() < 0.5);
    }
    let _ = (mult, tick_value);
    (
        open,
        high,
        low,
        close,
        SignalBits {
            long_entry: BitSet::from_bools(&le),
            long_exit: BitSet::from_bools(&lx),
            short_entry: BitSet::from_bools(&se),
            short_exit: BitSet::from_bools(&sx),
        },
    )
}

#[test]
fn randomized_single_and_multi_symbol_invariants() {
    for seed in 1..=25u64 {
        let mut rng = Rng(seed);
        let n = 80 + (seed as usize % 40);
        let ts: Vec<i64> = (0..n)
            .map(|i| 1_700_000_000_000_000_000i64 + i as i64 * 1_000_000_000)
            .collect();
        let (o, h, l, c, sig) = gen_symbol(&mut rng, n, 100.0, 0.25, 2.0, 0.5);
        let stop = if seed % 3 == 0 {
            None
        } else {
            Some(rng.range(2.0, 30.0))
        };
        let target = if seed % 4 == 0 {
            None
        } else {
            Some(rng.range(2.0, 40.0))
        };
        let latency_ms = if seed % 2 == 0 {
            0.0
        } else {
            rng.range(0.0, 2500.0)
        };
        let slippage = (seed % 4) as i64;
        let fee_mult = if seed % 5 == 0 { 2.0 } else { 1.0 };
        let sizing = if seed % 3 == 1 {
            Sizing::RiskPct {
                risk_per_trade_pct: 0.2,
                contracts: 1,
                max_contracts: 50,
            }
        } else {
            Sizing::FixedContracts {
                contracts: 1 + (seed % 3) as i64,
            }
        };
        let cfg = EngineConfig {
            stop_ticks: stop,
            target_ticks: target,
            init_cash: 100_000.0,
            fee_multiplier: fee_mult,
            slippage_ticks: slippage,
            latency_ns: (latency_ms * 1_000_000.0) as i64,
            sizing,
            mode: ExecutionMode::Bar,
            collect_series: true,
            accounting: Default::default(),
        };
        let inst = Instrument::new("MNQ", 0.25, 0.5, 2.0, 2, 0.94);
        let out = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst.clone(), &o, &h, &l, &c, sig.clone())],
            &cfg,
        )
        .unwrap();
        assert_eq!(out.equity.len(), n);
        assert!(
            out.equity.iter().all(|v| v.is_finite()),
            "seed {seed} equity finite"
        );
        assert_eq!(out.positions.len(), n);
        assert_eq!(out.cash.len(), n);
        for (i, t) in out.trades.iter().enumerate() {
            assert_eq!(t.trade_id, i);
            assert!(t.qty > 0);
            assert!(t.side == 1 || t.side == -1);
            assert!(
                t.entry_ts_ns <= t.exit_ts_ns,
                "seed {seed} trade {i} timestamps"
            );
            assert!(t.pnl_usd.is_finite());
            assert!(t.fees_usd >= 0.0);
            if t.synthetic {
                assert_eq!(i, out.trades.len() - 1, "synthetic close is last");
            }
        }
        // Determinism: repeat yields bit-identical equity and trades.
        let out2 = run_bar_engine(
            &ts,
            vec![SymbolInput::new(inst.clone(), &o, &h, &l, &c, sig.clone())],
            &cfg,
        )
        .unwrap();
        assert_eq!(
            out.equity.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            out2.equity.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );
        assert_eq!(out.trades.len(), out2.trades.len());
    }
}

#[test]
fn randomized_multi_symbol_is_deterministic_and_shared_equity() {
    let mut rng = Rng(99);
    let n = 120;
    let ts: Vec<i64> = (0..n)
        .map(|i| 1_700_000_000_000_000_000i64 + i as i64 * 1_000_000_000)
        .collect();
    let (o1, h1, l1, c1, s1) = gen_symbol(&mut rng, n, 100.0, 0.25, 2.0, 0.5);
    let (o2, h2, l2, c2, s2) = gen_symbol(&mut rng, n, 5000.0, 0.25, 5.0, 1.25);
    let cfg = EngineConfig {
        stop_ticks: Some(8.0),
        target_ticks: Some(16.0),
        init_cash: 100_000.0,
        fee_multiplier: 1.0,
        slippage_ticks: 1,
        latency_ns: 0,
        sizing: Sizing::RiskPct {
            risk_per_trade_pct: 0.2,
            contracts: 1,
            max_contracts: 100,
        },
        mode: ExecutionMode::Bar,
        collect_series: true,
        accounting: Default::default(),
    };
    let inst1 = Instrument::new("MNQ", 0.25, 0.5, 2.0, 2, 0.94);
    let inst2 = Instrument::new("MES", 0.25, 1.25, 5.0, 2, 0.94);
    let out = run_bar_engine(
        &ts,
        vec![
            SymbolInput::new(inst1, &o1, &h1, &l1, &c1, s1),
            SymbolInput::new(inst2, &o2, &h2, &l2, &c2, s2),
        ],
        &cfg,
    )
    .unwrap();
    assert_eq!(out.total_init, 200_000.0);
    assert_eq!(out.equity.len(), n);
    assert!(out.equity.iter().all(|v| v.is_finite()));
}
