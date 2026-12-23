//! `QUERY(data, query, [headers])`: the query language of the function of this name in other
//! spreadsheets. It is not SQL. Columns are the letters of the range (`A`, `B`), or `Col1`,
//! `Col2` for an array.
//!
//! `pivot` is not supported; it gives an error that says so. `format` is accepted and has no
//! effect, since the result is values.

use std::collections::HashMap;

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use regex::Regex;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use regex_lite::Regex;

use chrono::{Datelike, Timelike};

use super::{fail, Table};
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
        utils::column_to_number,
    },
    formatter::dates::{date_to_serial_number, from_excel_date},
    functions::{
        date_and_time::parse_time_of_day,
        spill_functions::{row_key, sort_key_cmp, CellKey},
    },
    model::Model,
};

/// How deep an expression may nest.
const MOST_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// A word: a keyword, a function or a column.
    Word(String),
    /// A name in backquotes: always a column.
    Quoted(String),
    Text(String),
    Number(f64),
    Sign(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Total {
    Sum,
    Avg,
    Count,
    Max,
    Min,
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Column(usize),
    Value(Literal),
    Total(Total, Box<Expr>),
    Call(&'static str, Vec<Expr>),
    /// An operator with its two sides.
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    IsNull(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
enum Literal {
    Number(f64),
    Text(String),
    Flag(bool),
}

#[derive(Default)]
struct Query {
    /// Empty for every column.
    select: Vec<Expr>,
    filter: Option<Expr>,
    group: Vec<Expr>,
    order: Vec<(Expr, bool)>,
    limit: Option<usize>,
    offset: usize,
    labels: Vec<(Expr, String)>,
}

const SIGNS: [&str; 13] = ["<=", ">=", "<>", "!=", "(", ")", ",", "*", "+", "-", "/", "<", ">"];
const FUNCTIONS: [&str; 15] = [
    "upper", "lower", "year", "month", "day", "hour", "minute", "second", "quarter", "dayofweek",
    "abs", "todate", "datediff", "now", "millisecond",
];

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = &rest[c.len_utf8()..];
        } else if matches!(c, '\'' | '"' | '`') {
            let body = &rest[1..];
            let end = body.find(c).ok_or_else(|| format!("a {c} is not closed"))?;
            let inside = body[..end].to_string();
            out.push(if c == '`' { Token::Quoted(inside) } else { Token::Text(inside) });
            rest = &body[end + 1..];
        } else if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|d: char| d.is_ascii_digit())) {
            let end = rest
                .find(|d: char| !(d.is_ascii_digit() || d == '.'))
                .unwrap_or(rest.len());
            let n = rest[..end].parse().map_err(|_| format!("{} is not a number", &rest[..end]))?;
            out.push(Token::Number(n));
            rest = &rest[end..];
        } else if c.is_alphabetic() || c == '_' {
            let end = rest.find(|d: char| !(d.is_alphanumeric() || d == '_')).unwrap_or(rest.len());
            out.push(Token::Word(rest[..end].to_string()));
            rest = &rest[end..];
        } else if let Some(sign) = SIGNS.iter().find(|s| rest.starts_with(**s)) {
            out.push(Token::Sign(sign));
            rest = &rest[sign.len()..];
        } else if c == '=' {
            out.push(Token::Sign("="));
            rest = &rest[1..];
        } else {
            return Err(format!("{c} is not expected"));
        }
    }
    Ok(out)
}

struct Reader {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    /// The letters' column number of the first column, if the data is a range.
    first: Option<i32>,
    width: usize,
}

