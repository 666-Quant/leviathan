//! Leviathan CLI: `run`, `validate`, `bench`, `inspect`, `schema`.
#![recursion_limit = "512"]

mod bench;
mod l2;
mod options_io;
mod pipeline;
mod schema;

use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "leviathan",
    version,
    about = "Leviathan — deterministic, ultra-fast, pure-Rust execution/Stage 2 backtest engine"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Run a Stage 2 backtest from a strategy spec JSON and market data.
    Run(RunArgs),
    /// Run + full validation (walk-forward/stress/MC/DSR/PBO) and Gate A/B.
    Validate(RunArgs),
    /// Benchmark the execution engine on a real Sierra `.scid` file.
    Bench(bench::BenchArgs),
    /// Inspect a `.scid`, `.depth` or `.parquet` data file.
    Inspect(InspectArgs),
    /// Stitch ordered per-contract `.scid`/`.parquet` bars into a continuous
    /// back-adjusted parquet series.
    Stitch(StitchArgs),
    /// Print JSON schema/examples for spec, output and trade formats.
    Schema(SchemaArgs),
}

#[derive(Args, Debug, Clone)]
pub struct StitchArgs {
    /// Contract bar file (ordered oldest to newest); repeat for each leg.
    #[arg(long = "leg", required = true)]
    pub legs: Vec<PathBuf>,
    /// CME trading-day roll boundary (YYYY-MM-DD), one per leg boundary.
    #[arg(long = "roll-date")]
    pub roll_dates: Vec<String>,
    /// Price adjustment: ratio | difference | none.
    #[arg(long, default_value = "ratio")]
    pub adjust: String,
    /// Next-leg roll reference price: open | close.
    #[arg(long, default_value = "open")]
    pub roll_ref: String,
    /// Output parquet path.
    #[arg(long)]
    pub out: PathBuf,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// Strategy spec JSON (strict spec_version 1).
    #[arg(long)]
    pub spec: PathBuf,
    /// Market data: `.scid` or `.parquet`; repeat for multi-symbol.
    #[arg(long, required = true, num_args = 1)]
    pub data: Vec<PathBuf>,
    /// Output directory (result.json, equity.parquet, trades.parquet, log.txt).
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Optional real `.depth` file for L2 mode/features.
    #[arg(long)]
    pub depth: Option<PathBuf>,
    /// Optional options JSON for options-mode settlement/backtest.
    #[arg(long)]
    pub options: Option<PathBuf>,
    /// Optional real option chain file (CSV/JSON/JSONL) with quotes/contracts.
    #[arg(long)]
    pub options_chain: Option<PathBuf>,
    /// Optional real option trades file (CSV/JSON/JSONL) to net positions.
    #[arg(long)]
    pub options_trades: Option<PathBuf>,
    /// Optional JSON matrix for PBO/CSCV: {"returns": [[...], ...]}.
    #[arg(long)]
    pub pbo_matrix: Option<PathBuf>,
    /// L2 price multiplier from real instrument metadata (default 1.0).
    #[arg(long, default_value_t = 1.0)]
    pub price_multiplier: f64,
    /// Opt into L2 queue-position modeling.
    #[arg(long)]
    pub queue_position: bool,
    /// Opt into L2 liquidity-consumption modeling.
    #[arg(long)]
    pub liquidity_consumption: bool,
    /// Disable the disposable L1 bar cache (`LEVIATHAN_NO_CACHE=1` also disables).
    #[arg(long)]
    pub no_cache: bool,
    /// Worker threads for independent validation folds (single run stays deterministic).
    #[arg(long, default_value_t = 1)]
    pub threads: usize,
    /// Stop after the first failed gate check.
    #[arg(long)]
    pub fail_fast: bool,
    /// Suppress progress output on stdout.
    #[arg(long)]
    pub quiet: bool,
    /// Emit progress/log lines as JSON objects.
    #[arg(long)]
    pub json_log: bool,
    /// Parse and validate inputs without running the simulation.
    #[arg(long)]
    pub dry_run: bool,
    /// Slice start row (overrides spec.backtest.start when set).
    #[arg(long)]
    pub start: Option<usize>,
    /// Slice bar count limit (overrides spec.backtest.end when set).
    #[arg(long)]
    pub limit: Option<usize>,
}

#[derive(Args, Debug, Clone)]
pub struct InspectArgs {
    #[arg(long)]
    pub data: PathBuf,
    #[arg(long, default_value_t = 5)]
    pub records: usize,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct SchemaArgs {
    #[arg(long, default_value = "spec")]
    pub kind: String,
}

fn main() {
    let cli = Cli::parse();
    let code = match cli.command {
        Commands::Run(args) => pipeline::run_command(&args, false),
        Commands::Validate(args) => pipeline::run_command(&args, true),
        Commands::Bench(args) => bench::bench_command(&args),
        Commands::Inspect(args) => inspect_command(&args),
        Commands::Stitch(args) => pipeline::stitch_command(&args),
        Commands::Schema(args) => schema::schema_command(&args.kind),
    };
    std::process::exit(code);
}

fn inspect_command(args: &InspectArgs) -> i32 {
    match pipeline::inspect(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("leviathan inspect error: {e}");
            3
        }
    }
}
