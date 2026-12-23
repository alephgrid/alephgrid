//! `FILTERXML(xml, xpath)`, with a small XML reader and the part of XPath 1.0 that is used on
//! the text of a cell.
//!
//! The reader takes no document type: no entities but the five of XML itself, nothing read from
//! elsewhere, nothing that grows. The size of the text and the work of a path are limited.

use std::collections::HashMap;

use super::{fail, node_to_result};
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    model::Model,
    number_format::parse_finite_number,
};

const MOST_BYTES: usize = 4_000_000;
const MOST_DEPTH: usize = 256;
/// Nodes looked at by one path.
const MOST_WORK: usize = 3_000_000;
const MOST_NESTING: usize = 48;

#[derive(Debug, PartialEq)]
enum Kind {
    Root,
    Element(String),
    Attribute(String, String),
    Text(String),
}

#[derive(Debug)]
struct Item {
    kind: Kind,
    parent: usize,
    attributes: Vec<usize>,
    children: Vec<usize>,
}

/// The nodes in the order of the document; the root is 0.
#[derive(Debug)]
struct Document {
    items: Vec<Item>,
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == ':'
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.' | '\u{B7}')
}

fn unescape(text: &str) -> Result<String, ()> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let end = rest[at..].find(';').ok_or(())? + at;
        let name = &rest[at + 1..end];
        out.push(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = name.strip_prefix('#').ok_or(())?;
                let code = match code.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => code.parse(),
                };
                char::from_u32(code.map_err(|_| ())?).ok_or(())?
            }
        });
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

impl Document {
    fn add(&mut self, kind: Kind, parent: usize) -> usize {
        let id = self.items.len();
        let attribute = matches!(kind, Kind::Attribute(..));
        self.items.push(Item { kind, parent, attributes: Vec::new(), children: Vec::new() });
        if attribute {
            self.items[parent].attributes.push(id);
        } else {
            self.items[parent].children.push(id);
        }
        id
    }