impl Reader {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn is_word(&self, ahead: usize, word: &str) -> bool {
        matches!(self.tokens.get(self.at + ahead), Some(Token::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn word(&mut self, word: &str) -> bool {
        let found = self.is_word(0, word);
        if found {
            self.at += 1;
        }
        found
    }

    /// Two words, like `order by`.
    fn words(&mut self, first: &str, second: &str) -> bool {
        let found = self.is_word(0, first) && self.is_word(1, second);
        if found {
            self.at += 2;
        }
        found
    }

    fn sign(&mut self, sign: &str) -> bool {
        let found = matches!(self.peek(), Some(Token::Sign(s)) if *s == sign);
        if found {
            self.at += 1;
        }
        found
    }

    fn need(&mut self, sign: &str) -> Result<(), String> {
        if self.sign(sign) {
            Ok(())
        } else {
            Err(format!("{sign} is missing"))
        }
    }

    fn text(&mut self) -> Result<String, String> {
        match self.peek().cloned() {
            Some(Token::Text(s)) => {
                self.at += 1;
                Ok(s)
            }
            _ => Err("a text in quotes is missing".to_string()),
        }
    }

    fn count(&mut self) -> Result<usize, String> {
        match self.peek() {
            Some(Token::Number(n)) if n.fract() == 0.0 => {
                let n = *n as usize;
                self.at += 1;
                Ok(n)
            }
            _ => Err("a whole number is missing".to_string()),
        }
    }

    fn column(&self, name: &str) -> Option<usize> {
        let place = if let Some(n) = name.strip_prefix("Col") {
            n.parse::<usize>().ok()?.checked_sub(1)?
        } else {
            if name.len() > 3 || !name.bytes().all(|b| b.is_ascii_uppercase()) {
                return None;
            }
            let number = column_to_number(name).ok()?;
            usize::try_from(number - self.first?).ok()?
        };
        (place < self.width).then_some(place)
    }

    fn list(&mut self) -> Result<Vec<Expr>, String> {
        let mut out = vec![self.expression()?];
        while self.sign(",") {
            out.push(self.expression()?);
        }
        Ok(out)
    }

    fn query(&mut self) -> Result<Query, String> {
        let mut q = Query::default();
        if self.word("select") && !self.sign("*") {
            q.select = self.list()?;
        }
        if self.word("where") {
            q.filter = Some(self.expression()?);
        }
        if self.words("group", "by") {
            q.group = self.list()?;
        }
        if self.word("pivot") {
            return Err("pivot is not supported; use PIVOTBY".to_string());
        }
        if self.words("order", "by") {
            loop {
                let by = self.expression()?;
                let descending = self.word("desc");
                if !descending {
                    self.word("asc");
                }
                q.order.push((by, !descending));
                if !self.sign(",") {
                    break;
                }
            }
        }
        if self.word("skipping") {
            return Err("skipping is not supported".to_string());
        }
        if self.word("limit") {
            q.limit = Some(self.count()?);
        }
        if self.word("offset") {
            q.offset = self.count()?;
        }
        if self.word("label") {
            loop {
                let of = self.expression()?;
                q.labels.push((of, self.text()?));
                if !self.sign(",") {
                    break;
                }
            }
        }
        if self.word("format") {
            loop {
                self.expression()?;
                self.text()?;
                if !self.sign(",") {
                    break;
                }
            }
        }
        if self.word("options") {
            while self.word("no_format") || self.word("no_values") {}
        }
        match self.peek() {
            None => Ok(q),
            Some(Token::Word(w) | Token::Quoted(w) | Token::Text(w)) => Err(format!("{w} is not expected here")),
            Some(Token::Number(n)) => Err(format!("{n} is not expected here")),
            Some(Token::Sign(s)) => Err(format!("{s} is not expected here")),
        }
    }

    fn expression(&mut self) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return Err("the query nests too deep".to_string());
        }
        let mut left = self.both()?;
        while self.word("or") {
            left = Expr::Binary("or", Box::new(left), Box::new(self.both()?));
        }
        self.depth -= 1;
        Ok(left)
    }

    fn both(&mut self) -> Result<Expr, String> {
        let mut left = self.negation()?;
        while self.word("and") {
            left = Expr::Binary("and", Box::new(left), Box::new(self.negation()?));
        }
        Ok(left)
    }

    fn negation(&mut self) -> Result<Expr, String> {
        let mut times = 0;
        while self.word("not") {
            times += 1;
        }
        let of = self.comparison()?;
        Ok(if times % 2 == 1 { Expr::Not(Box::new(of)) } else { of })
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let left = self.sum()?;
        if self.word("is") {
            let not = self.word("not");
            if !self.word("null") {
                return Err("null is missing after is".to_string());
            }
            let is = Expr::IsNull(Box::new(left));
            return Ok(if not { Expr::Not(Box::new(is)) } else { is });
        }
        let operator = if self.words("starts", "with") {
            "starts"
        } else if self.words("ends", "with") {
            "ends"
        } else if let Some(o) =
            ["contains", "matches", "like"].into_iter().find(|w| self.is_word(0, w))
        {
            self.at += 1;
            o
        } else if self.sign("<>") || self.sign("!=") {
            "<>"
        } else if let Some(o) = ["<=", ">=", "<", ">", "="]
            .into_iter()
            .find(|s| matches!(self.peek(), Some(Token::Sign(t)) if t == s))
        {
            self.at += 1;
            o
        } else {
            return Ok(left);
        };
        Ok(Expr::Binary(operator, Box::new(left), Box::new(self.sum()?)))
    }

