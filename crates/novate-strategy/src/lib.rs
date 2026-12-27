//! Strategy specification, feature registry and rule bytecode compiler.

pub mod features;
pub mod rules;
pub mod spec;

pub use features::{build_feature_table, compute_features, FeatureTable};
pub use rules::{compile_rule, eval_rule_mask, Bytecode};
pub use spec::{resolve_instruments, resolve_risk_ticks, StrategySpec};