    fn read(text: &str) -> Result<Document, ()> {
        let mut doc = Document {
            items: vec![Item {
                kind: Kind::Root,
                parent: 0,
                attributes: Vec::new(),
                children: Vec::new(),
            }],
        };
        let mut rest = text.trim_start_matches('\u{FEFF}').trim_start();
        // The open elements, with their full names and the prefixes they declare
        let mut open: Vec<(usize, String, Vec<String>)> = Vec::new();
        let mut had_root = false;
        while !rest.is_empty() {
            let current = open.last().map_or(0, |o| o.0);
            if let Some(after) = rest.strip_prefix("<!--") {
                rest = &after[after.find("-->").ok_or(())? + 3..];
            } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
                let end = after.find("]]>").ok_or(())?;
                if open.is_empty() {
                    return Err(());
                }
                doc.add_text(&after[..end], current);
                rest = &after[end + 3..];
            } else if let Some(after) = rest.strip_prefix("<?") {
                rest = &after[after.find("?>").ok_or(())? + 2..];
            } else if rest.starts_with("<!") {
                // A document type
                return Err(());
            } else if let Some(after) = rest.strip_prefix("</") {
                let end = after.find('>').ok_or(())?;
                let (_, name, _) = open.pop().ok_or(())?;
                if after[..end].trim_end() != name {
                    return Err(());
                }
                rest = &after[end + 1..];
            } else if let Some(after) = rest.strip_prefix('<') {
                if (open.is_empty() && had_root) || open.len() >= MOST_DEPTH {
                    return Err(());
                }
                had_root = true;
                rest = doc.open_tag(after, current, &mut open)?;
            } else {
                let end = rest.find('<').unwrap_or(rest.len());
                let text = &rest[..end];
                if open.is_empty() {
                    if !text.trim().is_empty() {
                        return Err(());
                    }
                } else {
                    let text = unescape(text)?;
                    doc.add_text(&text, current);
                }
                rest = &rest[end..];
            }
        }
        if !open.is_empty() || !had_root {
            return Err(());
        }
        Ok(doc)
    }

    fn add_text(&mut self, text: &str, parent: usize) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.items[parent].children.last().copied() {
            if let Kind::Text(before) = &mut self.items[last].kind {
                before.push_str(text);
                return;
            }
        }
        // Space between two elements is not a value anyone asks for
        if text.trim().is_empty() {
            return;
        }
        self.add(Kind::Text(text.to_string()), parent);
    }

    /// Reads a tag from after its `<` and returns what comes after its `>`.
    fn open_tag<'t>(
        &mut self,
        text: &'t str,
        parent: usize,
        open: &mut Vec<(usize, String, Vec<String>)>,
    ) -> Result<&'t str, ()> {
        let take_name = |text: &'t str| -> Result<(&'t str, &'t str), ()> {
            if !text.starts_with(is_name_start) {
                return Err(());
            }
            Ok(text.split_at(text.find(|c| !is_name(c)).unwrap_or(text.len())))
        };
        let (name, mut rest) = take_name(text)?;
        let id = self.add(Kind::Element(name.to_string()), parent);
        let mut prefixes = Vec::new();
        let mut names = vec![name.to_string()];
        let closed = loop {
            let spaced = rest.trim_start();
            if let Some(after) = spaced.strip_prefix("/>") {
                rest = after;
                break true;
            }
            if let Some(after) = spaced.strip_prefix('>') {
                rest = after;
                break false;
            }
            if spaced.len() == rest.len() {
                return Err(());
            }
            let (attribute, after) = take_name(spaced)?;
            let after = after.trim_start().strip_prefix('=').ok_or(())?.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\'')).ok_or(())?;
            let end = after[1..].find(quote).ok_or(())? + 1;
            let value = &after[1..end];
            if value.contains('<') {
                return Err(());
            }
            let value = unescape(value)?;
            rest = &after[end + 1..];
            if let Some(prefix) = attribute.strip_prefix("xmlns:") {
                prefixes.push(prefix.to_string());
            } else if attribute != "xmlns" {
                if names[1..].iter().any(|n| n == attribute) {
                    return Err(());
                }
                names.push(attribute.to_string());
                self.add(Kind::Attribute(attribute.to_string(), value), id);
            }
        };
        for name in &names {
            if let Some((prefix, _)) = name.split_once(':') {
                let known = prefix == "xml"
                    || prefixes.iter().any(|p| p == prefix)
                    || open.iter().any(|o| o.2.iter().any(|p| p == prefix));
                if !known {
                    return Err(());
                }
            }
        }
        if !closed {
            open.push((id, names.swap_remove(0), prefixes));
        }
        Ok(rest)
    }

    fn name(&self, id: usize) -> &str {
        match &self.items[id].kind {
            Kind::Element(name) | Kind::Attribute(name, _) => name,
            _ => "",
        }
    }

    /// The text of a node and all that is in it.
    fn text(&self, id: usize) -> String {
        match &self.items[id].kind {
            Kind::Attribute(_, v) => v.clone(),
            Kind::Text(t) => t.clone(),
            _ => {
                let mut out = String::new();
                let mut stack: Vec<usize> = self.items[id].children.iter().rev().copied().collect();
                while let Some(id) = stack.pop() {
                    if let Kind::Text(t) = &self.items[id].kind {
                        out.push_str(t);
                    }
                    stack.extend(self.items[id].children.iter().rev());
                }
                out
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Name(String),
    Text(String),
    Number(f64),
    Sign(&'static str),
}

const SIGNS: [&str; 20] = [
    "//", "::", "..", "!=", "<=", ">=", "/", "@", "[", "]", "(", ")", ".", ",", "|", "=", "<", ">",
    "+", "*",
];

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = &rest[c.len_utf8()..];
        } else if c == '"' || c == '\'' {
            let end = rest[1..].find(c)? + 1;
            out.push(Token::Text(rest[1..end].to_string()));
            rest = &rest[end + 1..];
        } else if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|d: char| d.is_ascii_digit())) {
            let end = rest.find(|d: char| !(d.is_ascii_digit() || d == '.')).unwrap_or(rest.len());
            out.push(Token::Number(rest[..end].parse().ok()?));
            rest = &rest[end..];
        } else if c == '-' {
            out.push(Token::Sign("-"));
            rest = &rest[1..];
        } else if c.is_alphabetic() || c == '_' {
            // One colon joins a prefix and a name; two follow an axis
            let mut end = rest.find(|d: char| !is_name(d) || d == ':').unwrap_or(rest.len());
            let after = &rest[end..];
            if after.starts_with(':') && !after.starts_with("::") {
                let more = &after[1..];
                end += 1 + if more.starts_with('*') {
                    1
                } else {
                    more.find(|d: char| !is_name(d) || d == ':').unwrap_or(more.len())
                };
            }
            out.push(Token::Name(rest[..end].to_string()));
            rest = &rest[end..];
        } else {
            let sign = SIGNS.iter().find(|s| rest.starts_with(**s))?;
            out.push(Token::Sign(sign));
            rest = &rest[sign.len()..];
        }
    }
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Axis {
    Child,
    Descendant,
    DescendantOrSelf,
    Parent,
    Ancestor,
    AncestorOrSelf,
    FollowingSibling,
    PrecedingSibling,
    Following,
    Preceding,
    Attribute,
    Itself,
}