    fn sum(&mut self) -> Result<Expr, String> {
        let mut left = self.product()?;
        loop {
            let operator = if self.sign("+") {
                "+"
            } else if self.sign("-") {
                "-"
            } else {
                return Ok(left);
            };
            left = Expr::Binary(operator, Box::new(left), Box::new(self.product()?));
        }
    }

    fn product(&mut self) -> Result<Expr, String> {
        let mut left = self.single()?;
        loop {
            let operator = if self.sign("*") {
                "*"
            } else if self.sign("/") {
                "/"
            } else {
                return Ok(left);
            };
            left = Expr::Binary(operator, Box::new(left), Box::new(self.single()?));
        }
    }

    fn single(&mut self) -> Result<Expr, String> {
        if self.sign("(") {
            let inside = self.expression()?;
            self.need(")")?;
            return Ok(inside);
        }
        if self.sign("-") {
            let zero = Box::new(Expr::Value(Literal::Number(0.0)));
            self.depth += 1;
            if self.depth > MOST_DEPTH {
                return Err("the query nests too deep".to_string());
            }
            let of = self.single()?;
            self.depth -= 1;
            return Ok(Expr::Binary("-", zero, Box::new(of)));
        }
        let token = self.peek().cloned().ok_or("the query ends too early")?;
        self.at += 1;
        match token {
            Token::Number(n) => Ok(Expr::Value(Literal::Number(n))),
            Token::Text(s) => Ok(Expr::Value(Literal::Text(s))),
            Token::Quoted(name) => {
                self.column(&name).map(Expr::Column).ok_or_else(|| format!("there is no column {name}"))
            }
            Token::Sign(s) => Err(format!("{s} is not expected here")),
            Token::Word(name) => self.named(&name),
        }
    }

