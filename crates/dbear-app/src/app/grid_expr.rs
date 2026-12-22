//! The virtual column expression evaluator (虚拟列表达式): a small recursive-descent parser and
//! evaluator over a row's real column values. DBeaver's virtual columns run JEXL over the client
//! copy of the row; this is DBear's own minimal dialect — column references, arithmetic,
//! comparison, boolean logic, string concatenation and a function subset. Everything is evaluated
//! per visible row at render time (the parsed tree is cached on the grid, so a frame pays only
//! the tree walk), and no expression can ever reach the database.

use dbear_core::CellValue;

/// One parsed virtual-column expression (an `Expr` tree plus the column names it reads).
#[derive(Clone)]
pub(super) struct VirtualExpr {
    root: Expr,
    /// The distinct column names referenced by the tree, in first-use order.
    columns: Vec<String>,
}

impl VirtualExpr {
    /// Parse an expression. The error text is developer-facing detail; dialogs wrap it with a
    /// localized message.
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let tokens = tokenize(text)?;
        let mut parser = Parser {
            tokens,
            pos: 0,
            depth: 0,
        };
        let root = parser.parse_expr(0)?;
        if parser.peek().is_some() {
            return Err(format!(
                "unexpected trailing input near `{}`",
                parser.rest()
            ));
        }
        let mut columns = Vec::new();
        root.collect_columns(&mut columns);
        Ok(Self { root, columns })
    }

    /// The distinct column names the expression reads, in first-use order.
    pub(super) fn referenced_columns(&self) -> &[String] {
        &self.columns
    }

    /// Evaluate against one row. `lookup` resolves a column name (case-insensitively, as the grid
    /// does elsewhere) to its value; an unknown column reads as NULL. Runtime problems — a type
    /// mismatch, a division by zero — degrade to NULL instead of failing the whole grid.
    pub(super) fn eval(&self, lookup: &dyn Fn(&str) -> Option<CellValue>) -> CellValue {
        self.root.eval(lookup)
    }
}

#[derive(Debug, Clone)]
enum Expr {
    Column(String),
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Neg(Box<Expr>),
    Not(Box<Expr>),
    /// `op` is one of `+ - * / % == != < <= > >= && ||`; comparison chains are not allowed
    /// (`a < b < c` parses as `(a < b) < c`, like C, and is nobody's intent).
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Call(&'static str, Vec<Expr>),
}

impl Expr {
    fn collect_columns(&self, columns: &mut Vec<String>) {
        match self {
            Expr::Column(name) => {
                if !columns.iter().any(|existing| existing == name) {
                    columns.push(name.clone());
                }
            }
            Expr::Neg(expr) | Expr::Not(expr) => expr.collect_columns(columns),
            Expr::Binary(_, left, right) => {
                left.collect_columns(columns);
                right.collect_columns(columns);
            }
            Expr::Call(_, args) => {
                for arg in args {
                    arg.collect_columns(columns);
                }
            }
            _ => {}
        }
    }