#[derive(Debug)]
enum Test {
    Any,
    AnyNode,
    Text,
    Name(String),
}

#[derive(Debug)]
struct Step {
    axis: Axis,
    test: Test,
    conditions: Vec<Expr>,
}

#[derive(Debug)]
enum Expr {
    /// From the root or from the node at hand, or from the nodes of an expression.
    Path { root: bool, from: Option<Box<Expr>>, steps: Vec<Step> },
    Filter(Box<Expr>, Vec<Expr>),
    Number(f64),
    Text(String),
    Call(String, Vec<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Negative(Box<Expr>),
}

#[derive(Debug, Clone)]
enum Value {
    Nodes(Vec<usize>),
    Number(f64),
    Text(String),
    Flag(bool),
}

struct Reader {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

impl Reader {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn is_sign(&self, sign: &str) -> bool {
        matches!(self.peek(), Some(Token::Sign(s)) if *s == sign)
    }

    fn sign(&mut self, sign: &str) -> bool {
        let found = self.is_sign(sign);
        self.at += usize::from(found);
        found
    }

    /// An operator, a sign or a word, of a list.
    fn operator(&mut self, list: &[&'static str]) -> Option<&'static str> {
        let found = match self.peek()? {
            Token::Sign(s) => list.iter().find(|o| *o == s),
            Token::Name(n) => list.iter().find(|o| *o == n),
            _ => None,
        }?;
        self.at += 1;
        Some(found)
    }

    fn expression(&mut self) -> Option<Expr> {
        self.depth += 1;
        if self.depth > MOST_NESTING {
            return None;
        }
        let e = self.binary(0);
        self.depth -= 1;
        e
    }

    fn binary(&mut self, level: usize) -> Option<Expr> {
        const LEVELS: [&[&str]; 6] = [
            &["or"],
            &["and"],
            &["=", "!="],
            &["<=", ">=", "<", ">"],
            &["+", "-"],
            &["*", "div", "mod"],
        ];
        let Some(list) = LEVELS.get(level) else {
            return self.negative();
        };
        let mut left = self.binary(level + 1)?;
        while let Some(o) = self.operator(list) {
            left = Expr::Binary(o, Box::new(left), Box::new(self.binary(level + 1)?));
        }
        Some(left)
    }

    fn negative(&mut self) -> Option<Expr> {
        let mut times = 0;
        while self.sign("-") {
            times += 1;
        }
        let mut e = self.path()?;
        while self.sign("|") {
            e = Expr::Binary("|", Box::new(e), Box::new(self.path()?));
        }
        for _ in 0..times {
            e = Expr::Negative(Box::new(e));
        }
        Some(e)
    }

    fn conditions(&mut self) -> Option<Vec<Expr>> {
        let mut out = Vec::new();
        while self.sign("[") {
            out.push(self.expression()?);
            if !self.sign("]") {
                return None;
            }
        }
        Some(out)
    }

    fn path(&mut self) -> Option<Expr> {
        let next_is_call = matches!(
            (self.peek(), self.tokens.get(self.at + 1)),
            (Some(Token::Name(n)), Some(Token::Sign("("))) if n != "text" && n != "node"
        );
        let first = match self.peek()?.clone() {
            Token::Number(n) => {
                self.at += 1;
                Some(Expr::Number(n))
            }
            Token::Text(t) => {
                self.at += 1;
                Some(Expr::Text(t))
            }
            Token::Sign("(") => {
                self.at += 1;
                let e = self.expression()?;
                if !self.sign(")") {
                    return None;
                }
                Some(e)
            }
            Token::Name(name) if next_is_call => {
                self.at += 2;
                let mut args = Vec::new();
                if !self.sign(")") {
                    loop {
                        args.push(self.expression()?);
                        if !self.sign(",") {
                            break;
                        }
                    }
                    if !self.sign(")") {
                        return None;
                    }
                }
                Some(Expr::Call(name, args))
            }
            _ => None,
        };
        if let Some(first) = first {
            let conditions = self.conditions()?;
            let first = if conditions.is_empty() {
                first
            } else {
                Expr::Filter(Box::new(first), conditions)
            };
            if !self.is_sign("/") && !self.is_sign("//") {
                return Some(first);
            }
            let mut steps = Vec::new();
            self.more_steps(&mut steps)?;
            return Some(Expr::Path { root: false, from: Some(Box::new(first)), steps });
        }
        let mut steps = Vec::new();
        let root = self.is_sign("/") || self.is_sign("//");
        if self.sign("/") {
            // The root alone, or a path from it
            let goes_on = matches!(
                self.peek(),
                Some(Token::Name(_) | Token::Sign("*" | "@" | "." | ".."))
            );
            if goes_on {
                steps.push(self.step()?);
                self.more_steps(&mut steps)?;
            }
        } else if root {
            self.more_steps(&mut steps)?;
        } else {
            steps.push(self.step()?);
            self.more_steps(&mut steps)?;
        }
        Some(Expr::Path { root, from: None, steps })
    }

    fn more_steps(&mut self, steps: &mut Vec<Step>) -> Option<()> {
        loop {
            if self.sign("//") {
                steps.push(Step {
                    axis: Axis::DescendantOrSelf,
                    test: Test::AnyNode,
                    conditions: Vec::new(),
                });
            } else if !self.sign("/") {
                return Some(());
            }
            steps.push(self.step()?);
        }
    }

    fn step(&mut self) -> Option<Step> {
        if self.sign("..") {
            return Some(Step { axis: Axis::Parent, test: Test::AnyNode, conditions: Vec::new() });
        }
        if self.sign(".") {
            return Some(Step { axis: Axis::Itself, test: Test::AnyNode, conditions: self.conditions()? });
        }
        let mut axis = Axis::Child;
        if self.sign("@") {
            axis = Axis::Attribute;
        } else if let (Some(Token::Name(name)), Some(Token::Sign("::"))) =
            (self.peek(), self.tokens.get(self.at + 1))
        {
            axis = match name.as_str() {
                "child" => Axis::Child,
                "descendant" => Axis::Descendant,
                "descendant-or-self" => Axis::DescendantOrSelf,
                "parent" => Axis::Parent,
                "ancestor" => Axis::Ancestor,
                "ancestor-or-self" => Axis::AncestorOrSelf,
                "following-sibling" => Axis::FollowingSibling,
                "preceding-sibling" => Axis::PrecedingSibling,
                "following" => Axis::Following,
                "preceding" => Axis::Preceding,
                "attribute" => Axis::Attribute,
                "self" => Axis::Itself,
                _ => return None,
            };
            self.at += 2;
        }
        let test = match self.peek()?.clone() {
            Token::Sign("*") => {
                self.at += 1;
                Test::Any
            }
            Token::Name(name) => {
                self.at += 1;
                if self.sign("(") {
                    if !self.sign(")") {
                        return None;
                    }
                    match name.as_str() {
                        "text" => Test::Text,
                        "node" => Test::AnyNode,
                        _ => return None,
                    }
                } else {
                    Test::Name(name)
                }
            }
            _ => return None,
        };
        Some(Step { axis, test, conditions: self.conditions()? })
    }
}

struct Run<'d> {
    doc: &'d Document,
    work: usize,
    /// The texts of nodes, since conditions ask for the same ones again and again.
    texts: HashMap<usize, String>,
}

/// The node a condition looks at, its place from 1 and how many there are.
#[derive(Clone, Copy)]
struct Context {
    node: usize,
    position: usize,
    size: usize,
}

impl Run<'_> {
    fn spend(&mut self, n: usize) -> Option<()> {
        self.work = self.work.checked_add(n)?;
        (self.work <= MOST_WORK).then_some(())
    }