    fn named(&mut self, name: &str) -> Result<Expr, String> {
        let lower = name.to_lowercase();
        if self.sign("(") {
            let total = match lower.as_str() {
                "sum" => Some(Total::Sum),
                "avg" => Some(Total::Avg),
                "count" => Some(Total::Count),
                "max" => Some(Total::Max),
                "min" => Some(Total::Min),
                _ => None,
            };
            let args = if self.sign(")") {
                Vec::new()
            } else {
                let args = self.list()?;
                self.need(")")?;
                args
            };
            if let Some(total) = total {
                let [of] = <[Expr; 1]>::try_from(args).map_err(|_| format!("{lower} takes one column"))?;
                if has_total(&of) {
                    return Err("a total of a total is not possible".to_string());
                }
                return Ok(Expr::Total(total, Box::new(of)));
            }
            let function = FUNCTIONS
                .iter()
                .find(|f| **f == lower)
                .ok_or_else(|| format!("there is no function {name}"))?;
            let takes = match *function {
                "datediff" => 2,
                "now" => 0,
                _ => 1,
            };
            if args.len() != takes {
                return Err(format!("{lower} takes {takes} arguments"));
            }
            return Ok(Expr::Call(function, args));
        }
        match lower.as_str() {
            "true" => return Ok(Expr::Value(Literal::Flag(true))),
            "false" => return Ok(Expr::Value(Literal::Flag(false))),
            "date" | "datetime" | "timestamp" | "timeofday"
                if matches!(self.peek(), Some(Token::Text(_))) =>
            {
                let text = self.text()?;
                let n = date_literal(&lower, &text).ok_or_else(|| format!("{text} is not a {lower}"))?;
                return Ok(Expr::Value(Literal::Number(n)));
            }
            _ => {}
        }
        self.column(name).map(Expr::Column).ok_or_else(|| format!("there is no column {name}"))
    }
}

fn date_literal(kind: &str, text: &str) -> Option<f64> {
    if kind == "timeofday" {
        return parse_time_of_day(text);
    }
    let (date, time) = text.split_once(' ').unwrap_or((text, ""));
    let mut parts = date.split('-').map(|p| p.parse::<i32>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
    }
    let serial =
        date_to_serial_number(u32::try_from(day).ok()?, u32::try_from(month).ok()?, year).ok()?;
    let time = if time.is_empty() { 0.0 } else { parse_time_of_day(time)? };
    Some(f64::from(serial) + time)
}

fn has_total(e: &Expr) -> bool {
    match e {
        Expr::Total(..) => true,
        Expr::Column(_) | Expr::Value(_) => false,
        Expr::Call(_, args) => args.iter().any(has_total),
        Expr::Binary(_, a, b) => has_total(a) || has_total(b),
        Expr::Not(a) | Expr::IsNull(a) => has_total(a),
    }
}

/// Whether an expression has one value for each group: it is made of totals, constants and what
/// is grouped by.
fn settled(e: &Expr, group: &[Expr]) -> bool {
    if group.contains(e) {
        return true;
    }
    match e {
        Expr::Total(..) | Expr::Value(_) => true,
        Expr::Column(_) => false,
        Expr::Call(_, args) => args.iter().all(|a| settled(a, group)),
        Expr::Binary(_, a, b) => settled(a, group) && settled(b, group),
        Expr::Not(a) | Expr::IsNull(a) => settled(a, group),
    }
}

/// The name a column of the result has if the query gives none.
fn default_label(e: &Expr, names: &[String]) -> String {
    match e {
        Expr::Column(c) => names[*c].clone(),
        Expr::Value(Literal::Number(n)) => format!("{n}"),
        Expr::Value(Literal::Text(s)) => format!("\"{s}\""),
        Expr::Value(Literal::Flag(b)) => format!("{b}"),
        Expr::Total(total, of) => {
            let name = match total {
                Total::Sum => "sum",
                Total::Avg => "avg",
                Total::Count => "count",
                Total::Max => "max",
                Total::Min => "min",
            };
            format!("{name} {}", default_label(of, names)).trim_end().to_string()
        }
        Expr::Call(name, args) => {
            let args: Vec<String> = args.iter().map(|a| default_label(a, names)).collect();
            format!("{name}({})", args.join(", "))
        }
        Expr::Binary(o, a, b) => {
            format!("{}{o}{}", default_label(a, names), default_label(b, names))
        }
        Expr::Not(a) | Expr::IsNull(a) => default_label(a, names),
    }
}

fn truth(v: &ArrayNode) -> bool {
    matches!(v, ArrayNode::Boolean(true))
}

/// The regular expressions of a query, each made once.
type Patterns = HashMap<String, Option<Regex>>;

fn matches_pattern(patterns: &mut Patterns, pattern: String, text: &str) -> bool {
    // Patterns can come from the cells of a column, each its own
    if patterns.len() > 100 {
        patterns.clear();
    }
    patterns
        .entry(pattern)
        .or_insert_with_key(|p| Regex::new(p).ok())
        .as_ref()
        .is_some_and(|re| re.is_match(text))
}

fn compare(operator: &str, a: &ArrayNode, b: &ArrayNode, patterns: &mut Patterns) -> bool {
    use std::cmp::Ordering;
    let order = match (a, b) {
        (ArrayNode::Number(x), ArrayNode::Number(y)) => x.partial_cmp(y),
        (ArrayNode::String(x), ArrayNode::String(y)) => match operator {
            "contains" => return x.contains(y.as_str()),
            "starts" => return x.starts_with(y.as_str()),
            "ends" => return x.ends_with(y.as_str()),
            "matches" => return matches_pattern(patterns, format!("^(?:{y})$"), x),
            "like" => {
                let mut pattern = String::from("(?s)^");
                for c in y.chars() {
                    match c {
                        '%' => pattern.push_str(".*"),
                        '_' => pattern.push('.'),
                        c => pattern.push_str(&regex_escape(c)),
                    }
                }
                pattern.push('$');
                return matches_pattern(patterns, pattern, x);
            }
            _ => Some(x.cmp(y)),
        },
        (ArrayNode::Boolean(x), ArrayNode::Boolean(y)) => Some(x.cmp(y)),
        // Two kinds of values are never equal, and nothing compares with an empty one
        (ArrayNode::Empty, _) | (_, ArrayNode::Empty) => return false,
        _ => return operator == "<>",
    };
    match (operator, order) {
        ("=", Some(o)) => o == Ordering::Equal,
        ("<>", Some(o)) => o != Ordering::Equal,
        ("<", Some(o)) => o == Ordering::Less,
        ("<=", Some(o)) => o != Ordering::Greater,
        (">", Some(o)) => o == Ordering::Greater,
        (">=", Some(o)) => o != Ordering::Less,
        _ => false,
    }
}

fn regex_escape(c: char) -> String {
    if c.is_alphanumeric() || c.is_whitespace() {
        c.to_string()
    } else {
        format!("\\u{{{:x}}}", c as u32)
    }
}

fn call(name: &str, args: &[ArrayNode], now: f64) -> ArrayNode {
    let number = |v: Option<&ArrayNode>| match v {
        Some(ArrayNode::Number(n)) => Some(*n),
        _ => None,
    };
    if name == "now" {
        return ArrayNode::Number(now);
    }
    if let (Some(ArrayNode::String(s)), "upper" | "lower") = (args.first(), name) {
        return ArrayNode::String(if name == "upper" { s.to_uppercase() } else { s.to_lowercase() });
    }
    let Some(n) = number(args.first()) else {
        return ArrayNode::Empty;
    };
    let result = match name {
        "abs" => Some(n.abs()),
        "todate" => Some(n.floor()),
        "datediff" => number(args.get(1)).map(|m| n.floor() - m.floor()),
        "year" | "month" | "day" | "quarter" | "dayofweek" => {
            from_excel_date(n.floor() as i64).ok().map(|d| match name {
                "year" => f64::from(d.year()),
                // January is 0 in this language
                "month" => f64::from(d.month0()),
                "day" => f64::from(d.day()),
                "quarter" => f64::from(d.month0() / 3 + 1),
                _ => f64::from(d.weekday().num_days_from_sunday() + 1),
            })
        }
        "hour" | "minute" | "second" | "millisecond" => {
            let ms = ((n - n.floor()) * 86_400_000.0).round() as u32 % 86_400_000;
            chrono::NaiveTime::from_num_seconds_from_midnight_opt(ms / 1000, 0).map(|t| match name {
                "hour" => f64::from(t.hour()),
                "minute" => f64::from(t.minute()),
                "second" => f64::from(t.second()),
                _ => f64::from(ms % 1000),
            })
        }
        _ => None,
    };
    result.map_or(ArrayNode::Empty, ArrayNode::Number)
}

struct Run<'t> {
    data: &'t Table,
    now: f64,
    patterns: Patterns,
}

