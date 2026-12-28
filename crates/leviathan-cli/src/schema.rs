//! `leviathan schema --kind spec|output|trade|option`.

use serde_json::{json, Value};

pub fn schema_for(kind: &str) -> Result<Value, String> {
    match kind {
        "spec" => Ok(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Leviathan Strategy Spec v1",
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "symbols", "rules"],
            "properties": {
                "spec_version": {"const": 1},
                "id": {"type": "string", "minLength": 1},
                "symbols": {"type": "array", "minItems": 1, "items": {"type": "string"}},
                "timeframe": {"type": "string", "pattern": "^[0-9]+[smh]$"},
                "features": {"type": "array", "items": {"anyOf": [
                    {"type": "string"},
                    {"type": "object", "required": ["name"], "properties": {"name": {"type": "string"}, "params": {"type": "object"}}, "additionalProperties": false}
                ]}},
                "params": {"type": "object", "additionalProperties": {"type": ["number", "boolean", "string"]}},
                "rules": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "long_entry": {"type": ["string", "null"]},
                        "short_entry": {"type": ["string", "null"]},
                        "long_exit": {"type": ["string", "null"]},
                        "short_exit": {"type": ["string", "null"]}
                    },
                    "anyOf": [
                        {"required": ["long_entry"]},
                        {"required": ["short_entry"]}
                    ]
                },
                "costs": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "fee_per_side_usd": {"type": "number", "minimum": 0},
                        "slippage_ticks": {"type": "integer", "minimum": 0}
                    }
                },
                "risk": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "stop_ticks": {"type": ["number", "string", "null"]},
                        "target_ticks": {"type": ["number", "string", "null"]},
                        "rr": {"type": ["number", "string", "null"]},
                        "sizing": {
                            "type": "object", "additionalProperties": false,
                            "properties": {
                                "mode": {"enum": ["fixed_contracts", "risk_pct"]},
                                "value": {"type": "number", "exclusiveMinimum": 0},
                                "contracts": {"type": "integer", "minimum": 1},
                                "max_contracts": {"type": "integer", "minimum": 1}
                            }
                        }
                    }
                },
                "execution": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "mode": {"enum": ["bar", "tick", "l2", "options"]},
                        "latency_ms": {"type": "number", "minimum": 0},
                        "tick_execution": {"type": "boolean"},
                        "intrabar_l2_replay": {"type": "boolean"}
                    }
                },
                "accounting": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "financing_annual_rate": {"type": "number", "minimum": 0},
                        "short_borrow_rate": {"type": "number", "minimum": 0},
                        "initial_margin_pct": {"type": ["number", "null"], "exclusiveMinimum": 0, "exclusiveMaximum": 1},
                        "maintenance_margin_pct": {"type": ["number", "null"], "exclusiveMinimum": 0, "exclusiveMaximum": 1}
                    }
                },
                "backtest": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "init_cash": {"type": "number", "exclusiveMinimum": 0},
                        "start": {"type": "integer", "minimum": 0},
                        "end": {"type": ["integer", "null"], "minimum": 0},
                        "full_sample": {"type": "boolean"},
                        "oos_fraction": {"type": ["number", "null"]}
                    }
                },
                "validation": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "objective": {"type": ["string", "null"]},
                        "walk_forward": {"type": ["object", "null"]},
                        "stress": {"type": ["object", "null"]},
                        "mc": {"type": ["object", "null"]},
                        "dsr": {"type": ["object", "null"]},
                        "pbo": {"type": ["object", "null"]},
                        "gate_a": {"type": "object"},
                        "gate_b": {"type": "object"},
                        "oos_fraction": {"type": ["number", "null"]}
                    }
                },
                "instruments": {
                    "type": "object",
                    "additionalProperties": {
                        "type": "object", "additionalProperties": false,
                        "required": ["tick_size", "tick_value", "multiplier", "price_precision"],
                        "properties": {
                            "tick_size": {"type": "number", "exclusiveMinimum": 0},
                            "tick_value": {"type": "number", "exclusiveMinimum": 0},
                            "multiplier": {"type": "number", "exclusiveMinimum": 0},
                            "price_precision": {"type": "integer", "minimum": 0, "maximum": 9},
                            "fee_per_side_usd": {"type": ["number", "null"], "minimum": 0}
                        }
                    }
                }
            }
        })),
        "output" => Ok(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Leviathan result.json v1",
            "type": "object",
            "required": ["engine", "engine_version", "spec_hash", "data_fingerprint", "metrics", "gate_a", "gate_b", "n_trades"],
            "properties": {
                "engine": {"const": "leviathan"},
                "engine_version": {"type": "string"},
                "spec_id": {"type": "string"},
                "spec_hash": {"type": "string"},
                "data_fingerprint": {"type": "object"},
                "backend": {"const": "leviathan"},
                "execution": {"enum": ["bars", "ticks", "l2", "options"]},
                "bars": {"type": "integer"},
                "n_trades": {"type": "integer"},
                "initial_cash_total_usd": {"type": "number"},
                "net_pnl_usd": {"type": "number"},
                "equity_end": {"type": "number"},
                "metrics": {
                    "type": "object",
                    "required": ["trades", "net_return_pct", "net_sharpe", "profit_factor", "max_drawdown_pct", "max_drawdown_duration_bars", "calmar", "win_rate", "expectancy_usd", "n_days"],
                    "properties": {
                        "trades": {"type": "integer"},
                        "trades_per_month": {"type": ["number", "null"]},
                        "net_return_pct": {"type": "number"},
                        "net_sharpe": {"type": ["number", "null"]},
                        "sharpe_daily_raw": {"type": ["number", "null"]},
                        "sortino": {"type": ["number", "null"]},
                        "profit_factor": {"type": ["number", "null"]},
                        "max_drawdown_pct": {"type": "number"},
                        "max_drawdown_duration_bars": {"type": "integer"},
                        "calmar": {"type": ["number", "null"]},
                        "win_rate": {"type": ["number", "null"]},
                        "avg_trade_usd": {"type": ["number", "null"]},
                        "avg_win_usd": {"type": ["number", "null"]},
                        "avg_loss_usd": {"type": ["number", "null"]},
                        "expectancy_usd": {"type": ["number", "null"]},
                        "gross_win_usd": {"type": "number"},
                        "gross_loss_usd": {"type": "number"},
                        "net_trade_pnl_usd": {"type": "number"},
                        "top_trade_pnl_frac": {"type": ["number", "null"]},
                        "top_period_pnl_frac": {"type": ["number", "null"]},
                        "positive_periods": {"type": "integer"},
                        "n_periods": {"type": "integer"},
                        "n_days": {"type": "integer"},
                        "oos_sharpe": {"type": ["number", "null"]},
                        "oos_pnl_pct": {"type": ["number", "null"]}
                    }
                },
                "gate_a": {"type": "object", "required": ["status", "checks", "reasons"]},
                "gate_b": {"type": "object", "required": ["status", "checks", "reasons"]},
                "verdict": {"enum": ["PASS", "FAIL"]},
                "walk_forward": {"type": ["object", "null"]},
                "stress": {"type": ["object", "null"]},
                "mc": {"type": ["object", "null"]},
                "dsr": {"type": ["number", "null"]},
                "pbo": {"type": ["object", "null"]},
                "monthly_returns": {"type": "array"},
                "drawdown_episodes": {"type": "array"},
                "trades": {"type": "array"},
                "timings_ms": {"type": "object"},
                "params": {"type": "object"}
            }
        })),
        "trade" => Ok(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Leviathan trades.parquet row v1",
            "type": "object",
            "required": ["trade_id", "symbol", "side", "entry_ts_ns", "exit_ts_ns", "entry_price", "exit_price", "qty", "fees", "pnl", "exit_reason", "bars_held"],
            "properties": {
                "trade_id": {"type": "integer"},
                "symbol": {"type": "string"},
                "side": {"enum": ["LONG", "SHORT"]},
                "entry_ts_ns": {"type": "integer"},
                "exit_ts_ns": {"type": "integer"},
                "entry_price": {"type": "number"},
                "exit_price": {"type": "number"},
                "qty": {"type": "number"},
                "fees": {"type": "number"},
                "pnl": {"type": "number"},
                "exit_reason": {"enum": ["signal", "stop", "target", "end_of_data", "margin_call"]},
                "bars_held": {"type": "integer"}
            }
        })),
        "option" => Ok(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Leviathan options positions JSON v1",
            "type": "object",
            "properties": {
                "exercise": {
                    "type": "object",
                    "properties": {
                        "early_exercise": {"type": "boolean"},
                        "vol": {"type": ["number", "null"]},
                        "steps": {"type": "integer", "minimum": 1}
                    }
                },
                "pricing": {
                    "type": "object",
                    "properties": {
                        "rate": {"type": "number"},
                        "dividend_yield": {"type": "number"},
                        "use_american": {"type": "boolean"}
                    }
                },
                "quotes": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["ts_ns", "symbol", "bid", "ask"],
                        "properties": {
                            "ts_ns": {"type": "integer"},
                            "symbol": {"type": "string"},
                            "bid": {"type": "number"},
                            "ask": {"type": "number"},
                            "underlying_price": {"type": ["number", "null"]}
                        }
                    }
                },
                "positions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["contract", "qty", "avg_price"],
                        "properties": {
                            "contract": {
                                "type": "object",
                                "required": ["symbol", "underlying", "strike", "expiry_ns", "right", "multiplier", "exercise_style", "settlement_type"],
                                "properties": {
                                    "symbol": {"type": "string"},
                                    "underlying": {"type": "string"},
                                    "strike": {"type": "number", "exclusiveMinimum": 0},
                                    "expiry_ns": {"type": "integer"},
                                    "right": {"enum": ["call", "put"]},
                                    "multiplier": {"type": "number", "exclusiveMinimum": 0},
                                    "exercise_style": {"enum": ["european", "american"]},
                                    "settlement_type": {"enum": ["cash", "physical"]},
                                    "futures_style": {"type": "boolean"}
                                }
                            },
                            "qty": {"type": "number"},
                            "avg_price": {"type": "number", "minimum": 0}
                        }
                    }
                }
            }
        })),
        "option-chain" => Ok(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Leviathan option chain row (CSV columns / JSON rows)",
            "type": "object",
            "required": ["ts_ns", "symbol", "underlying", "strike", "expiry_ns", "right", "multiplier", "exercise_style", "settlement_type", "bid", "ask"],
            "properties": {
                "ts_ns": {"type": "integer"},
                "symbol": {"type": "string"},
                "underlying": {"type": "string"},
                "strike": {"type": "number", "exclusiveMinimum": 0},
                "expiry_ns": {"type": "integer"},
                "right": {"enum": ["call", "put"]},
                "multiplier": {"type": "number", "exclusiveMinimum": 0},
                "exercise_style": {"enum": ["european", "american"]},
                "settlement_type": {"enum": ["cash", "physical"]},
                "futures_style": {"type": "boolean"},
                "bid": {"type": "number", "exclusiveMinimum": 0},
                "ask": {"type": "number", "minimum": 0},
                "underlying_price": {"type": ["number", "null"]},
                "qty": {"type": ["number", "null"]},
                "avg_price": {"type": ["number", "null"]}
            }
        })),
        "option-trades" => Ok(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Leviathan option trade row (CSV columns / JSON rows)",
            "type": "object",
            "required": ["ts_ns", "symbol", "price", "quantity", "side"],
            "properties": {
                "ts_ns": {"type": "integer"},
                "symbol": {"type": "string"},
                "price": {"type": "number", "minimum": 0},
                "quantity": {"type": "number", "exclusiveMinimum": 0},
                "side": {"enum": ["buy", "sell"]}
            }
        })),
        other => Err(format!(
            "unknown schema kind {other:?} (expected spec|output|trade|option|option-chain|option-trades)"
        )),
    }
}

pub fn schema_command(kind: &str) -> i32 {
    match schema_for(kind) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            0
        }
        Err(e) => {
            eprintln!("leviathan schema error: {e}");
            3
        }
    }
}