    fn text(&mut self, id: usize) -> Option<String> {
        if let Some(t) = self.texts.get(&id) {
            let t = t.clone();
            self.spend(1 + t.len() / 64)?;
            return Some(t);
        }
        let t = self.doc.text(id);
        self.spend(1 + t.len() / 16)?;
        self.texts.insert(id, t.clone());
        Some(t)
    }

    /// The nodes on an axis, the nearest first.
    fn axis(&mut self, axis: Axis, id: usize) -> Option<Vec<usize>> {
        let items = &self.doc.items;
        let below = |from: &[usize]| {
            let mut out = Vec::new();
            let mut stack: Vec<usize> = from.iter().rev().copied().collect();
            while let Some(id) = stack.pop() {
                out.push(id);
                stack.extend(items[id].children.iter().rev());
            }
            out
        };
        let above = |id: usize| {
            let mut out = Vec::new();
            let mut at = id;
            while at != 0 {
                at = items[at].parent;
                out.push(at);
            }
            out
        };
        let siblings = |after: bool| -> Vec<usize> {
            if id == 0 || matches!(items[id].kind, Kind::Attribute(..)) {
                return Vec::new();
            }
            let all = &items[items[id].parent].children;
            let at = all.iter().position(|c| *c == id).unwrap_or(0);
            if after {
                all[at + 1..].to_vec()
            } else {
                all[..at].iter().rev().copied().collect()
            }
        };
        let out = match axis {
            Axis::Itself => vec![id],
            Axis::Child => items[id].children.clone(),
            Axis::Attribute => items[id].attributes.clone(),
            Axis::Descendant => below(&items[id].children),
            Axis::DescendantOrSelf => below(&[id]),
            Axis::Parent if id == 0 => Vec::new(),
            Axis::Parent => vec![items[id].parent],
            Axis::Ancestor => above(id),
            Axis::AncestorOrSelf => {
                let mut out = above(id);
                out.insert(0, id);
                out
            }
            Axis::FollowingSibling => siblings(true),
            Axis::PrecedingSibling => siblings(false),
            Axis::Following | Axis::Preceding => {
                let mut around = above(id);
                around.push(id);
                let inside = below(&[id]);
                let last = inside.last().copied().unwrap_or(id);
                let elements = |i: &usize| !matches!(items[*i].kind, Kind::Attribute(..) | Kind::Root);
                if axis == Axis::Following {
                    // Attributes come before the children of their element
                    (last + 1..items.len()).filter(elements).collect()
                } else {
                    (0..id).rev().filter(elements).filter(|i| !around.contains(i)).collect()
                }
            }
        };
        self.spend(out.len() + 1)?;
        Some(out)
    }