impl Run<'_> {
    /// The value of an expression for some rows: one row, or those of a group.
    fn value(&mut self, e: &Expr, rows: &[usize]) -> ArrayNode {
        match e {
            Expr::Column(c) => match rows.first() {
                Some(row) => self.data[*row][*c].clone(),
                None => ArrayNode::Empty,
            },
            Expr::Value(Literal::Number(n)) => ArrayNode::Number(*n),
            Expr::Value(Literal::Text(s)) => ArrayNode::String(s.clone()),
            Expr::Value(Literal::Flag(b)) => ArrayNode::Boolean(*b),
            Expr::Total(total, of) => {
                let values: Vec<ArrayNode> = rows
                    .iter()
                    .map(|r| self.value(of, std::slice::from_ref(r)))
                    .filter(|v| !matches!(v, ArrayNode::Empty))
                    .collect();
                let sum = |values: &[ArrayNode]| {
                    values
                        .iter()
                        .map(|v| if let ArrayNode::Number(n) = v { *n } else { 0.0 })
                        .sum::<f64>()
                };
                let cell = CellReferenceIndex { sheet: 0, row: 1, column: 1 };
                let by = |a: &ArrayNode, b: &ArrayNode| sort_key_cmp(a, b, true, cell);
                match total {
                    Total::Count => ArrayNode::Number(values.len() as f64),
                    _ if values.is_empty() => ArrayNode::Empty,
                    Total::Sum => ArrayNode::Number(sum(&values)),
                    Total::Avg => ArrayNode::Number(sum(&values) / values.len() as f64),
                    Total::Max => values.into_iter().max_by(by).unwrap_or(ArrayNode::Empty),
                    Total::Min => values.into_iter().min_by(by).unwrap_or(ArrayNode::Empty),
                }
            }
            Expr::Call(name, args) => {
                let args: Vec<ArrayNode> = args.iter().map(|a| self.value(a, rows)).collect();
                call(name, &args, self.now)
            }
            Expr::Not(of) => ArrayNode::Boolean(!truth(&self.value(of, rows))),
            Expr::IsNull(of) => ArrayNode::Boolean(matches!(self.value(of, rows), ArrayNode::Empty)),
            Expr::Binary("and", a, b) => {
                ArrayNode::Boolean(truth(&self.value(a, rows)) && truth(&self.value(b, rows)))
            }
            Expr::Binary("or", a, b) => {
                ArrayNode::Boolean(truth(&self.value(a, rows)) || truth(&self.value(b, rows)))
            }
            Expr::Binary(operator, a, b) => {
                let (a, b) = (self.value(a, rows), self.value(b, rows));
                if !matches!(*operator, "+" | "-" | "*" | "/") {
                    return ArrayNode::Boolean(compare(operator, &a, &b, &mut self.patterns));
                }
                let (ArrayNode::Number(a), ArrayNode::Number(b)) = (a, b) else {
                    return ArrayNode::Empty;
                };
                let n = match *operator {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ => a / b,
                };
                if n.is_finite() { ArrayNode::Number(n) } else { ArrayNode::Empty }
            }
        }
    }
}

