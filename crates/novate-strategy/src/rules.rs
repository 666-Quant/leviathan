#![allow(clippy::needless_range_loop)]
//! Rule expression parser -> AST -> stack bytecode VM.
//!
//! Supported syntax (Python-compatible precedence): literals, identifiers,
//! `+ - * / // % **`, unary `+ - ~ not`, comparisons (`< <= > >= == !=`,
//! including chained comparisons), bitwise `& | ^`, boolean `and or`, ternary
//! `a if cond else b`, and whitelisted function calls.

use std::collections::BTreeMap;

use crate::features::FeatureTable;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok {
    Num,
    Ident,
    // punctuation/operators
    LParen,
    RParen,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    FloorDiv,
    Percent,
    Pow,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Lt,
    Le,
    Gt,
    Ge,
    EqEq,
    Ne,
    ShiftL,
    ShiftR,
    KwIf,
    KwElse,
    KwAnd,
    KwOr,
    KwNot,
    KwTrue,
    KwFalse,
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Num(f64, usize),
    Ident(String, usize),
    Op(Tok, usize),
}

fn tokenize(src: &str) -> Result<Vec<Token>, String> {
    let bytes: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let ch = bytes[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if ch.is_ascii_digit()
            || (ch == '.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
        {
            let mut j = i;
            let mut seen_dot = false;
            let mut seen_exp = false;
            while j < bytes.len() {
                let c = bytes[j];
                if c.is_ascii_digit() {
                    j += 1;
                } else if c == '.' && !seen_dot && !seen_exp {
                    seen_dot = true;
                    j += 1;
                } else if (c == 'e' || c == 'E') && !seen_exp {
                    seen_exp = true;
                    j += 1;
                    if j < bytes.len() && (bytes[j] == '+' || bytes[j] == '-') {
                        j += 1;
                    }
                } else {
                    break;
                }
            }
            let text: String = bytes[i..j].iter().collect();
            let v: f64 = text
                .parse()
                .map_err(|_| format!("invalid number {text:?} at column {start}"))?;
            if !v.is_finite() {
                return Err(format!("non-finite number {text:?} at column {start}"));
            }
            out.push(Token::Num(v, start));
            i = j;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_alphanumeric() || bytes[j] == '_') {
                j += 1;
            }
            let text: String = bytes[i..j].iter().collect();
            let tok = match text.as_str() {
                "if" => Tok::KwIf,
                "else" => Tok::KwElse,
                "and" => Tok::KwAnd,
                "or" => Tok::KwOr,
                "not" => Tok::KwNot,
                "True" | "true" => Tok::KwTrue,
                "False" | "false" => Tok::KwFalse,
                _ => {
                    out.push(Token::Ident(text, start));
                    i = j;
                    continue;
                }
            };
            out.push(Token::Op(tok, start));
            i = j;
            continue;
        }
        let two = if i + 1 < bytes.len() {
            Some((bytes[i], bytes[i + 1]))
        } else {
            None
        };
        let three = if i + 2 < bytes.len() {
            Some((bytes[i], bytes[i + 1], bytes[i + 2]))
        } else {
            None
        };
        if three == Some(('/', '/', '/')) {
            out.push(Token::Op(Tok::FloorDiv, start));
            i += 3;
            continue;
        }
        if let Some((a, b)) = two {
            let tok = match (a, b) {
                ('<', '=') => Some(Tok::Le),
                ('>', '=') => Some(Tok::Ge),
                ('=', '=') => Some(Tok::EqEq),
                ('!', '=') => Some(Tok::Ne),
                ('<', '<') => Some(Tok::ShiftL),
                ('>', '>') => Some(Tok::ShiftR),
                ('*', '*') => Some(Tok::Pow),
                _ => None,
            };
            if let Some(t) = tok {
                out.push(Token::Op(t, start));
                i += 2;
                continue;
            }
        }
        let tok = match ch {
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            ',' => Tok::Comma,
            '+' => Tok::Plus,
            '-' => Tok::Minus,
            '*' => Tok::Star,
            '/' => Tok::Slash,
            '%' => Tok::Percent,
            '&' => Tok::Amp,
            '|' => Tok::Pipe,
            '^' => Tok::Caret,
            '~' => Tok::Tilde,
            '<' => Tok::Lt,
            '>' => Tok::Gt,
            _ => return Err(format!("unexpected character {ch:?} at column {start}")),
        };
        out.push(Token::Op(tok, start));
        i += 1;
    }
    out.push(Token::Op(Tok::Eof, src.chars().count()));
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnOp {
    Neg,
    Pos,
    BitNot,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    ShiftL,
    ShiftR,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Var(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Compare(Box<Expr>, CmpOp, Box<Expr>),
    BoolAnd(Box<Expr>, Box<Expr>),
    BoolOr(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>), // cond, then, else
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.toks[self.pos]
    }
    fn peek_tok(&self) -> Tok {
        match self.peek() {
            Token::Num(..) => Tok::Num,
            Token::Ident(..) => Tok::Ident,
            Token::Op(t, _) => *t,
        }
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn expect_op(&mut self, tok: Tok) -> Result<(), String> {
        if self.peek_tok() == tok {
            self.bump();
            Ok(())
        } else {
            Err(format!("expected {tok:?} at token {}", self.pos))
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        let expr = self.parse_or()?;
        if self.peek_tok() == Tok::KwIf {
            self.bump();
            let cond = self.parse_or()?;
            self.expect_op(Tok::KwElse)?;
            let els = self.parse_expr()?;
            // Source form: <expr> if <cond> else <else>
            return Ok(Expr::Ternary(Box::new(cond), Box::new(expr), Box::new(els)));
        }
        Ok(expr)
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_and()?;
        while self.peek_tok() == Tok::KwOr {
            self.bump();
            let right = self.parse_and()?;
            left = Expr::BoolOr(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_not()?;
        while self.peek_tok() == Tok::KwAnd {
            self.bump();
            let right = self.parse_not()?;
            left = Expr::BoolAnd(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<Expr, String> {
        if self.peek_tok() == Tok::KwNot {
            self.bump();
            let e = self.parse_not()?;
            return Ok(Expr::Unary(UnOp::Not, Box::new(e)));
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<Expr, String> {
        let first = self.parse_bit_or()?;
        let mut chain: Vec<(CmpOp, Expr)> = Vec::new();
        loop {
            let op = match self.peek_tok() {
                Tok::Lt => CmpOp::Lt,
                Tok::Le => CmpOp::Le,
                Tok::Gt => CmpOp::Gt,
                Tok::Ge => CmpOp::Ge,
                Tok::EqEq => CmpOp::Eq,
                Tok::Ne => CmpOp::Ne,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_bit_or()?;
            chain.push((op, rhs));
        }
        if chain.is_empty() {
            return Ok(first);
        }
        if chain.len() == 1 {
            let (op, rhs) = chain.remove(0);
            return Ok(Expr::Compare(Box::new(first), op, Box::new(rhs)));
        }
        // Chained comparison a < b < c -> (a < b) and (b < c)
        let mut prev = first;
        let mut acc: Option<Expr> = None;
        for (op, rhs) in chain {
            let cmp = Expr::Compare(Box::new(prev.clone()), op, Box::new(rhs.clone()));
            acc = Some(match acc {
                None => cmp,
                Some(a) => Expr::BoolAnd(Box::new(a), Box::new(cmp)),
            });
            prev = rhs;
        }
        Ok(acc.unwrap())
    }

    fn parse_bit_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_bit_xor()?;
        while self.peek_tok() == Tok::Pipe {
            self.bump();
            let right = self.parse_bit_xor()?;
            left = Expr::Binary(BinOp::BitOr, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_bit_xor(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_bit_and()?;
        while self.peek_tok() == Tok::Caret {
            self.bump();
            let right = self.parse_bit_and()?;
            left = Expr::Binary(BinOp::BitXor, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_bit_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_shift()?;
        while self.peek_tok() == Tok::Amp {
            self.bump();
            let right = self.parse_shift()?;
            left = Expr::Binary(BinOp::BitAnd, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_shift(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_arith()?;
        loop {
            let op = match self.peek_tok() {
                Tok::ShiftL => BinOp::ShiftL,
                Tok::ShiftR => BinOp::ShiftR,
                _ => break,
            };
            self.bump();
            let right = self.parse_arith()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_arith(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_term()?;
        loop {
            let op = match self.peek_tok() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_term()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_factor()?;
        loop {
            let op = match self.peek_tok() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::FloorDiv => BinOp::FloorDiv,
                Tok::Percent => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let right = self.parse_factor()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_factor(&mut self) -> Result<Expr, String> {
        let op = match self.peek_tok() {
            Tok::Plus => Some(UnOp::Pos),
            Tok::Minus => Some(UnOp::Neg),
            Tok::Tilde => Some(UnOp::BitNot),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let e = self.parse_factor()?;
            return Ok(Expr::Unary(op, Box::new(e)));
        }
        self.parse_power()
    }

    fn parse_power(&mut self) -> Result<Expr, String> {
        let base = self.parse_atom()?;
        if self.peek_tok() == Tok::Pow {
            self.bump();
            let exp = self.parse_factor()?;
            return Ok(Expr::Binary(BinOp::Pow, Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn parse_atom(&mut self) -> Result<Expr, String> {
        match self.bump() {
            Token::Num(v, _) => Ok(Expr::Num(v)),
            Token::Ident(name, _) => {
                if self.peek_tok() == Tok::LParen {
                    self.bump();
                    let mut args = Vec::new();
                    if self.peek_tok() != Tok::RParen {
                        loop {
                            args.push(self.parse_expr()?);
                            if self.peek_tok() == Tok::Comma {
                                self.bump();
                                if self.peek_tok() == Tok::RParen {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect_op(Tok::RParen)?;
                    validate_call(&name, args.len())?;
                    Ok(Expr::Call(name, args))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Token::Op(Tok::LParen, _) => {
                let e = self.parse_expr()?;
                self.expect_op(Tok::RParen)?;
                Ok(e)
            }
            Token::Op(Tok::KwTrue, _) => Ok(Expr::Num(1.0)),
            Token::Op(Tok::KwFalse, _) => Ok(Expr::Num(0.0)),
            other => Err(format!("unexpected token {other:?}")),
        }
    }
}

const FUNCS: &[&str] = &[
    "abs",
    "min",
    "max",
    "clip",
    "sqrt",
    "log",
    "sign",
    "where",
    "round",
    "nan_to_num",
    "sma",
    "ema",
    "rolling_mean",
    "rolling_std",
    "rolling_min",
    "rolling_max",
    "shift",
    "diff",
    "zscore",
    "cross_above",
    "cross_below",
    "rsi",
];

fn validate_call(name: &str, arity: usize) -> Result<(), String> {
    if !FUNCS.contains(&name) {
        return Err(format!("unsupported function in rule expression: {name}"));
    }
    let ok = match name {
        "abs" | "sqrt" | "log" | "sign" | "nan_to_num" => arity == 1,
        "round" => arity == 1 || arity == 2,
        "min" | "max" => arity >= 2,
        "clip" | "where" => arity == 3,
        "sma" | "ema" | "rolling_mean" | "rolling_std" | "rolling_min" | "rolling_max"
        | "shift" | "diff" | "zscore" | "rsi" => arity == 2,
        "cross_above" | "cross_below" => arity == 2,
        _ => false,
    };
    if !ok {
        return Err(format!("function {name} called with invalid arity {arity}"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Instr {
    PushScalar(f64),
    LoadName(String),
    Neg,
    Pos,
    BitNot,
    Not,
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    ShiftL,
    ShiftR,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    Call(String, usize),
    Select,
}

#[derive(Clone, Debug)]
pub struct Bytecode {
    pub source: String,
    pub instrs: Vec<Instr>,
}

impl Bytecode {
    /// Identifiers referenced by the expression (columns or params).
    pub fn identifiers(&self) -> Vec<String> {
        let mut out = Vec::new();
        for ins in &self.instrs {
            if let Instr::LoadName(name) = ins {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
        }
        out
    }
}

fn emit(expr: &Expr, out: &mut Vec<Instr>) {
    match expr {
        Expr::Num(v) => out.push(Instr::PushScalar(*v)),
        Expr::Var(name) => out.push(Instr::LoadName(name.clone())),
        Expr::Unary(op, e) => {
            emit(e, out);
            match op {
                UnOp::Neg => out.push(Instr::Neg),
                UnOp::Pos => out.push(Instr::Pos),
                UnOp::BitNot => out.push(Instr::BitNot),
                UnOp::Not => out.push(Instr::Not),
            }
        }
        Expr::Binary(op, a, b) => {
            emit(a, out);
            emit(b, out);
            out.push(match op {
                BinOp::Add => Instr::Add,
                BinOp::Sub => Instr::Sub,
                BinOp::Mul => Instr::Mul,
                BinOp::Div => Instr::Div,
                BinOp::FloorDiv => Instr::FloorDiv,
                BinOp::Mod => Instr::Mod,
                BinOp::Pow => Instr::Pow,
                BinOp::BitAnd => Instr::BitAnd,
                BinOp::BitOr => Instr::BitOr,
                BinOp::BitXor => Instr::BitXor,
                BinOp::ShiftL => Instr::ShiftL,
                BinOp::ShiftR => Instr::ShiftR,
            });
        }
        Expr::Compare(a, op, b) => {
            emit(a, out);
            emit(b, out);
            out.push(match op {
                CmpOp::Lt => Instr::Lt,
                CmpOp::Le => Instr::Le,
                CmpOp::Gt => Instr::Gt,
                CmpOp::Ge => Instr::Ge,
                CmpOp::Eq => Instr::Eq,
                CmpOp::Ne => Instr::Ne,
            });
        }
        Expr::BoolAnd(a, b) => {
            emit(a, out);
            emit(b, out);
            out.push(Instr::And);
        }
        Expr::BoolOr(a, b) => {
            emit(a, out);
            emit(b, out);
            out.push(Instr::Or);
        }
        Expr::Call(name, args) => {
            for a in args {
                emit(a, out);
            }
            out.push(Instr::Call(name.clone(), args.len()));
        }
        Expr::Ternary(cond, then, els) => {
            emit(cond, out);
            emit(then, out);
            emit(els, out);
            out.push(Instr::Select);
        }
    }
}

/// Parse and compile a rule expression to bytecode.
pub fn compile_rule(expr: &str) -> Result<Bytecode, String> {
    if expr.trim().is_empty() {
        return Err("rule expression must be a non-empty string".into());
    }
    let toks = tokenize(expr)?;
    let mut p = Parser { toks, pos: 0 };
    let ast = p.parse_expr()?;
    if p.peek_tok() != Tok::Eof {
        return Err(format!("unexpected trailing token at position {}", p.pos));
    }
    let mut instrs = Vec::new();
    emit(&ast, &mut instrs);
    Ok(Bytecode {
        source: expr.to_string(),
        instrs,
    })
}

#[derive(Clone, Debug)]
enum Val<'a> {
    Scalar(f64),
    Borrowed(&'a [f64]),
    Owned(Vec<f64>),
}

impl<'a> Val<'a> {
    #[inline]
    fn at(&self, i: usize) -> f64 {
        match self {
            Val::Scalar(v) => *v,
            Val::Borrowed(s) => s[i],
            Val::Owned(v) => v[i],
        }
    }
    fn into_owned_len(self, n: usize) -> Vec<f64> {
        match self {
            Val::Scalar(v) => vec![v; n],
            Val::Borrowed(s) => s.to_vec(),
            Val::Owned(v) => v,
        }
    }
}

#[inline]
fn truthy(v: f64) -> bool {
    !v.is_nan() && v != 0.0
}

fn binary_op(op: &Instr, a: &Val<'_>, b: &Val<'_>, n: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let x = a.at(i);
        let y = b.at(i);
        let r = match op {
            Instr::Add => x + y,
            Instr::Sub => x - y,
            Instr::Mul => x * y,
            Instr::Div => x / y,
            Instr::FloorDiv => (x / y).floor(),
            Instr::Mod => x % y,
            Instr::Pow => x.powf(y),
            Instr::BitAnd | Instr::And => {
                if truthy(x) && truthy(y) {
                    1.0
                } else {
                    0.0
                }
            }
            Instr::BitOr | Instr::Or => {
                if truthy(x) || truthy(y) {
                    1.0
                } else {
                    0.0
                }
            }
            Instr::BitXor => {
                if truthy(x) != truthy(y) {
                    1.0
                } else {
                    0.0
                }
            }
            Instr::ShiftL => ((x as i64) << ((y as i64).clamp(0, 63))) as f64,
            Instr::ShiftR => ((x as i64) >> ((y as i64).clamp(0, 63))) as f64,
            Instr::Lt => bool_num(x < y),
            Instr::Le => bool_num(x <= y),
            Instr::Gt => bool_num(x > y),
            Instr::Ge => bool_num(x >= y),
            Instr::Eq => bool_num(x == y),
            Instr::Ne => bool_num(x != y),
            _ => f64::NAN,
        };
        out.push(r);
    }
    out
}

#[inline]
fn bool_num(b: bool) -> f64 {
    if b {
        1.0
    } else {
        0.0
    }
}

fn rolling(args: &[&Val<'_>], n: usize, kind: &str) -> Result<Vec<f64>, String> {
    let x = args[0];
    if kind == "cross_above" {
        let y = args[1];
        let mut out = vec![0.0; n];
        for i in 1..n {
            out[i] = bool_num(x.at(i) > y.at(i) && x.at(i - 1) <= y.at(i - 1));
        }
        return Ok(out);
    }
    if kind == "cross_below" {
        let y = args[1];
        let mut out = vec![0.0; n];
        for i in 1..n {
            out[i] = bool_num(x.at(i) < y.at(i) && x.at(i - 1) >= y.at(i - 1));
        }
        return Ok(out);
    }
    let w = args[1].at(0);
    if !w.is_finite() || w < 1.0 {
        return Err(format!("rolling window must be >= 1, got {w}"));
    }
    let w = w.round() as usize;
    let mut out = vec![f64::NAN; n];
    match kind {
        "sma" | "rolling_mean" => {
            let mut sum = 0.0;
            for i in 0..n {
                sum += x.at(i);
                if i >= w {
                    sum -= x.at(i - w);
                }
                if i + 1 >= w {
                    out[i] = sum / w as f64;
                }
            }
        }
        "ema" => {
            if n > 0 {
                let alpha = 2.0 / (w as f64 + 1.0);
                let mut e = x.at(0);
                out[0] = e;
                for i in 1..n {
                    e = alpha * x.at(i) + (1.0 - alpha) * e;
                    out[i] = e;
                }
            }
        }
        "rolling_std" => {
            for i in 0..n {
                if i + 1 >= w {
                    let mut mean = 0.0;
                    for j in (i + 1 - w)..=i {
                        mean += x.at(j);
                    }
                    mean /= w as f64;
                    let mut ss = 0.0;
                    for j in (i + 1 - w)..=i {
                        let d = x.at(j) - mean;
                        ss += d * d;
                    }
                    out[i] = (ss / w as f64).sqrt();
                }
            }
        }
        "rolling_min" => {
            for i in 0..n {
                if i + 1 >= w {
                    let mut m = f64::INFINITY;
                    for j in (i + 1 - w)..=i {
                        m = m.min(x.at(j));
                    }
                    out[i] = m;
                }
            }
        }
        "rolling_max" => {
            for i in 0..n {
                if i + 1 >= w {
                    let mut m = f64::NEG_INFINITY;
                    for j in (i + 1 - w)..=i {
                        m = m.max(x.at(j));
                    }
                    out[i] = m;
                }
            }
        }
        "shift" => {
            let k = w;
            for i in 0..n {
                if i >= k {
                    out[i] = x.at(i - k);
                }
            }
        }
        "diff" => {
            let k = w;
            for i in k..n {
                out[i] = x.at(i) - x.at(i - k);
            }
        }
        "zscore" => {
            for i in 0..n {
                if i + 1 >= w {
                    let mut mean = 0.0;
                    for j in (i + 1 - w)..=i {
                        mean += x.at(j);
                    }
                    mean /= w as f64;
                    let mut ss = 0.0;
                    for j in (i + 1 - w)..=i {
                        let d = x.at(j) - mean;
                        ss += d * d;
                    }
                    let sd = (ss / w as f64).sqrt();
                    out[i] = if sd > 0.0 { (x.at(i) - mean) / sd } else { 0.0 };
                }
            }
        }
        "rsi" => {
            let mut gain = 0.0;
            let mut loss = 0.0;
            for i in 0..n {
                if i > 0 {
                    let d = x.at(i) - x.at(i - 1);
                    if d > 0.0 {
                        gain += d;
                    } else if d < 0.0 {
                        loss -= d;
                    }
                    if i >= w {
                        let od = x.at(i - w + 1) - x.at(i - w);
                        if od > 0.0 {
                            gain -= od;
                        } else if od < 0.0 {
                            loss += od;
                        }
                    }
                }
                if i + 1 >= w {
                    let ag = gain / w as f64;
                    let al = loss / w as f64;
                    out[i] = if al == 0.0 {
                        if ag == 0.0 {
                            50.0
                        } else {
                            100.0
                        }
                    } else {
                        100.0 - 100.0 / (1.0 + ag / al)
                    };
                }
            }
        }
        _ => return Err(format!("unsupported rolling function {kind}")),
    }
    Ok(out)
}

impl Bytecode {
    /// Evaluate to a numeric column of length `n` (NaN preserved).
    pub fn eval(
        &self,
        columns: &FeatureTable,
        params: &BTreeMap<String, f64>,
        n: usize,
    ) -> Result<Vec<f64>, String> {
        let mut stack: Vec<Val<'_>> = Vec::new();
        for ins in &self.instrs {
            match ins {
                Instr::PushScalar(v) => stack.push(Val::Scalar(*v)),
                Instr::LoadName(name) => {
                    if let Some(col) = columns.get(name) {
                        if col.len() != n {
                            return Err(format!(
                                "column {name} length {} != bar count {n}",
                                col.len()
                            ));
                        }
                        stack.push(Val::Borrowed(col.as_slice()));
                    } else if let Some(v) = params.get(name) {
                        stack.push(Val::Scalar(*v));
                    } else {
                        return Err(format!(
                            "unknown identifier {name:?} in rule {:?}",
                            self.source
                        ));
                    }
                }
                Instr::Neg | Instr::Pos | Instr::BitNot | Instr::Not => {
                    let a = stack.pop().ok_or("rule stack underflow")?;
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        let x = a.at(i);
                        out.push(match ins {
                            Instr::Neg => -x,
                            Instr::Pos => x,
                            Instr::BitNot | Instr::Not => bool_num(!truthy(x)),
                            _ => unreachable!(),
                        });
                    }
                    stack.push(Val::Owned(out));
                }
                Instr::And | Instr::Or => {
                    let b = stack.pop().ok_or("rule stack underflow")?;
                    let a = stack.pop().ok_or("rule stack underflow")?;
                    stack.push(Val::Owned(binary_op(ins, &a, &b, n)));
                }
                Instr::Add
                | Instr::Sub
                | Instr::Mul
                | Instr::Div
                | Instr::FloorDiv
                | Instr::Mod
                | Instr::Pow
                | Instr::BitAnd
                | Instr::BitOr
                | Instr::BitXor
                | Instr::ShiftL
                | Instr::ShiftR
                | Instr::Lt
                | Instr::Le
                | Instr::Gt
                | Instr::Ge
                | Instr::Eq
                | Instr::Ne => {
                    let b = stack.pop().ok_or("rule stack underflow")?;
                    let a = stack.pop().ok_or("rule stack underflow")?;
                    stack.push(Val::Owned(binary_op(ins, &a, &b, n)));
                }
                Instr::Call(name, arity) => {
                    if stack.len() < *arity {
                        return Err(format!("function {name}: stack underflow"));
                    }
                    let args: Vec<Val<'_>> = stack.split_off(stack.len() - *arity);
                    let arg_refs: Vec<&Val<'_>> = args.iter().collect();
                    let out: Vec<f64> = match name.as_str() {
                        "abs" => (0..n).map(|i| args[0].at(i).abs()).collect(),
                        "sqrt" => (0..n).map(|i| args[0].at(i).sqrt()).collect(),
                        "log" => (0..n).map(|i| args[0].at(i).ln()).collect(),
                        "sign" => (0..n)
                            .map(|i| {
                                let x = args[0].at(i);
                                if x.is_nan() {
                                    f64::NAN
                                } else if x > 0.0 {
                                    1.0
                                } else if x < 0.0 {
                                    -1.0
                                } else {
                                    0.0
                                }
                            })
                            .collect(),
                        "nan_to_num" => (0..n)
                            .map(|i| {
                                let x = args[0].at(i);
                                if x.is_nan() {
                                    0.0
                                } else if x == f64::INFINITY {
                                    f64::MAX
                                } else if x == f64::NEG_INFINITY {
                                    f64::MIN
                                } else {
                                    x
                                }
                            })
                            .collect(),
                        "round" => {
                            let digits = if args.len() == 2 {
                                args[1].at(0).round() as i32
                            } else {
                                0
                            };
                            let scale = 10f64.powi(digits);
                            (0..n)
                                .map(|i| {
                                    let x = args[0].at(i);
                                    if !x.is_finite() {
                                        x
                                    } else {
                                        (x * scale).round_ties_even() / scale
                                    }
                                })
                                .collect()
                        }
                        "min" => (0..n)
                            .map(|i| {
                                let mut m = args[0].at(i);
                                for a in &args[1..] {
                                    let v = a.at(i);
                                    if v < m || v.is_nan() {
                                        m = v;
                                    }
                                }
                                m
                            })
                            .collect(),
                        "max" => (0..n)
                            .map(|i| {
                                let mut m = args[0].at(i);
                                for a in &args[1..] {
                                    let v = a.at(i);
                                    if v > m || v.is_nan() {
                                        m = v;
                                    }
                                }
                                m
                            })
                            .collect(),
                        "clip" => (0..n)
                            .map(|i| {
                                let x = args[0].at(i);
                                let lo = args[1].at(i);
                                let hi = args[2].at(i);
                                x.max(lo).min(hi)
                            })
                            .collect(),
                        "where" => (0..n)
                            .map(|i| {
                                if truthy(args[0].at(i)) {
                                    args[1].at(i)
                                } else {
                                    args[2].at(i)
                                }
                            })
                            .collect(),
                        "cross_above" => rolling(&arg_refs, n, "cross_above")?,
                        "cross_below" => rolling(&arg_refs, n, "cross_below")?,
                        other => rolling(&arg_refs, n, other)?,
                    };
                    stack.push(Val::Owned(out));
                }
                Instr::Select => {
                    if stack.len() < 3 {
                        return Err("ternary: stack underflow".into());
                    }
                    let els = stack.pop().unwrap();
                    let then = stack.pop().unwrap();
                    let cond = stack.pop().unwrap();
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        out.push(if truthy(cond.at(i)) {
                            then.at(i)
                        } else {
                            els.at(i)
                        });
                    }
                    stack.push(Val::Owned(out));
                }
            }
        }
        if stack.len() != 1 {
            return Err(format!(
                "rule {:?}: bytecode stack ended with {} values (expected 1)",
                self.source,
                stack.len()
            ));
        }
        Ok(stack.pop().unwrap().into_owned_len(n))
    }

    /// Evaluate to a boolean mask (0/1 bytes) using numpy-like final conversion:
    /// NaN -> false, finite zero -> false, everything else true.
    pub fn eval_mask(
        &self,
        columns: &FeatureTable,
        params: &BTreeMap<String, f64>,
        n: usize,
    ) -> Result<Vec<u8>, String> {
        let vals = self.eval(columns, params, n)?;
        Ok(vals
            .into_iter()
            .map(|v| if !v.is_nan() && v != 0.0 { 1 } else { 0 })
            .collect())
    }
}

/// Evaluate a compiled rule into a 0/1 mask of length `n`.
pub fn eval_rule_mask(
    bc: &Bytecode,
    columns: &FeatureTable,
    params: &BTreeMap<String, f64>,
    n: usize,
) -> Result<Vec<u8>, String> {
    bc.eval_mask(columns, params, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> FeatureTable {
        let mut t = FeatureTable::new();
        t.insert("close".into(), vec![1.0, 2.0, 3.0, 4.0]);
        t.insert("open".into(), vec![1.5, 1.5, 3.5, 3.5]);
        t.insert("x".into(), vec![f64::NAN, 0.0, -1.0, 2.0]);
        t
    }

    fn eval(expr: &str) -> Vec<f64> {
        let bc = compile_rule(expr).unwrap();
        bc.eval(&cols(), &BTreeMap::from([("thr".to_string(), 2.0)]), 4)
            .unwrap()
    }

    #[test]
    fn precedence_and_boolean_ops() {
        assert_eq!(eval("close > open"), vec![0.0, 1.0, 0.0, 1.0]);
        assert_eq!(eval("close > 2 and close < 4"), vec![0.0, 0.0, 1.0, 0.0]);
        assert_eq!(eval("close < 2 or close > 3"), vec![1.0, 0.0, 0.0, 1.0]);
        assert_eq!(eval("not (close > open)"), vec![1.0, 0.0, 1.0, 0.0]);
        assert_eq!(eval("1 + 2 * 3"), vec![7.0, 7.0, 7.0, 7.0]);
        assert_eq!(eval("2 ** 3"), vec![8.0; 4]);
        assert_eq!(
            eval("close if close > thr else 0"),
            vec![0.0, 0.0, 3.0, 4.0]
        );
    }

    #[test]
    fn chained_comparison_and_nan() {
        assert_eq!(eval("1 < close < 4"), vec![0.0, 1.0, 1.0, 0.0]);
        assert_eq!(eval("x > 0"), vec![0.0, 0.0, 0.0, 1.0]);
        let bc = compile_rule("x").unwrap();
        let mask = bc.eval_mask(&cols(), &BTreeMap::new(), 4).unwrap();
        assert_eq!(mask, vec![0, 0, 1, 1]);
    }

    #[test]
    fn functions_and_rolling() {
        let v = eval("clip(close, 2, 3)");
        assert_eq!(v, vec![2.0, 2.0, 3.0, 3.0]);
        assert_eq!(
            eval("where(close > 2, 10, -10)"),
            vec![-10.0, -10.0, 10.0, 10.0]
        );
        assert_eq!(eval("round(close * 0.5)"), vec![0.0, 1.0, 2.0, 2.0]);
        let s = eval("rolling_mean(close, 2)");
        assert!(s[0].is_nan());
        assert_eq!(s[1], 1.5);
        assert_eq!(s[3], 3.5);
    }

    #[test]
    fn rejects_unknown_syntax_and_functions() {
        assert!(compile_rule("__import__('os')").is_err());
        assert!(compile_rule("close >").is_err());
        assert!(compile_rule("foo(close)").is_err());
        assert!(compile_rule("").is_err());
        let bc = compile_rule("missing > 1").unwrap();
        assert!(bc.eval(&cols(), &BTreeMap::new(), 4).is_err());
    }
}