    fn passes(&self, test: &Test, axis: Axis, id: usize) -> bool {
        let kind = &self.doc.items[id].kind;
        let main = if axis == Axis::Attribute {
            matches!(kind, Kind::Attribute(..))
        } else {
            matches!(kind, Kind::Element(_))
        };
        match test {
            Test::AnyNode => true,
            Test::Text => matches!(kind, Kind::Text(_)),
            Test::Any => main,
            Test::Name(name) => {
                let own = self.doc.name(id);
                main && (own == name
                    || name.strip_suffix(":*").is_some_and(|p| own.split(':').next() == Some(p)))
            }
        }
    }

    /// Keeps the nodes for which the condition holds; a number asks for that place.
    fn keep(&mut self, nodes: Vec<usize>, conditions: &[Expr]) -> Option<Vec<usize>> {
        let mut nodes = nodes;
        for condition in conditions {
            let size = nodes.len();
            let mut kept = Vec::new();
            for (i, node) in nodes.into_iter().enumerate() {
                let position = i + 1;
                let holds = match self.value(condition, Context { node, position, size })? {
                    Value::Number(n) => n == position as f64,
                    other => truth(&other),
                };
                if holds {
                    kept.push(node);
                }
            }
            nodes = kept;
        }
        Some(nodes)
    }