    fn eval(&self, lookup: &dyn Fn(&str) -> Option<CellValue>) -> CellValue {
        match self {
            Expr::Null => CellValue::Null,
            Expr::Bool(value) => CellValue::Bool(*value),
            Expr::Num(value) => CellValue::Float(*value),
            Expr::Str(value) => CellValue::Text(value.clone()),
            Expr::Column(name) => lookup(name).unwrap_or(CellValue::Null),
            Expr::Neg(expr) => {
                let value = expr.eval(lookup);
                match numeric(&value) {
                    Some(number) => CellValue::Float(-number),
                    None => CellValue::Null,
                }
            }
            Expr::Not(expr) => match truthy(&expr.eval(lookup)) {
                Some(value) => CellValue::Bool(!value),
                None => CellValue::Null,
            },
            Expr::Binary(op, left, right) => {
                // `&&`/`||` short-circuit when the left side alone decides (SQL AND/OR), so an
                // expensive right side is never walked needlessly.
                if *op == "&&" || *op == "||" {
                    let left_truth = truthy(&left.eval(lookup));
                    if *op == "&&" && left_truth == Some(false) {
                        return CellValue::Bool(false);
                    }
                    if *op == "||" && left_truth == Some(true) {
                        return CellValue::Bool(true);
                    }
                    let right_truth = truthy(&right.eval(lookup));
                    return match (*op, left_truth, right_truth) {
                        ("&&", Some(false), _) | ("&&", _, Some(false)) => CellValue::Bool(false),
                        ("&&", Some(true), Some(true)) => CellValue::Bool(true),
                        ("||", Some(true), _) | ("||", _, Some(true)) => CellValue::Bool(true),
                        ("||", Some(false), Some(false)) => CellValue::Bool(false),
                        _ => CellValue::Null,
                    };
                }
                let (lhs, rhs) = (left.eval(lookup), right.eval(lookup));
                binary(*op, lhs, rhs)
            }
            Expr::Call(name, args) => call(name, args, lookup),
        }
    }
}

/// Numeric view of a value: bools count as 0/1 and numeric text parses, NULL and other text do
/// not.
fn numeric(value: &CellValue) -> Option<f64> {
    match value {
        CellValue::Int(value) => Some(*value as f64),
        CellValue::Uint(value) => Some(*value as f64),
        CellValue::Float(value) => Some(*value),
        CellValue::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        CellValue::Text(value) => value.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// SQL-flavoured truth: booleans are themselves, numbers are non-zero, NULL is unknown; text is
/// never truthy (use an explicit comparison instead).
fn truthy(value: &CellValue) -> Option<bool> {
    match value {
        CellValue::Null => None,
        CellValue::Bool(value) => Some(*value),
        CellValue::Int(value) => Some(*value != 0),
        CellValue::Uint(value) => Some(*value != 0),
        CellValue::Float(value) => Some(!value.is_nan() && *value != 0.0),
        _ => Some(false),
    }
}

fn binary(op: &'static str, lhs: CellValue, rhs: CellValue) -> CellValue {
    match op {
        "+" => {
            // Adding text on either side concatenates (the numeric view of the other side is its
            // display form), otherwise it is arithmetic. NULL propagates on both paths.
            if matches!(lhs, CellValue::Null) || matches!(rhs, CellValue::Null) {
                return CellValue::Null;
            }
            let text = matches!(&lhs, CellValue::Text(_)) || matches!(&rhs, CellValue::Text(_));
            if text {
                return CellValue::Text(format!("{}{}", lhs.as_display(), rhs.as_display()));
            }
            match (numeric(&lhs), numeric(&rhs)) {
                (Some(a), Some(b)) => CellValue::Float(a + b),
                _ => CellValue::Null,
            }
        }
        "-" | "*" | "/" | "%" => match (numeric(&lhs), numeric(&rhs)) {
            (Some(a), Some(b)) if op == "-" => CellValue::Float(a - b),
            (Some(a), Some(b)) if op == "*" => CellValue::Float(a * b),
            (Some(_), Some(b)) if b == 0.0 => CellValue::Null,
            (Some(a), Some(b)) if op == "/" => CellValue::Float(a / b),
            (Some(a), Some(b)) => CellValue::Float(a % b),
            _ => CellValue::Null,
        },
        "==" | "!=" | "<" | "<=" | ">" | ">=" => {
            let null = matches!(lhs, CellValue::Null) || matches!(rhs, CellValue::Null);
            if null {
                // NULL never equals anything (and every ordering of it is unknown).
                return CellValue::Null;
            }
            let string_compare =
                matches!(lhs, CellValue::Text(_)) && matches!(rhs, CellValue::Text(_));
            let ordering = if string_compare {
                let CellValue::Text(a) = &lhs else {
                    return CellValue::Null;
                };
                let CellValue::Text(b) = &rhs else {
                    return CellValue::Null;
                };
                a.cmp(b)
            } else {
                match (numeric(&lhs), numeric(&rhs)) {
                    // NaN has no ordering (num-float-compare): every comparison of it is unknown.
                    (Some(a), Some(b)) if a.is_nan() || b.is_nan() => return CellValue::Null,
                    (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
                    _ => return CellValue::Null,
                }
            };
            use std::cmp::Ordering::*;
            let value = match op {
                "==" => ordering == Equal,
                "!=" => ordering != Equal,
                "<" => ordering == Less,
                "<=" => ordering != Greater,
                ">" => ordering == Greater,
                _ => ordering != Less,
            };
            CellValue::Bool(value)
        }
        _ => CellValue::Null,
    }
}

/// The supported functions. Names are uppercase here and matched case-insensitively at parse
/// time.
const FUNCTIONS: &[(&str, u8, u8)] = &[
    // (name, min args, max args; u8::MAX = variadic)
    ("IF", 3, 3),
    ("COALESCE", 1, u8::MAX),
    ("IFNULL", 2, 2),
    ("CONCAT", 0, u8::MAX),
    ("LOWER", 1, 1),
    ("UPPER", 1, 1),
    ("LENGTH", 1, 1),
    ("TRIM", 1, 1),
    ("SUBSTR", 2, 3),
    ("REPLACE", 3, 3),
    ("CONTAINS", 2, 2),
    ("ROUND", 1, 2),
    ("ABS", 1, 1),
    ("FLOOR", 1, 1),
    ("CEIL", 1, 1),
    ("MIN", 1, u8::MAX),
    ("MAX", 1, u8::MAX),
];

fn function_id(name: &str) -> Option<(&'static str, u8, u8)> {
    FUNCTIONS
        .iter()
        .find(|(known, _, _)| known.eq_ignore_ascii_case(name))
        .copied()
}

fn call(
    name: &'static str,
    args: &[Expr],
    lookup: &dyn Fn(&str) -> Option<CellValue>,
) -> CellValue {
    match name {
        // IF is lazy: only the taken branch is evaluated.
        "IF" => {
            let condition = truthy(&args[0].eval(lookup));
            if condition == Some(true) {
                args[1].eval(lookup)
            } else {
                args[2].eval(lookup)
            }
        }
        "COALESCE" | "IFNULL" => {
            for arg in args {
                let value = arg.eval(lookup);
                if !matches!(value, CellValue::Null) {
                    return value;
                }
            }
            CellValue::Null
        }
        _ => {
            let values: Vec<CellValue> = args.iter().map(|arg| arg.eval(lookup)).collect();
            match name {
                "CONCAT" => CellValue::Text(
                    values
                        .iter()
                        .map(|value| {
                            match value {
                                // CONCAT skips NULLs (MySQL behaviour), everything else shows.
                                CellValue::Null => String::new(),
                                other => other.as_display(),
                            }
                        })
                        .collect(),
                ),
                "LOWER" | "UPPER" | "TRIM" => {
                    let CellValue::Text(text) = &values[0] else {
                        return CellValue::Null;
                    };
                    let rendered = match name {
                        "LOWER" => text.to_lowercase(),
                        "UPPER" => text.to_uppercase(),
                        _ => text.trim().to_string(),
                    };
                    CellValue::Text(rendered)
                }
                "LENGTH" => match &values[0] {
                    CellValue::Text(text) => CellValue::Int(text.chars().count() as i64),
                    CellValue::Null => CellValue::Null,
                    other => CellValue::Int(other.as_display().chars().count() as i64),
                },
                "SUBSTR" => {
                    let CellValue::Text(text) = &values[0] else {
                        return CellValue::Null;
                    };
                    let CellValue::Float(start) = numeric(&values[1])
                        .map(CellValue::Float)
                        .unwrap_or(CellValue::Null)
                    else {
                        return CellValue::Null;
                    };
                    let start = (start.max(1.0) as usize).min(text.chars().count() + 1);
                    let chars: Vec<char> = text.chars().collect();
                    let length = values
                        .get(2)
                        .and_then(|value| numeric(value))
                        .map(|len| len.max(0.0) as usize)
                        .unwrap_or(usize::MAX);
                    let end = start.saturating_add(length).min(chars.len() + 1);
                    CellValue::Text(chars[start - 1..end - 1].iter().collect())
                }
                "REPLACE" => {
                    let (CellValue::Text(text), CellValue::Text(from), CellValue::Text(to)) =
                        (&values[0], &values[1], &values[2])
                    else {
                        return CellValue::Null;
                    };
                    CellValue::Text(if from.is_empty() {
                        text.clone()
                    } else {
                        text.replace(from.as_str(), to)
                    })
                }
                "CONTAINS" => {
                    let (CellValue::Text(text), CellValue::Text(needle)) = (&values[0], &values[1])
                    else {
                        return CellValue::Null;
                    };
                    CellValue::Bool(text.contains(needle.as_str()))
                }
                "ROUND" | "ABS" | "FLOOR" | "CEIL" => {
                    let Some(number) = numeric(&values[0]) else {
                        return CellValue::Null;
                    };
                    match name {
                        "ABS" => CellValue::Float(number.abs()),
                        "FLOOR" => CellValue::Float(number.floor()),
                        "CEIL" => CellValue::Float(number.ceil()),
                        _ => {
                            let digits = values
                                .get(1)
                                .and_then(|value| numeric(value))
                                .unwrap_or(0.0)
                                .clamp(0.0, 15.0) as i32;
                            let factor = 10f64.powi(digits);
                            CellValue::Float((number * factor).round() / factor)
                        }
                    }
                }
                "MIN" | "MAX" => {
                    let mut best: Option<CellValue> = None;
                    for value in &values {
                        if matches!(value, CellValue::Null) {
                            continue;
                        }
                        // Texts compare as texts; a mixed (text vs non-numeric) pair is not
                        // comparable and is skipped, so the result never depends on order.
                        let keep = match &best {
                            None => true,
                            Some(current) => match (current, value) {
                                (CellValue::Text(a), CellValue::Text(b)) => {
                                    if name == "MIN" {
                                        b < a
                                    } else {
                                        b > a
                                    }
                                }
                                _ => match (numeric(current), numeric(value)) {
                                    (Some(a), Some(b)) if !a.is_nan() && !b.is_nan() => {
                                        if name == "MIN" { b < a } else { b > a }
                                    }
                                    _ => false,
                                },
                            },
                        };
                        if keep {
                            best = Some(value.clone());
                        }
                    }
                    best.unwrap_or(CellValue::Null)
                }
                _ => CellValue::Null,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Str(String),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
}

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&ch) = chars.peek() {
        match ch {
            ' ' | '\t' | '\r' | '\n' => {
                chars.next();
            }
            '\'' => {
                chars.next();
                let mut value = String::new();
                loop {
                    match chars.next() {
                        Some('\'') => {
                            // '' escapes a quote inside the literal.
                            if chars.peek() == Some(&'\'') {
                                chars.next();
                                value.push('\'');
                            } else {
                                break;
                            }
                        }
                        Some(ch) => value.push(ch),
                        None => return Err("unterminated string literal".to_string()),
                    }
                }
                tokens.push(Token::Str(value));
            }
            '0'..='9' => {
                let mut number = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_ascii_digit() || ch == '.' {
                        number.push(ch);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let value = number
                    .parse::<f64>()
                    .map_err(|_| format!("bad number `{number}`"))?;
                tokens.push(Token::Num(value));
            }
            // `.5`-style literals: a leading dot starts a number only when a digit follows
            // (otherwise the dot belongs to a bare identifier).
            '.' if chars.clone().nth(1).is_some_and(|ch| ch.is_ascii_digit()) => {
                let mut number = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_ascii_digit() || ch == '.' {
                        number.push(ch);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let value = number
                    .parse::<f64>()
                    .map_err(|_| format!("bad number `{number}`"))?;
                tokens.push(Token::Num(value));
            }
            '(' => {
                chars.next();
                tokens.push(Token::LParen);
            }
            ')' => {
                chars.next();
                tokens.push(Token::RParen);
            }
            ',' => {
                chars.next();
                tokens.push(Token::Comma);
            }
            _ => {
                // An operator if it matches one, otherwise a bare identifier (column names may
                // be any non-operator, non-punctuation run — including Chinese).
                let rest: String = chars.clone().collect();
                let operators = [
                    ("==", "=="),
                    ("!=", "!="),
                    ("<>", "!="),
                    ("<=", "<="),
                    (">=", ">="),
                    ("&&", "&&"),
                    ("||", "||"),
                    ("=", "=="),
                    ("<", "<"),
                    (">", ">"),
                    ("+", "+"),
                    ("-", "-"),
                    ("*", "*"),
                    ("/", "/"),
                    ("%", "%"),
                    ("!", "!"),
                ];
                if let Some((lexeme, op)) = operators
                    .iter()
                    .find(|(lexeme, _)| rest.starts_with(lexeme))
                {
                    for _ in 0..lexeme.chars().count() {
                        chars.next();
                    }
                    tokens.push(Token::Op(op));
                } else if ch == '!' || ch == '=' {
                    return Err(format!("unexpected character `{ch}`"));
                } else if ch.is_whitespace() {
                    chars.next();
                } else {
                    let mut ident = String::new();
                    while let Some(&ch) = chars.peek() {
                        if "()',".contains(ch) || "+-*/%<>=!&|".contains(ch) || ch.is_whitespace() {
                            break;
                        }
                        ident.push(ch);
                        chars.next();
                    }
                    if ident.is_empty() {
                        return Err(format!("unexpected character `{ch}`"));
                    }
                    tokens.push(Token::Ident(ident));
                }
            }
        }
    }
    Ok(tokens)
}

/// Pratt precedence: `||` < `&&` < comparison < additive < multiplicative < unary.
fn precedence(op: &str) -> Option<(u8, u8)> {
    // (left binding power, right binding power)
    Some(match op {
        "||" => (1, 2),
        "&&" => (3, 4),
        "==" | "!=" | "<" | "<=" | ">" | ">=" => (5, 6),
        "+" | "-" => (7, 8),
        "*" | "/" | "%" => (9, 10),
        _ => return None,
    })
}

/// The nesting budget for `(`, unary operators and `NOT`. Expressions are stored in settings and
/// re-parsed on the main thread whenever a grid renders, so a pathological input must fail the
/// parse instead of exhausting the stack (which aborts and cannot be caught).
const EXPR_MAX_DEPTH: usize = 64;

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn rest(&self) -> String {
        let mut text = String::new();
        for token in &self.tokens[self.pos.min(self.tokens.len())..] {
            match token {
                Token::Num(value) => text.push_str(&value.to_string()),
                Token::Str(value) => {
                    text.push('\'');
                    text.push_str(value);
                    text.push('\'');
                }
                Token::Ident(value) => text.push_str(value),
                Token::Op(value) => text.push_str(value),
                Token::LParen => text.push('('),
                Token::RParen => text.push(')'),
                Token::Comma => text.push(','),
            }
        }
        text
    }

    fn parse_expr(&mut self, min_binding: u8) -> Result<Expr, String> {
        self.enter()?;
        let result = self.parse_expr_at_depth(min_binding);
        self.depth -= 1;
        result
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > EXPR_MAX_DEPTH {
            return Err("expression is nested too deeply".to_string());
        }
        Ok(())
    }

    fn parse_expr_at_depth(&mut self, min_binding: u8) -> Result<Expr, String> {
        let mut left = self.parse_unary()?;
        while let Some(Token::Op(op)) = self.peek() {
            let Some((left_power, right_power)) = precedence(op) else {
                break;
            };
            if left_power < min_binding {
                break;
            }
            let op = *op;
            self.pos += 1;
            let right = self.parse_expr(right_power)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        self.enter()?;
        let result = self.parse_unary_at_depth();
        self.depth -= 1;
        result
    }

    fn parse_unary_at_depth(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(Token::Op("-")) => {
                self.pos += 1;
                let expr = self.parse_unary()?;
                // Fold a literal negation so `-1` stays a number, not a tree.
                Ok(match expr {
                    Expr::Num(value) => Expr::Num(-value),
                    other => Expr::Neg(Box::new(other)),
                })
            }
            Some(Token::Op("+")) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(Token::Op("!")) => {
                self.pos += 1;
                Ok(Expr::Not(Box::new(self.parse_unary()?)))
            }
            // `NOT` is a keyword prefix whose operand is a whole comparison (SQL precedence:
            // `NOT` binds weaker than comparisons, stronger than `&&`), so `NOT score == 60`
            // parses as `NOT (score == 60)` and `NOT a && b` as `(NOT a) && b`.
            Some(Token::Ident(name)) if name.eq_ignore_ascii_case("not") => {
                self.pos += 1;
                Ok(Expr::Not(Box::new(self.parse_expr(5)?)))
            }
            _ => self.parse_atom(),
        }
    }

    fn parse_atom(&mut self) -> Result<Expr, String> {
        let Some(token) = self.peek().cloned() else {
            return Err("unexpected end of expression".to_string());
        };
        match token {
            Token::Num(value) => {
                self.pos += 1;
                Ok(Expr::Num(value))
            }
            Token::Str(value) => {
                self.pos += 1;
                Ok(Expr::Str(value))
            }
            Token::LParen => {
                self.pos += 1;
                let expr = self.parse_expr(0)?;
                match self.peek() {
                    Some(Token::RParen) => {
                        self.pos += 1;
                        Ok(expr)
                    }
                    _ => Err("expected `)`".to_string()),
                }
            }
            Token::Ident(name) => {
                self.pos += 1;
                // `true` / `false` / `null` are keywords; anything else followed by `(` is a call.
                if name.eq_ignore_ascii_case("true") {
                    return Ok(Expr::Bool(true));
                }
                if name.eq_ignore_ascii_case("false") {
                    return Ok(Expr::Bool(false));
                }
                if name.eq_ignore_ascii_case("null") {
                    return Ok(Expr::Null);
                }
                if self.peek() == Some(&Token::LParen) {
                    let Some((canonical, min_args, max_args)) = function_id(&name) else {
                        return Err(format!("unknown function `{name}`"));
                    };
                    self.pos += 1; // consume `(`
                    let mut args = Vec::new();
                    if self.peek() == Some(&Token::RParen) {
                        self.pos += 1;
                    } else {
                        loop {
                            if args.len() > u8::MAX as usize {
                                return Err("too many arguments".to_string());
                            }
                            args.push(self.parse_expr(0)?);
                            match self.peek() {
                                Some(Token::Comma) => self.pos += 1,
                                Some(Token::RParen) => {
                                    self.pos += 1;
                                    break;
                                }
                                _ => return Err("expected `,` or `)` in argument list".to_string()),
                            }
                        }
                    }
                    if (args.len() < min_args as usize) || (args.len() > max_args as usize) {
                        return Err(format!(
                            "function `{canonical}` takes {} argument(s), got {}",
                            if min_args == max_args {
                                min_args.to_string()
                            } else if max_args == u8::MAX {
                                format!("at least {min_args}")
                            } else {
                                format!("{min_args} to {max_args}")
                            },
                            args.len()
                        ));
                    }
                    return Ok(Expr::Call(canonical, args));
                }
                Ok(Expr::Column(name))
            }
            Token::Op(op) => Err(format!("unexpected operator `{op}`")),
            Token::RParen | Token::Comma => Err("unexpected punctuation".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn row<'a>(pairs: &'a [(&'a str, CellValue)]) -> impl Fn(&str) -> Option<CellValue> + 'a {
        let map: BTreeMap<String, CellValue> = pairs
            .iter()
            .map(|(name, value)| (name.to_lowercase(), value.clone()))
            .collect();
        move |name| map.get(&name.to_lowercase()).cloned()
    }

    fn eval_text(expression: &str, pairs: &[(&str, CellValue)]) -> String {
        let expr = VirtualExpr::parse(expression).expect("parse");
        expr.eval(&row(pairs)).as_display()
    }

    #[test]
    fn parses_and_evaluates_arithmetic_over_columns() {
        let price = CellValue::Float(9.5);
        let quantity = CellValue::Int(4);
        assert_eq!(
            eval_text(
                "price * quantity",
                &[("Price", price.clone()), ("quantity", quantity.clone())],
            ),
            "38"
        );
        assert_eq!(
            eval_text("quantity + 2 - 1", &[("quantity", quantity.clone())]),
            "5"
        );
        assert_eq!(eval_text("(price + 0.5) / 2", &[("price", price)]), "5");
        // Unary minus folds into the literal; % stays a float operation.
        assert_eq!(eval_text("-2 * 3", &[]), "-6");
        assert_eq!(eval_text("7 % 3", &[]), "1");
        // Division by zero degrades to NULL, never panics.
        assert_eq!(eval_text("1 / 0", &[]), "NULL");
        // Unknown columns read as NULL and NULL propagates.
        assert_eq!(eval_text("missing + 1", &[]), "NULL");
    }

    #[test]
    fn concatenates_text_and_formats_numbers() {
        let name = CellValue::Text("Rust".to_string());
        assert_eq!(eval_text("name + ' x'", &[("name", name)]), "Rust x");
        assert_eq!(eval_text("'a' + 1", &[]), "a1");
        // CONCAT skips NULLs like MySQL.
        assert_eq!(eval_text("CONCAT('a', null, 'b')", &[]), "ab");
    }

    #[test]
    fn compares_and_uses_three_valued_logic() {
        let score = CellValue::Int(72);
        assert_eq!(
            eval_text("score >= 60", &[("score", score.clone())]),
            "true"
        );
        assert_eq!(
            eval_text(
                "IF(score >= 60, '及格', '不及格')",
                &[("score", score.clone())]
            ),
            "及格"
        );
        assert_eq!(
            eval_text("score >= 60 && score < 90", &[("score", score.clone())]),
            "true"
        );
        assert_eq!(
            eval_text("NOT (score >= 60)", &[("score", score.clone())]),
            "false"
        );
        // NULL comparisons stay NULL, and `||`/`&&` follow SQL three-valued logic.
        assert_eq!(eval_text("missing == 1", &[]), "NULL");
        assert_eq!(eval_text("false && missing", &[]), "false");
        assert_eq!(eval_text("true || missing", &[]), "true");
        // Text compares as text, not as its numeric prefix.
        assert_eq!(eval_text("'b' > 'a'", &[]), "true");
        assert_eq!(eval_text("'10' < '9'", &[]), "true");
    }

    #[test]
    fn supports_the_function_subset() {
        let name = CellValue::Text(" DBeaver ".to_string());
        assert_eq!(
            eval_text("LOWER(TRIM(name))", &[("name", name.clone())]),
            "dbeaver"
        );
        assert_eq!(
            eval_text("UPPER(name)", &[("name", name.clone())]),
            " DBEAVER "
        );
        assert_eq!(eval_text("LENGTH(name)", &[("name", name.clone())]), "9");
        assert_eq!(
            eval_text("SUBSTR(name, 2, 3)", &[("name", name.clone())]),
            "DBe"
        );
        assert_eq!(
            eval_text("REPLACE(name, ' ', '_')", &[("name", name.clone())]),
            "_DBeaver_"
        );
        assert_eq!(
            eval_text("CONTAINS(name, 'Bea')", &[("name", name)]),
            "true"
        );
        assert_eq!(eval_text("ROUND(3.14159, 2)", &[]), "3.14");
        assert_eq!(eval_text("ABS(-4)", &[]), "4");
        assert_eq!(eval_text("FLOOR(2.7)", &[]), "2");
        assert_eq!(eval_text("CEIL(2.1)", &[]), "3");
        assert_eq!(eval_text("MIN(3, 1, 2)", &[]), "1");
        assert_eq!(eval_text("MAX(3, 1, 2)", &[]), "3");
        // COALESCE picks the first non-NULL, IFNULL is its two-argument form.
        assert_eq!(eval_text("COALESCE(missing, 0)", &[]), "0");
        assert_eq!(eval_text("IFNULL(missing, 'fallback')", &[]), "fallback");
    }

    #[test]
    fn parse_errors_name_the_problem() {
        assert!(VirtualExpr::parse("1 +").is_err());
        assert!(VirtualExpr::parse("'unterminated").is_err());
        assert!(VirtualExpr::parse("NOPE(1)").is_err());
        assert!(VirtualExpr::parse("ROUND(1, 2, 3)").is_err());
        assert!(VirtualExpr::parse("1 2").is_err());
        let referenced = VirtualExpr::parse("LOWER(name) + zip * 1").expect("parse");
        assert_eq!(referenced.referenced_columns(), ["name", "zip"]);
    }

    #[test]
    fn deeply_nested_expressions_fail_the_parse_instead_of_the_stack() {
        // Expressions persist in settings and are re-parsed per grid render, so every recursion
        // shape (`(` groups, unary runs, `NOT` chains) must hit the depth budget with an error,
        // never a stack overflow.
        let parens = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        assert!(
            VirtualExpr::parse(&parens)
                .err()
                .is_some_and(|e| e.contains("too deeply"))
        );
        assert!(VirtualExpr::parse(&format!("{}1", "-".repeat(200))).is_err());
        assert!(VirtualExpr::parse(&format!("{}1", "NOT ".repeat(200))).is_err());
        // A realistic nesting depth keeps parsing.
        let modest = format!("{}1{}", "(".repeat(20), ")".repeat(20));
        assert!(VirtualExpr::parse(&modest).is_ok());
    }

    #[test]
    fn null_semantics_match_the_dialect() {
        // NULL arithmetic and ordering stay NULL; `== NULL` never equals.
        assert_eq!(eval_text("missing * 2", &[]), "NULL");
        assert_eq!(eval_text("IF(missing, 1, 2)", &[]), "2");
        // Booleans are numbers when mixed into arithmetic.
        assert_eq!(
            eval_text("flag + 1", &[("flag", CellValue::Bool(true))]),
            "2"
        );
        // Numeric-looking text participates in arithmetic.
        assert_eq!(
            eval_text("text * 2", &[("text", CellValue::Text("21".to_string()))]),
            "42"
        );
        // Concatenation propagates NULL instead of spelling it out.
        assert_eq!(
            eval_text("name + ' x'", &[("name", CellValue::Null)]),
            "NULL"
        );
        assert_eq!(eval_text("'a' + missing", &[]), "NULL");
    }

    #[test]
    fn leading_dot_numbers_and_not_precedence() {
        let price = CellValue::Float(9.5);
        // `.5` is a number, not a column reference.
        assert_eq!(eval_text("price * .5", &[("price", price.clone())]), "4.75");
        assert_eq!(eval_text(".5 + .25", &[]), "0.75");
        // `NOT` owns the whole comparison on its right.
        let score = CellValue::Int(72);
        assert_eq!(
            eval_text("NOT score == 60", &[("score", score.clone())]),
            "true"
        );
        assert_eq!(
            eval_text("NOT score == 72", &[("score", score.clone())]),
            "false"
        );
        // ...but sits above `&&`, so its operand stays the comparison.
        assert_eq!(
            eval_text("NOT score == 60 && true", &[("score", score)]),
            "true"
        );
    }

    #[test]
    fn min_max_compare_texts_and_skip_mixed_pairs() {
        assert_eq!(eval_text("MAX('a', 'b')", &[]), "b");
        assert_eq!(eval_text("MIN('b', 'a')", &[]), "a");
        // A text/number pair is not comparable; neither side wins, in either order.
        assert_eq!(eval_text("MIN('a', 3)", &[]), "a");
        assert_eq!(eval_text("MIN(3, 'a')", &[]), "3");
        // NULLs are skipped like everywhere else.
        assert_eq!(eval_text("MIN(missing, 5)", &[]), "5");
    }
}
