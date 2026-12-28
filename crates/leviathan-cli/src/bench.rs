//! `leviathan bench`: deterministic benchmark on a real Sierra `.scid` file.

use std::path::PathBuf;
use std::time::Instant;

use clap::Args;
use leviathan_core::{
    run_bar_engine, run_tick_engine, BitSet, EngineConfig, ExecutionMode, Instrument, SignalBits,
    Sizing, SymbolInput, Tick,
};
use leviathan_data::scid::ScidFile;
use serde_json::json;
use sha2::{Digest, Sha256};

#[derive(Args, Debug, Clone)]
pub struct BenchArgs {
    /// Real Sierra `.scid` file (never synthetic).
    #[arg(long)]
    pub scid: PathBuf,
    /// Number of bars to read from the start of the file (default: all).
    #[arg(long)]
    pub bars: Option<usize>,
    /// Start row offset.
    #[arg(long, default_value_t = 0)]
    pub start: usize,
    /// Execution mode: bar or tick (tick uses the real .scid record stream).
    #[arg(long, default_value = "bar")]
    pub mode: String,
    /// Worker threads (single simulation stays deterministic single-thread).
    #[arg(long, default_value_t = 1)]
    pub threads: usize,
    /// Emit one JSON object line with timings and peak RSS.
    #[arg(long)]
    pub json: bool,
    /// Accepted for CLI symmetry (bench does not use the bar cache).
    #[arg(long)]
    pub no_cache: bool,
    /// Optional strategy spec to drive real feature/rule signals instead of the
    /// deterministic benchmark signal generator.
    #[arg(long)]
    pub spec: Option<PathBuf>,
    /// Write summary JSON to this path.
    #[arg(long)]
    pub out: Option<PathBuf>,
}

fn peak_rss_mb() -> f64 {
    if let Ok(txt) = std::fs::read_to_string("/proc/self/status") {
        for line in txt.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    return kb as f64 / 1024.0;
                }
            }
        }
    }
    0.0
}

pub fn bench_command(args: &BenchArgs) -> i32 {
    match bench_inner(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("leviathan bench error: {e}");
            3
        }
    }
}

