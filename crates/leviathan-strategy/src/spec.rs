//! Strict Strategy Spec v1 parser and instrument/risk resolution.

use std::collections::BTreeMap;

use leviathan_core::{Instrument, Sizing};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn default_spec_version() -> u32 {
    1
}
fn default_one() -> f64 {
    1.0
}
fn default_one_i64() -> i64 {
    1
}
fn default_end() -> Option<usize> {
    None
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstrumentSpec {
    pub tick_size: f64,
    pub tick_value: f64,
    pub multiplier: f64,
    pub price_precision: i32,
    #[serde(default)]
    pub fee_per_side_usd: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum FeatureSpec {
    Name(String),
    Params {
        name: String,
        #[serde(default)]
        params: BTreeMap<String, Value>,
    },
}

impl FeatureSpec {
    pub fn name(&self) -> &str {
        match self {
            FeatureSpec::Name(s) => s,
            FeatureSpec::Params { name, .. } => name,
        }
    }
    pub fn params(&self) -> BTreeMap<String, Value> {
        match self {
            FeatureSpec::Name(_) => BTreeMap::new(),
            FeatureSpec::Params { params, .. } => params.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RulesSpec {
    #[serde(default)]
    pub long_entry: Option<String>,
    #[serde(default)]
    pub short_entry: Option<String>,
    #[serde(default)]
    pub long_exit: Option<String>,
    #[serde(default)]
    pub short_exit: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CostsSpec {
    #[serde(default = "default_fee")]
    pub fee_per_side_usd: f64,
    #[serde(default = "default_slippage")]
    pub slippage_ticks: i64,
}

fn default_fee() -> f64 {
    0.94
}
fn default_slippage() -> i64 {
    1
}

impl Default for CostsSpec {
    fn default() -> Self {
        Self {
            fee_per_side_usd: default_fee(),
            slippage_ticks: default_slippage(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SizingSpec {
    #[serde(default = "default_sizing_mode")]
    pub mode: String,
    #[serde(default = "default_one")]
    pub value: f64,
    #[serde(default = "default_one_i64")]
    pub contracts: i64,
    #[serde(default = "default_max_contracts")]
    pub max_contracts: i64,
}

fn default_sizing_mode() -> String {
    "fixed_contracts".into()
}
fn default_max_contracts() -> i64 {
    100
}

impl Default for SizingSpec {
    fn default() -> Self {
        Self {
            mode: default_sizing_mode(),
            value: 1.0,
            contracts: 1,
            max_contracts: default_max_contracts(),
        }
    }
}

impl SizingSpec {
    pub fn to_core(&self) -> Result<Sizing, String> {
        match self.mode.as_str() {
            "fixed_contracts" => {
                if self.contracts < 1 {
                    return Err("risk.sizing.contracts must be >= 1".into());
                }
                Ok(Sizing::FixedContracts {
                    contracts: self.contracts,
                })
            }
            "risk_pct" => {
                if !self.value.is_finite() || self.value <= 0.0 || self.value > 100.0 {
                    return Err("risk.sizing.value must be in (0, 100] for risk_pct".into());
                }
                if self.max_contracts < 1 {
                    return Err("risk.sizing.max_contracts must be >= 1".into());
                }
                Ok(Sizing::RiskPct {
                    risk_per_trade_pct: self.value,
                    contracts: self.contracts.max(1),
                    max_contracts: self.max_contracts,
                })
            }
            other => Err(format!(
                "unknown sizing mode {other:?} (expected fixed_contracts|risk_pct)"
            )),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RiskSpec {
    #[serde(default)]
    pub stop_ticks: Option<Value>,
    #[serde(default)]
    pub target_ticks: Option<Value>,
    #[serde(default)]
    pub rr: Option<Value>,
    #[serde(default)]
    pub sizing: SizingSpec,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionSpec {
    #[serde(default = "default_exec_mode")]
    pub mode: String,
    #[serde(default)]
    pub latency_ms: f64,
    #[serde(default)]
    pub tick_execution: bool,
    /// In L2 mode, evaluate delivered brackets on chronological intrabar depth
    /// snapshots (depth-VWAP stop fills) instead of bar OHLC high-first;
    /// bars without intrabar snapshots fall back to OHLC high-first.
    #[serde(default)]
    pub intrabar_l2_replay: bool,
}

fn default_exec_mode() -> String {
    "bar".into()
}

impl Default for ExecutionSpec {
    fn default() -> Self {
        Self {
            mode: default_exec_mode(),
            latency_ms: 0.0,
            tick_execution: false,
            intrabar_l2_replay: false,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountingSpec {
    #[serde(default)]
    pub financing_annual_rate: f64,
    #[serde(default)]
    pub short_borrow_rate: f64,
    #[serde(default)]
    pub initial_margin_pct: Option<f64>,
    #[serde(default)]
    pub maintenance_margin_pct: Option<f64>,
}

impl AccountingSpec {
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
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BacktestSpec {
    #[serde(default = "default_init_cash")]
    pub init_cash: f64,
    #[serde(default)]
    pub start: usize,
    #[serde(default = "default_end")]
    pub end: Option<usize>,
    #[serde(default)]
    pub full_sample: bool,
    #[serde(default)]
    pub oos_fraction: Option<f64>,
}

fn default_init_cash() -> f64 {
    100_000.0
}

impl Default for BacktestSpec {
    fn default() -> Self {
        Self {
            init_cash: default_init_cash(),
            start: 0,
            end: None,
            full_sample: false,
            oos_fraction: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WalkForwardSpec {
    #[serde(default = "default_wf_windows")]
    pub windows: usize,
    #[serde(default)]
    pub anchored: bool,
    #[serde(default = "default_min_train")]
    pub min_train_frac: f64,
    /// Optional parameter grid for train-fold objective selection. Each key is
    /// a spec param name and each value is a list of candidate values.
    #[serde(default)]
    pub param_grid: Option<BTreeMap<String, Vec<Value>>>,
}

fn default_wf_windows() -> usize {
    4
}
fn default_min_train() -> f64 {
    0.5
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StressSpec {
    #[serde(default = "default_stress_fee")]
    pub fee_multiplier: f64,
    #[serde(default = "default_stress_slip")]
    pub slippage_multiplier: i64,
}

fn default_stress_fee() -> f64 {
    2.0
}
fn default_stress_slip() -> i64 {
    2
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McSpec {
    #[serde(default = "default_mc_paths")]
    pub paths: usize,
    #[serde(default = "default_mc_block")]
    pub block_days: usize,
    #[serde(default = "default_mc_seed")]
    pub seed: u64,
}

fn default_mc_paths() -> usize {
    200
}
fn default_mc_block() -> usize {
    5
}
fn default_mc_seed() -> u64 {
    42
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DsrSpec {
    #[serde(default = "default_n_trials")]
    pub n_trials: usize,
    #[serde(default)]
    pub sr_variance: Option<f64>,
}

fn default_n_trials() -> usize {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PboSpec {
    #[serde(default = "default_cscv_combos")]
    pub max_combos: usize,
    #[serde(default = "default_cscv_seed")]
    pub seed: u64,
}

fn default_cscv_combos() -> usize {
    1000
}
fn default_cscv_seed() -> u64 {
    42
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateSpec {
    #[serde(default)]
    pub min_trades: Option<f64>,
    #[serde(default)]
    pub min_net_sharpe: Option<f64>,
    #[serde(default)]
    pub min_profit_factor: Option<f64>,
    #[serde(default)]
    pub max_drawdown_pct: Option<f64>,
    #[serde(default)]
    pub min_net_return_pct: Option<f64>,
    #[serde(default)]
    pub min_win_rate: Option<f64>,
    #[serde(default)]
    pub min_oos_sharpe: Option<f64>,
    #[serde(default)]
    pub min_calmar: Option<f64>,
    #[serde(default)]
    pub max_top_trade_frac: Option<f64>,
    #[serde(default)]
    pub min_dsr: Option<f64>,
    #[serde(default)]
    pub max_pbo: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationSpec {
    #[serde(default)]
    pub objective: Option<String>,
    #[serde(default)]
    pub walk_forward: Option<WalkForwardSpec>,
    #[serde(default)]
    pub stress: Option<StressSpec>,
    #[serde(default)]
    pub mc: Option<McSpec>,
    #[serde(default)]
    pub dsr: Option<DsrSpec>,
    #[serde(default)]
    pub pbo: Option<PboSpec>,
    #[serde(default)]
    pub gate_a: GateSpec,
    #[serde(default)]
    pub gate_b: GateSpec,
    #[serde(default)]
    pub oos_fraction: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StrategySpec {
    #[serde(default = "default_spec_version")]
    pub spec_version: u32,
    pub id: String,
    pub symbols: Vec<String>,
    #[serde(default = "default_timeframe")]
    pub timeframe: String,
    #[serde(default)]
    pub features: Vec<FeatureSpec>,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    pub rules: RulesSpec,
    #[serde(default)]
    pub costs: CostsSpec,
    #[serde(default)]
    pub risk: RiskSpec,
    #[serde(default)]
    pub execution: ExecutionSpec,
    #[serde(default)]
    pub backtest: BacktestSpec,
    #[serde(default)]
    pub validation: ValidationSpec,
    #[serde(default)]
    pub accounting: AccountingSpec,
    #[serde(default)]
    pub instruments: BTreeMap<String, InstrumentSpec>,
}

fn default_timeframe() -> String {
    "1s".into()
}

impl StrategySpec {
    pub fn from_json_str(text: &str) -> Result<Self, String> {
        let spec: StrategySpec =
            serde_json::from_str(text).map_err(|e| format!("invalid strategy spec JSON: {e}"))?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.spec_version != 1 {
            return Err(format!(
                "unsupported spec_version {} (expected 1)",
                self.spec_version
            ));
        }
        self.accounting.validate()?;
        if self.id.trim().is_empty() {
            return Err("spec.id must be non-empty".into());
        }
        if self.symbols.is_empty() {
            return Err("spec.symbols must contain at least one symbol".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for s in &self.symbols {
            if s.trim().is_empty() {
                return Err("spec.symbols contains an empty symbol".into());
            }
            if !seen.insert(s.clone()) {
                return Err(format!("duplicate symbol in spec.symbols: {s}"));
            }
        }
        if self
            .rules
            .long_entry
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
            && self
                .rules
                .short_entry
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            return Err("rules requires at least long_entry or short_entry".into());
        }
        parse_timeframe_ns(&self.timeframe)?;
        for (name, inst) in &self.instruments {
            if !inst.tick_size.is_finite()
                || inst.tick_size <= 0.0
                || !inst.tick_value.is_finite()
                || inst.tick_value <= 0.0
                || !inst.multiplier.is_finite()
                || inst.multiplier <= 0.0
                || !(0..=9).contains(&inst.price_precision)
            {
                return Err(format!("invalid instrument metadata for {name}"));
            }
        }
        if !self.costs.fee_per_side_usd.is_finite() || self.costs.fee_per_side_usd < 0.0 {
            return Err("costs.fee_per_side_usd must be finite and >= 0".into());
        }
        if self.costs.slippage_ticks < 0 {
            return Err("costs.slippage_ticks must be >= 0".into());
        }
        if !self.execution.latency_ms.is_finite() || self.execution.latency_ms < 0.0 {
            return Err("execution.latency_ms must be finite and >= 0".into());
        }
        match self.execution.mode.as_str() {
            "bar" | "tick" | "l2" | "options" => {}
            other => {
                return Err(format!(
                    "unknown execution.mode {other:?} (expected bar|tick|l2|options)"
                ))
            }
        }
        if !self.backtest.init_cash.is_finite() || self.backtest.init_cash <= 0.0 {
            return Err("backtest.init_cash must be finite and positive".into());
        }
        self.risk.sizing.to_core()?;
        if let Some(wf) = &self.validation.walk_forward {
            if let Some(grid) = &wf.param_grid {
                for (k, values) in grid {
                    if values.is_empty() {
                        return Err(format!("walk_forward.param_grid.{k} must be non-empty"));
                    }
                    for v in values {
                        match v {
                            Value::Number(n)
                                if n.as_f64().map(|x| x.is_finite()).unwrap_or(false) => {}
                            Value::Bool(_) | Value::String(_) => {}
                            _ => {
                                return Err(format!(
                                    "walk_forward.param_grid.{k} has invalid value"
                                ))
                            }
                        }
                    }
                }
            }
        }
        for (k, v) in &self.params {
            match v {
                Value::Number(n) => {
                    if !n.as_f64().map(|x| x.is_finite()).unwrap_or(false) {
                        return Err(format!("params.{k} is not finite"));
                    }
                }
                Value::Bool(_) => {}
                Value::String(_) => {}
                _ => {
                    return Err(format!(
                        "params.{k} must be a number, bool or string for spec v1"
                    ))
                }
            }
        }
        Ok(())
    }

    pub fn spec_hash(&self) -> String {
        let mut h = Sha256::new();
        h.update(canonical_json(self).as_bytes());
        format!("{:x}", h.finalize())
    }

    pub fn resolved_instruments(&self) -> Result<Vec<Instrument>, String> {
        resolve_instruments(self)
    }

    pub fn resolved_risk_ticks(&self) -> Result<(Option<f64>, Option<f64>), String> {
        resolve_risk_ticks(&self.risk, &self.params)
    }

    pub fn param_f64(&self, name: &str) -> Option<f64> {
        self.params.get(name).and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => s.parse::<f64>().ok(),
            _ => None,
        })
    }

    pub fn numeric_params(&self) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        for (k, v) in &self.params {
            if let Some(x) = match v {
                Value::Number(n) => n.as_f64(),
                Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                Value::String(s) => s.parse::<f64>().ok(),
                _ => None,
            } {
                out.insert(k.clone(), x);
            }
        }
        out
    }
}

/// Canonical JSON with sorted keys for hashing/fingerprinting.
pub fn canonical_json(spec: &StrategySpec) -> String {
    let value = serde_json::to_value(spec).unwrap_or(Value::Null);
    let mut out = String::new();
    write_canonical(&value, &mut out);
    out
}

fn write_canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                write_canonical(&map[*k], out);
            }
            out.push('}');
        }
        Value::Array(arr) => {
            out.push('[');
            for (i, x) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap_or_default()),
    }
}

/// Built-in CME instrument presets (tick size, tick value, multiplier,
/// precision). Fees come from `costs.fee_per_side_usd` unless overridden.
fn preset(symbol: &str) -> Option<(f64, f64, f64, i32)> {
    match symbol.to_ascii_uppercase().as_str() {
        "MES" => Some((0.25, 1.25, 5.0, 2)),
        "MNQ" => Some((0.25, 0.5, 2.0, 2)),
        "ES" => Some((0.25, 12.5, 50.0, 2)),
        "NQ" => Some((0.25, 5.0, 20.0, 2)),
        "MYM" => Some((1.0, 0.5, 0.5, 0)),
        "M2K" => Some((0.1, 0.5, 5.0, 1)),
        "RTY" => Some((0.1, 5.0, 50.0, 1)),
        "YM" => Some((1.0, 5.0, 5.0, 0)),
        "CL" => Some((0.01, 10.0, 1000.0, 2)),
        "MCL" => Some((0.01, 1.0, 100.0, 2)),
        "NG" => Some((0.001, 10.0, 10_000.0, 3)),
        "GC" => Some((0.1, 10.0, 100.0, 1)),
        "MGC" => Some((0.1, 1.0, 10.0, 1)),
        "SI" => Some((0.005, 25.0, 5000.0, 3)),
        "ZB" => Some((1.0 / 32.0, 31.25, 1000.0, 4)),
        "ZN" => Some((1.0 / 64.0, 15.625, 1000.0, 4)),
        _ => None,
    }
}

pub fn resolve_instruments(spec: &StrategySpec) -> Result<Vec<Instrument>, String> {
    let mut out = Vec::new();
    let fee_default = spec.costs.fee_per_side_usd;
    for sym in &spec.symbols {
        if let Some(meta) = spec
            .instruments
            .get(sym)
            .or_else(|| spec.instruments.get(&sym.to_ascii_uppercase()))
        {
            out.push(Instrument::new(
                sym.clone(),
                meta.tick_size,
                meta.tick_value,
                meta.multiplier,
                meta.price_precision,
                meta.fee_per_side_usd.unwrap_or(fee_default),
            ));
            continue;
        }
        if let Some((tick, tv, mult, prec)) = preset(sym) {
            out.push(Instrument::new(
                sym.clone(),
                tick,
                tv,
                mult,
                prec,
                fee_default,
            ));
            continue;
        }
        return Err(format!(
            "unknown symbol {sym:?}: add instrument metadata under spec.instruments.{sym}"
        ));
    }
    Ok(out)
}

fn resolve_number(
    value: &Value,
    params: &BTreeMap<String, Value>,
    field: &str,
) -> Result<Option<f64>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_f64()
            .filter(|x| x.is_finite())
            .map(Some)
            .ok_or_else(|| format!("risk.{field} is not finite")),
        Value::String(s) => {
            if let Some(pv) = params.get(s) {
                resolve_number(pv, params, field)
            } else {
                s.parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .map(Some)
                    .ok_or_else(|| format!("unknown risk parameter reference {s:?} (risk.{field})"))
            }
        }
        _ => Err(format!("invalid risk.{field} value")),
    }
}

pub fn resolve_risk_ticks(
    risk: &RiskSpec,
    params: &BTreeMap<String, Value>,
) -> Result<(Option<f64>, Option<f64>), String> {
    let stop = match &risk.stop_ticks {
        Some(v) => resolve_number(v, params, "stop_ticks")?,
        None => None,
    };
    let mut target = match &risk.target_ticks {
        Some(v) => resolve_number(v, params, "target_ticks")?,
        None => None,
    };
    let rr = match &risk.rr {
        Some(v) => resolve_number(v, params, "rr")?,
        None => None,
    };
    if target.is_none() {
        if let Some(rr) = rr {
            let st = stop.ok_or_else(|| "risk.rr requires risk.stop_ticks".to_string())?;
            if st <= 0.0 {
                return Err("risk.rr requires positive risk.stop_ticks".into());
            }
            if rr <= 0.0 {
                return Err(format!("risk.rr must be > 0, got {rr}"));
            }
            target = Some(rr * st);
        }
    }
    if let Some(st) = stop {
        if !st.is_finite() || st < 0.0 {
            return Err("risk.stop_ticks must be finite and >= 0".into());
        }
    }
    if let Some(t) = target {
        if !t.is_finite() || t < 0.0 {
            return Err("risk.target_ticks must be finite and >= 0".into());
        }
    }
    Ok((stop, target))
}

/// Parse a timeframe such as `1s`, `5s`, `1m`, `5m`, `1h` into nanoseconds.
pub fn parse_timeframe_ns(tf: &str) -> Result<i64, String> {
    let s = tf.trim();
    if s.is_empty() {
        return Err("timeframe must be non-empty".into());
    }
    let (num, unit) = s.split_at(s.len() - 1);
    let n: i64 = num
        .parse()
        .map_err(|_| format!("invalid timeframe {tf:?} (use e.g. 1s, 5s, 1m, 1h)"))?;
    if n <= 0 {
        return Err(format!("invalid timeframe {tf:?}: multiplier must be > 0"));
    }
    let mult = match unit {
        "s" => 1_000_000_000i64,
        "m" => 60_000_000_000i64,
        "h" => 3_600_000_000_000i64,
        _ => return Err(format!("invalid timeframe unit in {tf:?} (use s|m|h)")),
    };
    Ok(n * mult)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_spec_rejects_unknown_field() {
        let json = r#"{
            "spec_version": 1, "id": "x", "symbols": ["MES"], "timeframe": "1s",
            "rules": {"long_entry": "close > open", "short_entry": "close < open"},
            "unknown_field": 1
        }"#;
        assert!(StrategySpec::from_json_str(json).is_err());
    }

    #[test]
    fn risk_rr_resolution() {
        let json = r#"{
            "spec_version": 1, "id": "x", "symbols": ["MES"], "timeframe": "1s",
            "params": {"stop_ticks": 10, "rr": 1.5},
            "rules": {"long_entry": "close > open"},
            "risk": {"stop_ticks": "stop_ticks", "rr": "rr"}
        }"#;
        let spec = StrategySpec::from_json_str(json).unwrap();
        let (stop, target) = spec.resolved_risk_ticks().unwrap();
        assert_eq!(stop, Some(10.0));
        assert_eq!(target, Some(15.0));
    }
}