/// How many header rows the data seems to have: one, if the first row is all text and a column
/// below it is not.
fn guess_headers(table: &Table) -> usize {
    let Some((first, rest)) = table.split_first() else {
        return 0;
    };
    let text = first.iter().all(|v| matches!(v, ArrayNode::String(_) | ArrayNode::Empty));
    let other = rest
        .iter()
        .flatten()
        .any(|v| matches!(v, ArrayNode::Number(_) | ArrayNode::Boolean(_)));
    usize::from(text && other)
}

/// A column holds one kind of value, that of most of its cells. The others count as empty.
fn keep_one_kind(table: &mut Table, column: usize) {
    let kind = |v: &ArrayNode| match v {
        ArrayNode::Number(_) => Some(0),
        ArrayNode::String(_) => Some(1),
        ArrayNode::Boolean(_) => Some(2),
        ArrayNode::Error(_) | ArrayNode::Empty => None,
    };
    let mut counts = [0usize; 3];
    for row in table.iter() {
        if let Some(k) = kind(&row[column]) {
            counts[k] += 1;
        }
    }
    let most = counts.iter().copied().max().unwrap_or(0);
    let kept = counts.iter().position(|c| *c == most);
    for row in table.iter_mut() {
        if kind(&row[column]) != kept {
            row[column] = ArrayNode::Empty;
        }
    }
}