    fn walk(&mut self, from: Vec<usize>, steps: &[Step]) -> Option<Vec<usize>> {
        let mut nodes = from;
        for step in steps {
            let mut next = Vec::new();
            for node in nodes {
                let mut found = self.axis(step.axis, node)?;
                found.retain(|id| self.passes(&step.test, step.axis, *id));
                next.extend(self.keep(found, &step.conditions)?);
            }
            next.sort_unstable();
            next.dedup();
            nodes = next;
        }
        Some(nodes)
    }

    fn value(&mut self, e: &Expr, at: Context) -> Option<Value> {
        self.spend(1)?;
        Some(match e {
            Expr::Number(n) => Value::Number(*n),
            Expr::Text(t) => Value::Text(t.clone()),
            Expr::Negative(e) => {
                let v = self.value(e, at)?;
                Value::Number(-self.number(v)?)
            }
            Expr::Path { root, from, steps } => {
                let start = match from {
                    Some(e) => match self.value(e, at)? {
                        Value::Nodes(n) => n,
                        _ => return None,
                    },
                    None if *root => vec![0],
                    None => vec![at.node],
                };
                Value::Nodes(self.walk(start, steps)?)
            }
            Expr::Filter(e, conditions) => match self.value(e, at)? {
                Value::Nodes(n) => Value::Nodes(self.keep(n, conditions)?),
                _ => return None,
            },
            Expr::Binary("or", a, b) => {
                Value::Flag(truth(&self.value(a, at)?) || truth(&self.value(b, at)?))
            }
            Expr::Binary("and", a, b) => {
                Value::Flag(truth(&self.value(a, at)?) && truth(&self.value(b, at)?))
            }
            Expr::Binary(o, a, b) => {
                let (a, b) = (self.value(a, at)?, self.value(b, at)?);
                match *o {
                    "|" => match (a, b) {
                        (Value::Nodes(mut a), Value::Nodes(b)) => {
                            a.extend(b);
                            a.sort_unstable();
                            a.dedup();
                            Value::Nodes(a)
                        }
                        _ => return None,
                    },
                    "=" | "!=" | "<" | "<=" | ">" | ">=" => Value::Flag(self.compare(o, a, b)?),
                    _ => {
                        let (a, b) = (self.number(a)?, self.number(b)?);
                        Value::Number(match *o {
                            "+" => a + b,
                            "-" => a - b,
                            "*" => a * b,
                            "div" => a / b,
                            _ => a % b,
                        })
                    }
                }
            }
            Expr::Call(name, args) => self.call(name, args, at)?,
        })
    }

    fn compare(&mut self, o: &str, a: Value, b: Value) -> Option<bool> {
        let numbers = |a: f64, b: f64| match o {
            "=" => a == b,
            "!=" => a != b,
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            _ => a >= b,
        };
        // A set of nodes compares if any of its nodes does
        match (a, b) {
            (Value::Nodes(a), Value::Nodes(b)) => {
                let b: Vec<String> = b.into_iter().map(|n| self.text(n)).collect::<Option<_>>()?;
                for x in a {
                    let x = self.text(x)?;
                    self.spend(b.len())?;
                    let holds = b.iter().any(|y| match o {
                        "=" => x == *y,
                        "!=" => x != *y,
                        _ => numbers(to_number(&x), to_number(y)),
                    });
                    if holds {
                        return Some(true);
                    }
                }
                Some(false)
            }
            (Value::Nodes(nodes), other) | (other, Value::Nodes(nodes)) if matches!(other, Value::Flag(_)) => {
                Some(numbers(
                    f64::from(u8::from(!nodes.is_empty())),
                    f64::from(u8::from(truth(&other))),
                ))
            }
            (Value::Nodes(nodes), other) => {
                for n in nodes {
                    let text = Value::Text(self.text(n)?);
                    if self.compare(o, text, other.clone())? {
                        return Some(true);
                    }
                }
                Some(false)
            }
            (other, Value::Nodes(nodes)) => {
                for n in nodes {
                    let text = Value::Text(self.text(n)?);
                    if self.compare(o, other.clone(), text)? {
                        return Some(true);
                    }
                }
                Some(false)
            }
            (Value::Text(a), Value::Text(b)) if o == "=" => Some(a == b),
            (Value::Text(a), Value::Text(b)) if o == "!=" => Some(a != b),
            (a, b) if matches!(o, "=" | "!=") && matches!((&a, &b), (Value::Flag(_), _) | (_, Value::Flag(_))) => {
                Some((truth(&a) == truth(&b)) == (o == "="))
            }
            (a, b) => Some(numbers(self.number(a)?, self.number(b)?)),
        }
    }