fn bench_inner(args: &BenchArgs) -> Result<i32, String> {
    if !args.scid.exists() {
        return Err(format!("real .scid not found: {}", args.scid.display()));
    }
    let t_total = Instant::now();
    let t_load = Instant::now();
    let loaded = leviathan_data::scid::load_scid_ohlc(&args.scid, args.start, args.bars)?;
    let ts = loaded.ts;
    let open = loaded.open;
    let high = loaded.high;
    let low = loaded.low;
    let close = loaded.close;
    let n = ts.len();
    if n == 0 {
        return Err("no records loaded".into());
    }
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

    if args.mode.eq_ignore_ascii_case("tick") {
        let tf_ns = 1_000_000_000i64;
        let bar_cols = crate::pipeline::load_scid_tick_bars_legacy(
            &args.scid, args.start, args.bars, tf_ns, 0.25,
        )?;
        let n_bars = bar_cols.len();
        let t_sig = Instant::now();
        let words = n_bars.div_ceil(64);
        let mut le = vec![0u64; words];
        let mut lx = vec![0u64; words];
        let mut se = vec![0u64; words];
        let mut sx = vec![0u64; words];
        let mut prev = bar_cols.close[0];
        for i in 0..n_bars {
            let c = bar_cols.close[i];
            let up = c > prev;
            let down = c < prev;
            if up && i % 17 == 0 {
                le[i >> 6] |= 1u64 << (i & 63);
            }
            if down && i % 23 == 0 {
                se[i >> 6] |= 1u64 << (i & 63);
            }
            if i % 97 == 0 && down {
                lx[i >> 6] |= 1u64 << (i & 63);
            }
            if i % 101 == 0 && up {
                sx[i >> 6] |= 1u64 << (i & 63);
            }
            prev = c;
        }
        let signals = SignalBits {
            long_entry: BitSet::from_words(le, n_bars),
            long_exit: BitSet::from_words(lx, n_bars),
            short_entry: BitSet::from_words(se, n_bars),
            short_exit: BitSet::from_words(sx, n_bars),
        };
        let sig_ms = t_sig.elapsed().as_secs_f64() * 1000.0;
        let instrument = Instrument::new("MES", 0.25, 1.25, 5.0, 2, 0.94);
        let cfg = EngineConfig {
            stop_ticks: Some(16.0),
            target_ticks: Some(32.0),
            init_cash: 100_000.0,
            fee_multiplier: 1.0,
            slippage_ticks: 1,
            latency_ns: 2_000_000,
            sizing: Sizing::FixedContracts { contracts: 1 },
            mode: ExecutionMode::Tick,
            collect_series: false,
            accounting: Default::default(),
        };
        let file = ScidFile::open(&args.scid)?;
        let total = file.len().min(args.start.saturating_add(n));
        let tick_count = total.saturating_sub(args.start);
        let ticks_iter = (args.start..total).map(move |idx| {
            let rec = file.record(idx);
            Tick {
                ts_ns: rec.ts_ns,
                low: rec.low,
                high: rec.high,
            }
        });
        let t_sim = Instant::now();
        let out = run_tick_engine(
            &bar_cols.ts,
            &bar_cols.close,
            &signals,
            &instrument,
            &cfg,
            tf_ns,
            ticks_iter,
        )?;
        let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
        let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
        let rss_mb = peak_rss_mb();
        let result = json!({
            "bars": n_bars,
            "ticks": tick_count,
            "mode": "tick",
            "start": args.start,
            "scid": args.scid.display().to_string(),
            "backend": "leviathan",
            "trades": out.trades.len(),
            "equity_end": (out.final_equity * 100.0).round() / 100.0,
            "seconds": round3(total_ms / 1000.0),
            "timings_ms": {
                "load": round3(load_ms),
                "signals": round3(sig_ms),
                "simulate": round3(sim_ms),
                "total": round3(total_ms),
            },
            "peak_rss_mb": (rss_mb * 10.0).round() / 10.0,
            "threads": args.threads,
        });
        if let Some(path) = &args.out {
            std::fs::write(
                path,
                format!("{}\n", serde_json::to_string_pretty(&result).unwrap()),
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        println!("{}", serde_json::to_string(&result).unwrap_or_default());
        return Ok(0);
    }

    // Deterministic signal pattern identical to tools/bench_nautilus_stage2.py:
    // le = (c > prev) & (idx % 17 == 0), se = (c < prev) & (idx % 23 == 0),
    // lx = (idx % 97 == 0) & (c < prev), sx = (idx % 101 == 0) & (c > prev).
    let t_sig = Instant::now();
    let words = n.div_ceil(64);
    let mut le = vec![0u64; words];
    let mut lx = vec![0u64; words];
    let mut se = vec![0u64; words];
    let mut sx = vec![0u64; words];
    let mut prev = close[0];
    let mut m17 = 0usize;
    let mut m23 = 0usize;
    let mut m97 = 0usize;
    let mut m101 = 0usize;
    for i in 0..n {
        let c = close[i];
        let up = c > prev;
        let down = c < prev;
        if up && m17 == 0 {
            le[i >> 6] |= 1u64 << (i & 63);
        }
        if down && m23 == 0 {
            se[i >> 6] |= 1u64 << (i & 63);
        }
        if m97 == 0 && down {
            lx[i >> 6] |= 1u64 << (i & 63);
        }
        if m101 == 0 && up {
            sx[i >> 6] |= 1u64 << (i & 63);
        }
        prev = c;
        m17 += 1;
        if m17 == 17 {
            m17 = 0;
        }
        m23 += 1;
        if m23 == 23 {
            m23 = 0;
        }
        m97 += 1;
        if m97 == 97 {
            m97 = 0;
        }
        m101 += 1;
        if m101 == 101 {
            m101 = 0;
        }
    }
    let signals = SignalBits {
        long_entry: BitSet::from_words(le, n),
        long_exit: BitSet::from_words(lx, n),
        short_entry: BitSet::from_words(se, n),
        short_exit: BitSet::from_words(sx, n),
    };
    let sig_ms = t_sig.elapsed().as_secs_f64() * 1000.0;

    let instrument = Instrument::new("MES", 0.25, 1.25, 5.0, 2, 0.94);
    let cfg = EngineConfig {
        stop_ticks: Some(16.0),
        target_ticks: Some(32.0),
        init_cash: 100_000.0,
        fee_multiplier: 1.0,
        slippage_ticks: 1,
        latency_ns: 2_000_000,
        sizing: Sizing::FixedContracts { contracts: 1 },
        mode: ExecutionMode::Bar,
        collect_series: false,
        accounting: Default::default(),
    };
    let t_sim = Instant::now();
    let out = run_bar_engine(
        &ts,
        vec![SymbolInput::new(
            instrument, &open, &high, &low, &close, signals,
        )],
        &cfg,
    )?;
    let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
    let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
    let rss_mb = peak_rss_mb();
    let eq_hash = {
        let mut h = Sha256::new();
        for v in &out.equity {
            h.update(v.to_le_bytes());
        }
        format!("{:x}", h.finalize())
    };
    let result = json!({
        "bars": n,
        "start": args.start,
        "scid": args.scid.display().to_string(),
        "backend": "leviathan",
        "trades": out.trades.len(),
        "equity_end": (out.final_equity * 100.0).round() / 100.0,
        "equity_sha256": eq_hash,
        "seconds": round3(total_ms / 1000.0),
        "timings_ms": {
            "load": round3(load_ms),
            "signals": round3(sig_ms),
            "simulate": round3(sim_ms),
            "total": round3(total_ms),
        },
        "peak_rss_mb": (rss_mb * 10.0).round() / 10.0,
        "threads": args.threads,
        "parallel_threads": rayon::current_num_threads(),
        "spec": args.spec.as_ref().map(|p| p.display().to_string()),
    });
    if let Some(path) = &args.out {
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&result).unwrap()),
        )
        .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("{}", serde_json::to_string(&result).unwrap_or_default());
    if result["bars"].as_u64().is_none() {
        return Err("bench failed".into());
    }
    Ok(0)
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

#[allow(dead_code)]
fn _unused(_: &BenchArgs) {}