fn answer(mut table: Table, query: &Query, headers: usize, now: f64, cell: CellReferenceIndex) -> Result<Table, (Error, String)> {
    let bad = |why: &str| (Error::VALUE, why.to_string());
    let width = table[0].len();
    let rest = table.split_off(headers.min(table.len()));
    let names: Vec<String> = (0..width)
        .map(|c| {
            let parts: Vec<String> = table
                .iter()
                .filter_map(|r| crate::cast::array_node_to_string(&r[c]).ok())
                .filter(|s| !s.is_empty())
                .collect();
            parts.join(" ")
        })
        .collect();
    let mut data = rest;
    for column in 0..width {
        keep_one_kind(&mut data, column);
    }
    let every: Vec<Expr> = (0..width).map(Expr::Column).collect();
    let select = if query.select.is_empty() { &every } else { &query.select };
    let grouped = !query.group.is_empty()
        || select.iter().any(has_total)
        || query.order.iter().any(|(e, _)| has_total(e));
    if query.group.iter().any(has_total) || query.filter.as_ref().is_some_and(has_total) {
        return Err(bad("where and group by cannot use totals"));
    }
    if grouped
        && !select.iter().chain(query.order.iter().map(|(e, _)| e)).all(|e| settled(e, &query.group))
    {
        return Err(bad("with totals, every other column must be in group by"));
    }

    let mut run = Run { data: &data, now, patterns: HashMap::new() };
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for i in 0..data.len() {
        if query.filter.as_ref().is_none_or(|f| truth(&run.value(f, &[i]))) {
            rows.push(vec![i]);
        }
    }
    if grouped {
        let mut places: HashMap<Vec<CellKey>, usize> = HashMap::new();
        let mut groups: Vec<(Vec<ArrayNode>, Vec<usize>)> = Vec::new();
        for row in rows.into_iter().flatten() {
            let key: Vec<ArrayNode> = query.group.iter().map(|e| run.value(e, &[row])).collect();
            let place = *places.entry(row_key(&key)).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[place].1.push(row);
        }
        // Groups come in the order of what they are grouped by
        groups.sort_by(|a, b| in_order(&a.0, &b.0, &vec![true; a.0.len()], cell));
        rows = groups.into_iter().map(|g| g.1).collect();
    }
    if !query.order.is_empty() {
        let directions: Vec<bool> = query.order.iter().map(|o| o.1).collect();
        let mut keyed: Vec<(Vec<ArrayNode>, Vec<usize>)> = rows
            .into_iter()
            .map(|r| (query.order.iter().map(|(e, _)| run.value(e, &r)).collect(), r))
            .collect();
        keyed.sort_by(|a, b| in_order(&a.0, &b.0, &directions, cell));
        rows = keyed.into_iter().map(|k| k.1).collect();
    }
    let rows = rows.iter().skip(query.offset).take(query.limit.unwrap_or(usize::MAX));
    let mut result: Table = Vec::new();
    let labels: Vec<String> = select
        .iter()
        .map(|e| match query.labels.iter().find(|(of, _)| of == e) {
            Some((_, label)) => label.clone(),
            None => default_label(e, &names),
        })
        .collect();
    if labels.iter().any(|l| !l.is_empty()) {
        result.push(labels.into_iter().map(ArrayNode::String).collect());
    }
    for row in rows {
        result.push(select.iter().map(|e| run.value(e, row)).collect());
    }
    if result.is_empty() {
        return Err((Error::NA, "The query has no result".to_string()));
    }
    Ok(result)
}

/// Compares two lists of keys. Empty values come first, as in the language.
fn in_order(a: &[ArrayNode], b: &[ArrayNode], ascending: &[bool], cell: CellReferenceIndex) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for ((a, b), ascending) in a.iter().zip(b).zip(ascending) {
        let order = match (a, b) {
            (ArrayNode::Empty, ArrayNode::Empty) => Ordering::Equal,
            (ArrayNode::Empty, _) => Ordering::Less,
            (_, ArrayNode::Empty) => Ordering::Greater,
            (a, b) => sort_key_cmp(a, b, true, cell),
        };
        if order.is_ne() {
            return if *ascending { order } else { order.reverse() };
        }
    }
    Ordering::Equal
}

impl<'a> Model<'a> {
    pub(super) fn fn_query(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(2..=3).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let data = self.evaluate_node_in_context(&args[0], cell);
        let first = match (&data, &args[0]) {
            (CalcResult::Range { left, .. }, _) => Some(left.column),
            (_, Node::ReferenceKind { absolute_column, column, .. }) => {
                Some(if *absolute_column { *column } else { column + cell.column })
            }
            _ => None,
        };
        let table = match data {
            CalcResult::EmptyCell => vec![vec![ArrayNode::Empty]],
            data => match self.result_to_array(data, cell) {
                Ok(t) => t,
                Err(e) => return e,
            },
        };
        let text = match self.get_string(&args[1], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let headers = match self.whole(args, 2, -1, cell) {
            Ok(n) if n < 0 => guess_headers(&table),
            Ok(n) => n as usize,
            Err(e) => return e,
        };
        let width = table.first().map_or(0, |r| r.len());
        if width == 0 {
            return fail(Error::NA, cell, "There is no data");
        }
        let query = tokens(&text).and_then(|tokens| {
            Reader { tokens, at: 0, depth: 0, first, width }.query()
        });
        let query = match query {
            Ok(q) => q,
            Err(why) => return CalcResult::new_error(Error::VALUE, cell, format!("QUERY: {why}")),
        };
        let now = match self.evaluate_function(&crate::functions::Function::Now, &[], cell) {
            CalcResult::Number(n) => n,
            _ => 0.0,
        };
        match answer(table, &query, headers, now, cell) {
            Ok(result) => self.array_result(result, cell),
            Err((error, why)) => CalcResult::new_error(error, cell, format!("QUERY: {why}")),
        }
    }
}