    fn string(&mut self, v: Value) -> Option<String> {
        Some(match v {
            Value::Text(t) => t,
            Value::Number(n) => format!("{n}"),
            Value::Flag(b) => format!("{b}"),
            Value::Nodes(n) => match n.first() {
                Some(id) => self.text(*id)?,
                None => String::new(),
            },
        })
    }

    fn number(&mut self, v: Value) -> Option<f64> {
        Some(match v {
            Value::Number(n) => n,
            Value::Flag(b) => f64::from(u8::from(b)),
            other => to_number(&self.string(other)?),
        })
    }

    fn call(&mut self, name: &str, args: &[Expr], at: Context) -> Option<Value> {
        let mut values = Vec::with_capacity(args.len());
        for a in args {
            values.push(self.value(a, at)?);
        }
        // Several functions take the node at hand if they are given nothing
        if values.is_empty()
            && matches!(name, "string" | "number" | "string-length" | "normalize-space" | "name" | "local-name")
        {
            values.push(Value::Nodes(vec![at.node]));
        }
        let mut values = values.into_iter();
        Some(match (name, values.len()) {
            ("last", 0) => Value::Number(at.size as f64),
            ("position", 0) => Value::Number(at.position as f64),
            ("true", 0) => Value::Flag(true),
            ("false", 0) => Value::Flag(false),
            ("count", 1) => match values.next()? {
                Value::Nodes(n) => Value::Number(n.len() as f64),
                _ => return None,
            },
            ("sum", 1) => match values.next()? {
                Value::Nodes(n) => {
                    let mut sum = 0.0;
                    for id in n {
                        sum += to_number(&self.text(id)?);
                    }
                    Value::Number(sum)
                }
                _ => return None,
            },
            ("name" | "local-name", 1) => match values.next()? {
                Value::Nodes(n) => {
                    let full = n.first().map_or("", |id| self.doc.name(*id));
                    let own = if name == "name" { full } else { full.rsplit(':').next().unwrap_or(full) };
                    Value::Text(own.to_string())
                }
                _ => return None,
            },
            ("not", 1) => Value::Flag(!truth(&values.next()?)),
            ("boolean", 1) => Value::Flag(truth(&values.next()?)),
            ("string", 1) => Value::Text(self.string(values.next()?)?),
            ("number", 1) => Value::Number(self.number(values.next()?)?),
            ("floor", 1) => Value::Number(self.number(values.next()?)?.floor()),
            ("ceiling", 1) => Value::Number(self.number(values.next()?)?.ceil()),
            ("round", 1) => Value::Number((self.number(values.next()?)? + 0.5).floor()),
            ("string-length", 1) => {
                Value::Number(self.string(values.next()?)?.chars().count() as f64)
            }
            ("normalize-space", 1) => {
                let s = self.string(values.next()?)?;
                Value::Text(s.split_whitespace().collect::<Vec<_>>().join(" "))
            }
            ("concat", 2..) => {
                let mut out = String::new();
                for v in values {
                    out.push_str(&self.string(v)?);
                }
                self.spend(out.len() / 64)?;
                Value::Text(out)
            }
            ("contains" | "starts-with" | "substring-before" | "substring-after", 2) => {
                let a = self.string(values.next()?)?;
                let b = self.string(values.next()?)?;
                match name {
                    "contains" => Value::Flag(a.contains(&b)),
                    "starts-with" => Value::Flag(a.starts_with(&b)),
                    "substring-before" => {
                        Value::Text(a.split_once(b.as_str()).map_or("", |p| p.0).to_string())
                    }
                    _ => Value::Text(a.split_once(b.as_str()).map_or("", |p| p.1).to_string()),
                }
            }
            ("substring", 2 | 3) => {
                let text = self.string(values.next()?)?;
                let start = (self.number(values.next()?)? + 0.5).floor();
                let end = match values.next() {
                    Some(v) => start + (self.number(v)? + 0.5).floor(),
                    None => f64::INFINITY,
                };
                let inside = |i: usize| (i + 1) as f64 >= start && ((i + 1) as f64) < end;
                Value::Text(text.chars().enumerate().filter(|(i, _)| inside(*i)).map(|(_, c)| c).collect())
            }
            ("translate", 3) => {
                let text = self.string(values.next()?)?;
                let from: Vec<char> = self.string(values.next()?)?.chars().collect();
                let to: Vec<char> = self.string(values.next()?)?.chars().collect();
                self.spend(text.len() * from.len() / 64)?;
                Value::Text(
                    text.chars()
                        .filter_map(|c| match from.iter().position(|f| *f == c) {
                            Some(i) => to.get(i).copied(),
                            None => Some(c),
                        })
                        .collect(),
                )
            }
            _ => return None,
        })
    }
}

fn to_number(text: &str) -> f64 {
    let text = text.trim();
    if text.starts_with('+') || text.contains(['e', 'E']) {
        return f64::NAN;
    }
    parse_finite_number(text).unwrap_or(f64::NAN)
}

fn truth(v: &Value) -> bool {
    match v {
        Value::Flag(b) => *b,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::Text(t) => !t.is_empty(),
        Value::Nodes(n) => !n.is_empty(),
    }
}

fn to_cell(text: String) -> ArrayNode {
    match parse_finite_number(text.trim()) {
        Some(n) => ArrayNode::Number(n),
        None => ArrayNode::String(text),
    }
}

/// The values a path finds; none if the text is not XML, the path cannot be read, or it takes
/// too much work.
fn find(xml: &str, path: &str) -> Option<Vec<ArrayNode>> {
    if xml.len() > MOST_BYTES || path.len() > 10_000 {
        return None;
    }
    let mut reader = Reader { tokens: tokens(path)?, at: 0, depth: 0 };
    let e = reader.expression()?;
    if reader.at != reader.tokens.len() {
        return None;
    }
    let doc = Document::read(xml).ok()?;
    let mut run = Run { doc: &doc, work: 0, texts: HashMap::new() };
    let start = Context { node: 0, position: 1, size: 1 };
    Some(match run.value(&e, start)? {
        Value::Nodes(nodes) => {
            nodes.into_iter().map(|n| run.text(n).map(to_cell)).collect::<Option<_>>()?
        }
        Value::Number(n) if n.is_finite() => vec![ArrayNode::Number(n)],
        Value::Number(_) => return None,
        Value::Text(t) => vec![to_cell(t)],
        Value::Flag(b) => vec![ArrayNode::Boolean(b)],
    })
}

impl<'a> Model<'a> {
    pub(super) fn fn_filterxml(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let xml = match self.get_string(&args[0], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let path = match self.get_string(&args[1], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        match find(&xml, &path) {
            None => fail(Error::VALUE, cell, "FILTERXML: the XML or the path cannot be read"),
            Some(found) if found.is_empty() => fail(Error::VALUE, cell, "FILTERXML: nothing matches"),
            Some(mut found) if found.len() == 1 => node_to_result(found.remove(0), cell),
            Some(found) => self.array_result(found.into_iter().map(|v| vec![v]).collect(), cell),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn texts(xml: &str, path: &str) -> Option<Vec<String>> {
        find(xml, path).map(|v| {
            v.iter().map(|n| crate::cast::array_node_to_string(n).unwrap()).collect()
        })
    }

    #[test]
    fn paths() {
        let xml = "<t><s>1</s><s>b</s><s>3</s><s>b</s></t>";
        assert_eq!(texts(xml, "//s[.*0=0]").unwrap(), ["1", "3"]);
        assert_eq!(texts(xml, "//s[position() mod 2 = 1]").unwrap(), ["1", "3"]);
        assert_eq!(texts(xml, "//s[not(preceding::*=.)]").unwrap(), ["1", "b", "3"]);
        assert_eq!(texts(xml, "/t/s[last()-1]").unwrap(), ["3"]);
        assert_eq!(texts(xml, "count(//s)").unwrap(), ["4"]);
    }

    #[test]
    fn nothing_outside_the_text_is_read() {
        let xml = "<!DOCTYPE t [<!ENTITY a SYSTEM \"file:///etc/passwd\">]><t>&a;</t>";
        assert!(find(xml, "/t").is_none());
        assert!(find("<t>&a;</t>", "/t").is_none());
        assert!(find("<p:t>1</p:t>", "/*").is_none());
    }
}
