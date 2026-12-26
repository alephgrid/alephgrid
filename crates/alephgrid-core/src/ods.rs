//! OpenDocument spreadsheets (.ods). A file is read into a workbook of the sheet engine and
//! handed on as .xlsx, and written from the .xlsx export, so everything else that is known
//! about sheets in files (Tables, limits, names) holds for both. Values, formulas, number
//! formats, fonts, fills, borders, alignment, widths, merged cells, links, notes, frozen panes,
//! groups and colour rules are carried (the last four with `odsrules.rs`); what is not is said
//! in the notes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::formatter::dates::from_excel_date;
use ironcalc::base::types::{Alignment, Color, HorizontalAlignment, Link, MergedCell, SheetState, Style, VerticalAlignment};
use ironcalc::base::Model;
use quick_xml::events::{BytesStart, Event};

use crate::notes::CellNote;
use crate::odsrules::{self, FileRule, Says};
use crate::xlsxparts::Extras;
use crate::LineGroup;
use crate::sheets::{MAX_COLUMNS, MAX_ROWS};
use crate::xlsxparts::{esc, parse, Node};
use crate::Reader;

pub(crate) fn is_ods(path: &Path) -> bool {
    path.to_string_lossy().to_ascii_lowercase().ends_with(".ods")
}

/// An .ods file as an .xlsx beside nothing: a folder that goes away with the value.
pub(crate) struct AsXlsx {
    pub path: PathBuf,
    pub notes: Vec<String>,
    _dir: tempfile::TempDir,
}

// ---------------------------------------------------------------- formulas

/// A formula of the format (`of:=SUM([.A1:.B2];[$Other.C3])`) as the sheets write it.
pub(crate) fn formula_in(formula: &str, sheets: &HashMap<String, String>) -> Option<String> {
    let body = match formula.split_once('=') {
        Some(("msoxl:", b)) => return Some(format!("={b}")),
        Some(("of:" | "oooc:" | "", b)) => b,
        _ => return None,
    };
    let mut out = String::from("=");
    let mut rest = body;
    let mut braces = 0;
    while let Some(c) = rest.chars().next() {
        match c {
            '"' => {
                let end = closing(rest, '"');
                out.push_str(&rest[..end]);
                rest = &rest[end..];
                continue;
            }
            '[' => {
                let mut end = 1;
                let mut quoted = false;
                for (i, c) in rest.char_indices().skip(1) {
                    if c == '\'' { quoted = !quoted; }
                    if c == ']' && !quoted { end = i; break; }
                }
                if end == 1 { return None; }
                out.push_str(&reference_in(&rest[1..end], sheets)?);
                rest = &rest[end + 1..];
                continue;
            }
            '{' => { braces += 1; out.push(c); }
            '}' => { braces -= 1; out.push(c); }
            ';' => out.push(','),
            '|' if braces > 0 => out.push(';'),
            '~' => out.push(','),
            '!' => out.push(' '),
            c if c.is_ascii_alphabetic() || c == '_' => {
                let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(rest.len());
                let mut name = &rest[..end];
                if rest[end..].starts_with('(') {
                    for old in ["COM.MICROSOFT.", "ORG.OPENOFFICE.", "ORG.LIBREOFFICE.", "LEGACY."] {
                        name = name.strip_prefix(old).unwrap_or(name);
                    }
                }
                out.push_str(name);
                rest = &rest[end..];
                continue;
            }
            c => out.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    Some(out)
}

/// The end of a text in quotes at the start of `s`, after its closing quote; a double one is
/// part of the text.
fn closing(s: &str, quote: char) -> usize {
    let mut it = s.char_indices().skip(1).peekable();
    while let Some((i, c)) = it.next() {
        if c == quote {
            if it.peek().is_some_and(|(_, n)| *n == quote) { it.next(); } else { return i + 1; }
        }
    }
    s.len()
}

/// `$Sheet.A1`, `.A1:.B2` or `#REF!` without its brackets.
fn reference_in(text: &str, sheets: &HashMap<String, String>) -> Option<String> {
    if text.contains("#REF!") {
        return Some("#REF!".into());
    }
    let one = |t: &str| -> Option<(Option<String>, String)> {
        let t = t.strip_prefix('$').filter(|r| r.starts_with('\'') || r.contains('.')).unwrap_or(t);
        let (sheet, cell) = if t.starts_with('\'') {
            let end = closing(t, '\'');
            (t.get(1..end - 1)?.replace("''", "'"), t[end..].strip_prefix('.')?)
        } else {
            let (s, c) = t.rsplit_once('.')?;
            (s.to_string(), c)
        };
        // Another file's cells (`'file:///x'#$Sheet.A1`) are not read.
        if sheet.contains('#') || cell.is_empty() || !cell.chars().all(|c| c.is_ascii_alphanumeric() || c == '$') { return None; }
        Some((if sheet.is_empty() { None } else { Some(sheets.get(&sheet).cloned().unwrap_or(sheet)) }, cell.to_string()))
    };
    // The colon between the corners, not one in a name.
    let mut quoted = false;
    let colon = text.char_indices().find(|(_, c)| { if *c == '\'' { quoted = !quoted; } *c == ':' && !quoted }).map(|(i, _)| i);
    let (a, b) = match colon { Some(i) => (one(&text[..i])?, Some(one(&text[i + 1..])?)), None => (one(text)?, None) };
    let mut out = a.0.map(|s| format!("'{}'!", s.replace('\'', "''"))).unwrap_or_default();
    out.push_str(&a.1);
    if let Some((_, b)) = b { out.push(':'); out.push_str(&b); }
    Some(out)
}

/// A formula of the sheets as the format writes it.
pub(crate) fn formula_out(formula: &str) -> String {
    let body = formula.strip_prefix('=').unwrap_or(formula);
    let mut out = String::from("of:=");
    let mut rest = body;
    let mut braces = 0;
    while let Some(c) = rest.chars().next() {
        if c == '"' {
            let end = closing(rest, '"');
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        if c == '\'' || c == '$' || c == '_' || c.is_alphabetic() {
            let (sheet, after) = sheet_prefix(rest);
            if let Some((cells, end)) = cells_at(after) {
                let sheet = sheet.map(|s| format!("$'{}'", s.replace('\'', "''"))).unwrap_or_default();
                let (a, b) = match cells.split_once(':') { Some((a, b)) => (a, Some(b)), None => (cells, None) };
                out.push_str(&format!("[{sheet}.{a}{}]", b.map(|b| format!(":.{b}")).unwrap_or_default()));
                rest = &after[end..];
                continue;
            }
            // A name or a function: copied whole, so that `LOG10(` is not taken for a cell.
            let end = if c == '\'' { closing(rest, '\'') } else { rest.char_indices().skip(1).find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '.')).map_or(rest.len(), |(i, _)| i) };
            let name = &rest[..end];
            out.push_str(name.strip_prefix("_xlfn.").map(|n| n.strip_prefix("_xlws.").unwrap_or(n)).unwrap_or(name));
            rest = &rest[end..];
            continue;
        }
        if c.is_ascii_digit() {
            // Whole rows start with a digit, and so do numbers.
            if let Some((cells, end)) = cells_at(rest) {
                let (a, b) = cells.split_once(':').unwrap_or((cells, cells));
                out.push_str(&format!("[.{a}:.{b}]"));
                rest = &rest[end..];
                continue;
            }
            let mut end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
            // An exponent belongs to the number: `E3` in `1.5E3` is not a cell.
            if let Some(power) = rest[end..].strip_prefix(['E', 'e']) {
                let digits = power.strip_prefix(['+', '-']).unwrap_or(power);
                let count = digits.bytes().take_while(u8::is_ascii_digit).count();
                if count > 0 {
                    end = rest.len() - digits.len() + count;
                }
            }
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        match c {
            '{' => { braces += 1; out.push(c); }
            '}' => { braces -= 1; out.push(c); }
            ',' => out.push(';'),
            ';' if braces > 0 => out.push('|'),
            c => out.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// `Sheet!` or `'My sheet'!` at the start, and what follows it.
fn sheet_prefix(s: &str) -> (Option<String>, &str) {
    let end = if s.starts_with('\'') { closing(s, '\'') } else { s.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(s.len()) };
    match s[end..].strip_prefix('!') {
        Some(after) if end > 0 => (Some(if s.starts_with('\'') { s[1..end - 1].replace("''", "'") } else { s[..end].to_string() }), after),
        _ => (None, s),
    }
}

/// A cell, an area, whole columns or whole rows at the start, and where it ends.
fn cells_at(s: &str) -> Option<(&str, usize)> {
    #[derive(PartialEq, Clone, Copy)]
    enum Part { Cell, Column, Row }
    fn part(s: &str) -> Option<(Part, usize)> {
        let b = s.as_bytes();
        let mut i = 0;
        let dollar = |i: &mut usize| if b.get(*i) == Some(&b'$') { *i += 1 };
        dollar(&mut i);
        let letters = b[i..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
        i += letters;
        if letters > 3 { return None; }
        if letters > 0 { dollar(&mut i); }
        let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        i += digits;
        if digits > 7 { return None; }
        match (letters > 0, digits > 0) { (true, true) => Some((Part::Cell, i)), (true, false) => Some((Part::Column, i)), (false, true) => Some((Part::Row, i)), _ => None }
    }
    let (kind, a) = part(s)?;
    let end = match s[a..].strip_prefix(':').and_then(part) {
        Some((other, b)) if other == kind => a + 1 + b,
        _ if kind == Part::Cell => a,
        _ => return None,
    };
    // `A1B`, `LOG10(` and `A1.x` are names.
    if s[end..].starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '(' | '.' | '!')) { return None; }
    Some((&s[..end], end))
}

// ---------------------------------------------------------------- number formats

/// The format code of a data style.
fn code_of(style: &Node, all: &HashMap<String, &Node>, depth: usize) -> String {
    let mut code = String::new();
    let elapsed = style.attr("truncate-on-overflow") == Some("false");
    for n in &style.children {
        let long = n.attr("style") == Some("long");
        let digits = |name: &str| n.attr(name).and_then(|v| v.parse::<usize>().ok());
        match n.name.as_str() {
            "number" | "scientific-number" => {
                let whole = digits("min-integer-digits").unwrap_or(1).min(20);
                let places = digits("decimal-places").unwrap_or(0).min(20);
                let sure = digits("min-decimal-places").unwrap_or(places).min(places);
                let zeros = "0".repeat(whole);
                code += &if n.attr("grouping") == Some("true") { format!("#,{}{zeros}", "#".repeat(3usize.saturating_sub(whole))) } else if whole == 0 { "#".into() } else { zeros };
                if places > 0 { code += &format!(".{}{}", "0".repeat(sure), "#".repeat(places - sure)); }
                if n.name == "scientific-number" { code += &format!("E+{}", "0".repeat(digits("min-exponent-digits").unwrap_or(2).clamp(1, 4))); }
            }
            "fraction" => code += "# ?/?",
            "text" | "currency-symbol" => {
                let t = n.words();
                let plain = t.chars().all(|c| " -/:.,%$()€£¥".contains(c));
                code += &if plain { t } else { format!("\"{}\"", t.replace('"', "")) };
            }
            "text-content" => code.push('@'),
            "year" => code += if long { "yyyy" } else { "yy" },
            "month" => code += match (n.attr("textual") == Some("true"), long) { (true, true) => "mmmm", (true, false) => "mmm", (false, true) => "mm", _ => "m" },
            "day" => code += if long { "dd" } else { "d" },
            "day-of-week" => code += if long { "dddd" } else { "ddd" },
            "hours" => code += match (elapsed, long) { (true, _) => "[h]", (_, true) => "hh", _ => "h" },
            "minutes" => code += if long { "mm" } else { "m" },
            "seconds" => {
                code += if long { "ss" } else { "s" };
                if let Some(p) = digits("decimal-places").filter(|p| *p > 0) { code += &format!(".{}", "0".repeat(p.min(3))); }
            }
            "am-pm" => code += "AM/PM",
            _ => {}
        }
    }
    // The style itself is for negative numbers when another is named for the rest.
    if depth == 0 {
        for m in style.all("map") {
            if matches!(m.attr("condition"), Some("value()>=0" | "value()>0")) {
                if let Some(rest) = m.attr("apply-style-name").and_then(|n| all.get(n)) {
                    return format!("{};{code}", code_of(rest, all, 1));
                }
            }
        }
    }
    code
}

/// A data style for the first section of a format code: its element, or None for the general
/// format.
fn data_style(code: &str, name: &str) -> Option<String> {
    if code.is_empty() || code.eq_ignore_ascii_case("general") {
        return None;
    }
    // Pieces: texts are marked with a quote.
    let mut pieces: Vec<String> = Vec::new();
    let mut elapsed = false;
    let mut it = code.chars().peekable();
    let text = |pieces: &mut Vec<String>, t: &str| match pieces.last_mut() { Some(l) if l.starts_with('"') => l.push_str(t), _ => pieces.push(format!("\"{t}")) };
    while let Some(c) = it.next() {
        match c {
            ';' => break,
            '"' => { let t: String = it.by_ref().take_while(|c| *c != '"').collect(); text(&mut pieces, &t); }
            '\\' => if let Some(c) = it.next() { text(&mut pieces, &c.to_string()); },
            '_' => { it.next(); text(&mut pieces, " "); }
            '*' => { it.next(); }
            '[' => {
                let t: String = it.by_ref().take_while(|c| *c != ']').collect();
                if let Some(s) = t.strip_prefix('$') { text(&mut pieces, s.split('-').next().unwrap_or("")); }
                else if matches!(t.to_ascii_lowercase().as_str(), "h" | "hh") { elapsed = true; pieces.push("h".into()); }
            }
            '0' | '#' | '?' | '.' | ',' => {
                let mut t = c.to_string();
                while let Some(n) = it.next_if(|n| "0#?.,".contains(*n)) { t.push(n); }
                if t.contains(['0', '#', '?']) { pieces.push(t); } else { text(&mut pieces, &t); }
            }
            'E' | 'e' if it.peek().is_some_and(|n| "+-".contains(*n)) => {
                it.next();
                let mut n = 0;
                while it.next_if_eq(&'0').is_some() { n += 1; }
                pieces.push(format!("E{n}"));
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                let mut t = c.to_ascii_lowercase().to_string();
                while it.next_if(|n| n.eq_ignore_ascii_case(&c)).is_some() { t.push(c.to_ascii_lowercase()); }
                pieces.push(t);
            }
            'A' | 'a' if it.clone().take(4).collect::<String>().eq_ignore_ascii_case("M/PM") => { for _ in 0..4 { it.next(); } pieces.push("ampm".into()); }
            '@' => pieces.push("@".into()),
            c => text(&mut pieces, &c.to_string()),
        }
    }
    let is_date = |p: &String| p.starts_with(['y', 'm', 'd', 'h', 's']);
    let written = |p: &str| format!("<number:text>{}</number:text>", esc(&p[1..]));
    let mut body = String::new();
    let kind;
    if pieces.iter().any(is_date) {
        kind = if pieces.iter().any(|p| p.starts_with(['y', 'd'])) || !pieces.iter().any(|p| p.starts_with(['h', 's'])) { "date" } else { "time" };
        for (i, p) in pieces.iter().enumerate() {
            let long = if p.len() % 2 == 0 { r#" number:style="long""# } else { "" };
            // `m` is minutes after hours and before seconds.
            let beside = |c: char| pieces[..i].iter().rev().find(|p| is_date(p)).is_some_and(|p| p.starts_with('h')) && c == 'h' || pieces[i + 1..].iter().find(|p| is_date(p)).is_some_and(|p| p.starts_with('s')) && c == 's';
            body += &match p.chars().next() {
                Some('"') => written(p),
                Some('y') => format!("<number:year{}/>", if p.len() > 2 { r#" number:style="long""# } else { "" }),
                Some('m') if p.len() < 3 && (beside('h') || beside('s')) => format!("<number:minutes{long}/>"),
                Some('m') => format!("<number:month{}{}/>", if p.len() > 2 { r#" number:textual="true""# } else { "" }, long),
                Some('d') if p.len() > 2 => format!("<number:day-of-week{long}/>"),
                Some('d') => format!("<number:day{long}/>"),
                Some('h') => format!("<number:hours{long}/>"),
                Some('s') => match pieces.get(i + 1).filter(|n| n.starts_with(".0")) {
                    Some(n) => format!(r#"<number:seconds{long} number:decimal-places="{}"/>"#, n.len() - 1),
                    None => format!("<number:seconds{long}/>"),
                },
                Some('a') => "<number:am-pm/>".into(),
                _ => String::new(),
            };
        }
    } else if pieces.iter().any(|p| p == "@") {
        kind = "text";
        for p in &pieces { body += &if p == "@" { "<number:text-content/>".into() } else if p.starts_with('"') { written(p) } else { String::new() }; }
    } else {
        kind = if pieces.iter().any(|p| p.starts_with('"') && p.contains('%')) { "percentage" } else { "number" };
        let exponent = pieces.iter().find(|p| p.starts_with('E')).and_then(|p| p[1..].parse::<usize>().ok());
        let mut done = false;
        for p in &pieces {
            if p.starts_with('"') { body += &written(p); continue; }
            if done || p.starts_with('E') { continue; }
            done = true;
            let (whole, part) = p.split_once('.').unwrap_or((p, ""));
            let (places, sure) = (part.chars().filter(|c| "0#?".contains(*c)).count(), part.chars().filter(|c| *c == '0').count());
            body += &format!(r#"<number:{} number:min-integer-digits="{}" number:decimal-places="{places}" number:min-decimal-places="{sure}"{}{}/>"#,
                if exponent.is_some() { "scientific-number" } else { "number" }, whole.chars().filter(|c| *c == '0').count(),
                if whole.contains(',') { r#" number:grouping="true""# } else { "" }, exponent.map(|e| format!(r#" number:min-exponent-digits="{e}""#)).unwrap_or_default());
        }
    }
    let whole = if elapsed { r#" number:truncate-on-overflow="false""# } else { "" };
    Some(format!(r#"<number:{kind}-style style:name="{name}"{whole}>{body}</number:{kind}-style>"#))
}

// ---------------------------------------------------------------- reading

#[derive(Default, Clone)]
struct Cell {
    row: u32,
    column: u32,
    kind: String,
    value: String,
    formula: Option<String>,
    text: String,
    style: Option<String>,
    link: Option<String>,
    note: String,
    /// Columns and rows merged into it.
    span: (u32, u32),
}

impl Cell {
    /// The bytes of its texts: what one more copy of it takes.
    fn bytes(&self) -> usize {
        let of = |t: &Option<String>| t.as_ref().map_or(0, String::len);
        self.kind.len() + self.value.len() + self.text.len() + self.note.len() + of(&self.formula) + of(&self.style) + of(&self.link)
    }
}

#[derive(Default)]
struct Sheet {
    name: String,
    style: Option<String>,
    cells: Vec<Cell>,
    /// Column, count, style, hidden.
    columns: Vec<(u32, u32, Option<String>, bool)>,
    rows: Vec<(u32, u32, Option<String>, bool)>,
    /// Groups, with how many are around each.
    row_groups: Vec<(LineGroup, usize)>,
    column_groups: Vec<(LineGroup, usize)>,
    rules: Vec<FileRule>,
}

/// Lengths of the format in pixels.
pub(crate) fn pixels(s: &str) -> Option<f64> {
    let at = s.find(|c: char| c.is_ascii_alphabetic())?;
    let n: f64 = s[..at].parse().ok()?;
    let inch = match &s[at..] { "in" => 1.0, "cm" => 2.54, "mm" => 25.4, "pt" => 72.0, "pc" => 6.0, "px" => 96.0, _ => return None };
    Some(n / inch * 96.0).filter(|p| p.is_finite() && *p >= 0.0)
}

/// Days since the start of the calendar of sheets, with the time as a part of a day.
pub(crate) fn date_number(s: &str) -> Option<f64> {
    let (day, time) = s.split_once('T').map_or((s, None), |(d, t)| (d, Some(t)));
    let mut it = day.splitn(3, '-');
    let (y, m, d): (i64, i64, i64) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    // Days from the civil date (the era algorithm), counted from 1899-12-30.
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = yy.div_euclid(400);
    let of_era = yy - era * 400;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + (153 * mm + 2) / 5 + d - 1 - 719_468 + 25_569;
    let part = match time {
        None => 0.0,
        Some(t) => {
            let mut it = t.trim_end_matches('Z').splitn(3, ':').map(|p| p.parse::<f64>().ok());
            (it.next()?? * 3600.0 + it.next()?? * 60.0 + it.next().flatten().unwrap_or(0.0)) / 86_400.0
        }
    };
    Some(days as f64 + part)
}

/// The date a sheet's number stands for, as the format writes it; none when that would not be
/// read back as the same number, and before March 1900, where calendars differ.
fn date_text(n: f64) -> Option<String> {
    let day = from_excel_date(n.floor() as i64).ok().filter(|_| n >= 61.0)?;
    let time = (n - n.floor()) * 86_400.0;
    // The fewest digits that say it: the number of 08:52:30 is a little less than that time.
    [0, 6, 9].into_iter().find_map(|digits: usize| {
        let units = (time * 10f64.powi(digits as i32)).round() as u64;
        let (s, part) = (units / 10u64.pow(digits as u32), units % 10u64.pow(digits as u32));
        let mut text = day.to_string();
        if units > 0 {
            text += &format!("T{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        }
        if part > 0 {
            text += format!(".{part:0digits$}").trim_end_matches('0');
        }
        (s < 86_400 && date_number(&text) == Some(n)).then_some(text)
    })
}

/// `PT12H30M00S` as a part of a day.
fn duration_number(s: &str) -> Option<f64> {
    let (sign, s) = s.strip_prefix('-').map_or((1.0, s), |s| (-1.0, s));
    let mut out = 0.0;
    let mut n = String::new();
    for c in s.strip_prefix('P')?.chars() {
        match c {
            'T' => {}
            '0'..='9' | '.' => n.push(c),
            _ => { out += n.parse::<f64>().ok()? * match c { 'D' => 1.0, 'H' => 1.0 / 24.0, 'M' => 1.0 / 1440.0, 'S' => 1.0 / 86_400.0, _ => return None }; n.clear(); }
        }
    }
    Some(sign * out)
}

fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == name)
        .map(|a| quick_xml::escape::unescape(&a.value).map(|v| v.into_owned()).unwrap_or_else(|_| a.value.to_string()))
}

/// The sheets of `content.xml`, with cells that hold something.
fn read_sheets(xml: &[u8], notes: &mut Vec<String>) -> Result<Vec<Sheet>> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut sheets: Vec<Sheet> = Vec::new();
    // Where the reader is: tables inside a table are passed over.
    let (mut tables, mut row, mut column) = (0usize, 0u32, 0u32);
    let (mut row_repeat, mut row_from, mut at_column) = (1u32, 0usize, 0u32);
    let mut cell: Option<(Cell, u32)> = None;
    let (mut paragraphs, mut in_text, mut in_note) = (0usize, 0usize, false);
    let mut total = Total::default();
    let mut cut = false;
    // Groups that are open: whether of rows, the first line, and whether it is folded.
    let mut groups: Vec<(bool, u32, bool)> = Vec::new();
    let mut rule_cells: Vec<crate::CellArea> = Vec::new();
    loop {
        let event = reader.read_event().map_err(|e| anyhow!("could not read ods: {e}"))?;
        let (e, empty) = match &event {
            Event::Start(e) => (Some(e), false),
            Event::Empty(e) => (Some(e), true),
            _ => (None, false),
        };
        if let Some(e) = e {
            let count = |name: &str| attr(e, name).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).max(1);
            let hidden = || attr(e, "table:visibility").is_some_and(|v| v != "visible");
            match e.name().as_ref() {
                "table:table" => {
                    if tables == 0 {
                        sheets.push(Sheet { name: attr(e, "table:name").unwrap_or_default(), style: attr(e, "table:style-name"), ..Default::default() });
                        (row, at_column) = (0, 0);
                    }
                    if !empty { tables += 1; }
                }
                _ if tables != 1 => {}
                n @ ("table:table-row-group" | "table:table-column-group") if !empty => {
                    let of_rows = n == "table:table-row-group";
                    groups.push((of_rows, if of_rows { row } else { at_column }, attr(e, "table:display").as_deref() == Some("false")));
                }
                "calcext:conditional-format" => rule_cells = odsrules::areas_in(&attr(e, "calcext:target-range-address").unwrap_or_default()),
                n @ ("calcext:condition" | "calcext:color-scale" | "calcext:data-bar" | "calcext:date-is" | "calcext:icon-set") => if let Some(s) = sheets.last_mut().filter(|s| s.rules.len() < 1_000) {
                    let says = match n {
                        "calcext:condition" => Says::When(attr(e, "calcext:value").unwrap_or_default(), attr(e, "calcext:apply-style-name").unwrap_or_default()),
                        "calcext:data-bar" => Says::Bar(attr(e, "calcext:positive-color").unwrap_or_default(), vec![]),
                        // The last two are read as scales without points, which are refused.
                        _ => Says::Scale(vec![]),
                    };
                    s.rules.push(FileRule { areas: rule_cells.clone(), says });
                },
                "calcext:color-scale-entry" | "calcext:formatting-entry" => {
                    let of = |name: &str| attr(e, name).unwrap_or_default();
                    match sheets.last_mut().and_then(|s| s.rules.last_mut()).map(|r| &mut r.says) {
                        Some(Says::Scale(points)) if points.len() < 4 => points.push((of("calcext:type"), of("calcext:value"), of("calcext:color"))),
                        Some(Says::Bar(_, ends)) if ends.len() < 4 => ends.push((of("calcext:type"), of("calcext:value"))),
                        _ => {}
                    }
                }
                "table:table-column" => {
                    let n = count("table:number-columns-repeated").min(MAX_COLUMNS.saturating_sub(at_column));
                    // The default style of the column's cells comes with the column's own.
                    if let Some(s) = sheets.last_mut() { s.columns.push((at_column, n, attr(e, "table:style-name"), hidden())); }
                    if let (Some(s), Some(style)) = (sheets.last_mut(), attr(e, "table:default-cell-style-name")) { s.columns.push((at_column, n, Some(format!("\0{style}")), false)); }
                    at_column += n;
                }
                "table:table-row" => {
                    row_repeat = count("table:number-rows-repeated");
                    column = 0;
                    if let Some(s) = sheets.last_mut() {
                        row_from = s.cells.len();
                        if row < MAX_ROWS { s.rows.push((row, row_repeat.min(MAX_ROWS - row), attr(e, "table:style-name"), hidden())); }
                    }
                    if empty { row = row.saturating_add(row_repeat); }
                }
                n @ ("table:table-cell" | "table:covered-table-cell") => {
                    let repeat = count("table:number-columns-repeated");
                    let c = Cell {
                        row, column,
                        kind: if n == "table:table-cell" { attr(e, "office:value-type").or_else(|| attr(e, "calcext:value-type")).unwrap_or_default() } else { String::new() },
                        value: ["office:value", "office:date-value", "office:time-value", "office:boolean-value", "office:string-value"].iter().find_map(|a| attr(e, a)).unwrap_or_default(),
                        formula: attr(e, "table:formula").filter(|_| n == "table:table-cell"),
                        style: attr(e, "table:style-name"),
                        span: (count("table:number-columns-spanned"), count("table:number-rows-spanned")),
                        ..Default::default()
                    };
                    paragraphs = 0;
                    if empty { place(&mut sheets, c, repeat, &mut column, &mut total); } else { cell = Some((c, repeat)); }
                }
                "office:annotation" if !empty => { in_note = true; paragraphs = 0; }
                "text:p" => {
                    if let Some((c, _)) = &mut cell {
                        let to = if in_note { &mut c.note } else { &mut c.text };
                        if paragraphs > 0 { to.push('\n'); }
                        paragraphs += 1;
                        if !empty { in_text += 1; }
                    }
                }
                n @ ("text:s" | "text:tab" | "text:line-break") if in_text > 0 => {
                    if let Some((c, _)) = &mut cell {
                        let to = if in_note { &mut c.note } else { &mut c.text };
                        match n { "text:s" => to.push_str(&" ".repeat(count("text:c").min(1000) as usize)), "text:tab" => to.push('\t'), _ => to.push('\n') }
                    }
                }
                "text:a" => if let (Some((c, _)), Some(to)) = (&mut cell, attr(e, "xlink:href")) { if !in_note { c.link.get_or_insert(to); } },
                _ => {}
            }
        }
        match &event {
            Event::Eof => break,
            Event::End(e) => match e.name().as_ref() {
                "table:table" => tables = tables.saturating_sub(1),
                _ if tables != 1 => {}
                "table:table-cell" | "table:covered-table-cell" => if let Some((c, repeat)) = cell.take() { place(&mut sheets, c, repeat, &mut column, &mut total); },
                "table:table-row" => {
                    if let Some(s) = sheets.last_mut() {
                        // Rows that repeat with something in them.
                        let again = row_repeat.min(MAX_ROWS.saturating_sub(row)).saturating_sub(1);
                        let row = &s.cells[row_from..];
                        if again > 0 && !row.is_empty() && total.add(row.len(), row.iter().map(|c| c.bytes() - c.note.len()).sum(), again) {
                            let made: Vec<Cell> = row.to_vec();
                            for i in 1..=again {
                                s.cells.extend(made.iter().map(|c| Cell { row: c.row + i, note: String::new(), ..c.clone() }));
                            }
                        }
                    }
                    row = row.saturating_add(row_repeat);
                }
                "table:table-row-group" | "table:table-column-group" => if let (Some((of_rows, start, collapsed)), Some(s)) = (groups.pop(), sheets.last_mut()) {
                    let (end, to, depth) = (if of_rows { row.min(MAX_ROWS) } else { at_column }, if of_rows { &mut s.row_groups } else { &mut s.column_groups }, groups.iter().filter(|g| g.0 == of_rows).count());
                    if to.len() < 10_000 { to.push((LineGroup { start, count: end.saturating_sub(start), collapsed }, depth)); }
                },
                "office:annotation" => { in_note = false; paragraphs = 0; }
                "text:p" => in_text = in_text.saturating_sub(1),
                _ => {}
            },
            Event::Text(t) if in_text > 0 => if let Some((c, _)) = &mut cell { if in_note { c.note.push_str(t) } else { c.text.push_str(t) } },
            Event::CData(t) if in_text > 0 => if let Some((c, _)) = &mut cell { if in_note { c.note.push_str(t) } else { c.text.push_str(t) } },
            Event::GeneralRef(r) if in_text > 0 => if let Some((c, _)) = &mut cell {
                let t = quick_xml::escape::unescape(&format!("&{};", &**r)).map(|t| t.into_owned()).unwrap_or_default();
                if in_note { c.note.push_str(&t) } else { c.text.push_str(&t) }
            },
            _ => {}
        }
        // Runs of spaces are written as a count, so a text can be longer than the file.
        if cell.as_ref().is_some_and(|(c, _)| (c.text.len() + c.note.len()) as u64 > crate::limits::XLSX_MAX_EXPANDED_BYTES) {
            total.bytes = u64::MAX;
        }
        total.check()?;
        cut |= row > MAX_ROWS && cell.is_some();
    }
    if cut { notes.push("Rows past the last row a sheet has were left out.".into()); }
    Ok(sheets)
}

/// What the cells kept so far take. Counted before a repeated cell or row is copied: a small
/// file can ask for any number of copies of a long text.
#[derive(Default)]
struct Total {
    cells: usize,
    bytes: u64,
}

impl Total {
    /// Count `times` copies of `cells` cells with `bytes` bytes together; whether they fit.
    fn add(&mut self, cells: usize, bytes: usize, times: u32) -> bool {
        self.cells = self.cells.saturating_add(cells.saturating_mul(times as usize));
        self.bytes = self.bytes.saturating_add((bytes as u64).saturating_mul(times as u64));
        self.check().is_ok()
    }

    fn check(&self) -> Result<()> {
        use crate::limits::{TooLarge, XLSX_MAX_CELLS, XLSX_MAX_EXPANDED_BYTES};
        if self.cells > XLSX_MAX_CELLS {
            bail!(TooLarge(format!("this .ods holds more than {XLSX_MAX_CELLS} cells; import large data as a table from CSV or Parquet")));
        }
        if self.bytes > XLSX_MAX_EXPANDED_BYTES {
            bail!(TooLarge(format!("the cells of this .ods hold more than {} MB of text; import large data as a table from CSV or Parquet", XLSX_MAX_EXPANDED_BYTES >> 20)));
        }
        Ok(())
    }
}

/// Keep a cell, as often as it repeats, when it holds something; formats alone are kept for
/// a few.
fn place(sheets: &mut [Sheet], c: Cell, repeat: u32, column: &mut u32, total: &mut Total) {
    let from = *column;
    *column = column.saturating_add(repeat);
    let Some(s) = sheets.last_mut() else { return };
    let filled = !c.kind.is_empty() || c.formula.is_some() || !c.text.is_empty() || !c.note.is_empty() || c.span != (1, 1);
    if !(filled || c.style.is_some() && repeat <= 256) || c.row >= MAX_ROWS {
        return;
    }
    let to = from.saturating_add(repeat).min(MAX_COLUMNS);
    if !total.add(1, c.bytes(), to.saturating_sub(from)) {
        return;
    }
    for i in from..to {
        s.cells.push(Cell { column: i, ..c.clone() });
    }
}

/// The formats of cells, by name, with what they take from their parents.
struct Formats<'a> {
    styles: HashMap<String, &'a Node>,
    data: HashMap<String, &'a Node>,
}

impl Formats<'_> {
    fn style(&self, name: &str) -> Style {
        let mut chain = Vec::new();
        let mut at = Some(name.to_string());
        while let Some(n) = at.take().and_then(|n| self.styles.get(&n)) {
            chain.push(*n);
            if chain.len() > 20 { break; }
            at = n.attr("parent-style-name").map(str::to_string);
        }
        let mut s = Style::default();
        for n in chain.into_iter().rev() {
            if let Some(d) = n.attr("data-style-name").and_then(|d| self.data.get(d)) {
                let code = code_of(d, &self.data, 0);
                if !code.is_empty() { s.num_fmt = code; }
            }
            let mut align = s.alignment.clone().unwrap_or_default();
            if let Some(t) = n.child("text-properties") {
                if let Some(w) = t.attr("font-weight") { s.font.b = w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600); }
                if let Some(i) = t.attr("font-style") { s.font.i = i != "normal"; }
                if let Some(u) = t.attr("text-underline-style") { s.font.u = u != "none"; }
                if let Some(l) = t.attr("text-line-through-style") { s.font.strike = l != "none"; }
                if let Some(c) = t.attr("color").filter(|c| crate::sheets::is_hex_color(c)) { s.font.color = Color::Rgb(c.to_uppercase()); }
                if let Some(z) = t.attr("font-size").and_then(|z| z.strip_suffix("pt")?.parse::<f64>().ok()) { s.font.sz = z.round().clamp(1.0, 400.0) as i32; }
            }
            if let Some(c) = n.child("table-cell-properties") {
                if let Some(b) = c.attr("background-color") { s.fill.color = if crate::sheets::is_hex_color(b) { Color::Rgb(b.to_uppercase()) } else { Color::None }; }
                if let Some(w) = c.attr("wrap-option") { align.wrap_text = w == "wrap"; }
                match c.attr("vertical-align") {
                    Some("top") => align.vertical = VerticalAlignment::Top,
                    Some("middle") => align.vertical = VerticalAlignment::Center,
                    Some("bottom") => align.vertical = VerticalAlignment::Bottom,
                    _ => {}
                }
            }
            if let Some(c) = n.child("table-cell-properties") {
                for (side, at) in [("border-left", &mut s.border.left), ("border-right", &mut s.border.right), ("border-top", &mut s.border.top), ("border-bottom", &mut s.border.bottom)] {
                    if let Some(b) = c.attr(side).or_else(|| c.attr("border")) { *at = odsrules::border_in(b); }
                }
            }
            if let Some(p) = n.child("paragraph-properties") {
                match p.attr("text-align") {
                    Some("start" | "left") => align.horizontal = HorizontalAlignment::Left,
                    Some("center") => align.horizontal = HorizontalAlignment::Center,
                    Some("end" | "right") => align.horizontal = HorizontalAlignment::Right,
                    _ => {}
                }
            }
            s.alignment = (align != Alignment::default()).then_some(align);
        }
        s
    }
}

/// The name of a sheet as the sheets here allow it.
fn sheet_name(name: &str, taken: &mut HashSet<String>) -> String {
    let clean: String = name.chars().map(|c| if "[]*?/\\:".contains(c) || c.is_control() { '_' } else { c }).collect();
    let clean = clean.trim_matches('\'').trim();
    let base: String = if clean.is_empty() { "Sheet".into() } else { clean.chars().take(31).collect() };
    let mut out = base.clone();
    let mut i = 2;
    while !taken.insert(out.to_lowercase()) {
        let end = format!(" ({i})");
        out = base.chars().take(31 - end.len()).collect::<String>() + &end;
        i += 1;
    }
    out
}

/// Read an .ods file into an .xlsx file.
pub(crate) fn as_xlsx(path: &Path) -> Result<AsXlsx> {
    let bytes = std::fs::read(path)?;
    crate::sheets::check_xlsx_size(&bytes).map_err(|e| match e.downcast::<crate::limits::TooLarge>() {
        Ok(t) => anyhow!(crate::limits::TooLarge(t.0.replace(".xlsx", ".ods"))),
        Err(e) => anyhow!(e.to_string().replace("xlsx", "ods")),
    })?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).map_err(|e| anyhow!("could not read ods: {e}"))?;
    let mut part = |name: &str| -> Option<Vec<u8>> {
        let mut out = Vec::new();
        archive.by_name(name).ok()?.take(crate::limits::XLSX_MAX_EXPANDED_BYTES).read_to_end(&mut out).ok()?;
        Some(out)
    };
    if part("META-INF/manifest.xml").is_some_and(|m| String::from_utf8_lossy(&m).contains("encryption-data")) {
        bail!("this .ods has a password; save it without one and import it again");
    }
    let content = part("content.xml").context("could not read ods: it has no content")?;
    let shared = part("styles.xml");
    let frozen = part("settings.xml").map(|s| odsrules::frozen(&s)).unwrap_or_default();
    let mut notes = Vec::new();
    if part("Object 1/content.xml").is_some() || archive.file_names().any(|n| n.is_ok_and(|n| n.starts_with("Pictures/"))) {
        notes.push("Charts, pictures and drawings of an .ods file are not imported.".to_string());
    }

    let own = parse(&content, &["body"])?;
    let shared = shared.map(|s| parse(&s, &["master-styles"])).transpose()?.unwrap_or_default();
    let mut formats = Formats { styles: HashMap::new(), data: HashMap::new() };
    for group in shared.children.iter().chain(&own.children).filter(|n| n.name == "styles" || n.name == "automatic-styles") {
        for n in &group.children {
            let Some(name) = n.attr("name") else { continue };
            match n.name.as_str() {
                "style" => { formats.styles.insert(name.to_string(), n); }
                k if k.ends_with("-style") => { formats.data.insert(name.to_string(), n); }
                _ => {}
            }
        }
    }

    let sheets = read_sheets(&content, &mut notes)?;
    drop(content);
    if sheets.is_empty() {
        bail!("the file has no sheets");
    }
    let e = |e: String| anyhow!("could not read ods: {e}");
    let mut m = Model::new_empty("import", "en", crate::clock::zone(), "en").map_err(e)?;
    let mut taken = HashSet::new();
    let names: Vec<String> = sheets.iter().map(|s| sheet_name(&s.name, &mut taken)).collect();
    let by_old: HashMap<String, String> = sheets.iter().map(|s| s.name.clone()).zip(names.iter().cloned()).collect();
    // The new model has a sheet of its own; the first of the file takes its place.
    for (i, name) in names.iter().enumerate() {
        if i == 0 { m.rename_sheet_by_index(0, name).map_err(e)?; } else { m.add_sheet(name).map_err(e)?; }
    }
    let mut index: HashMap<String, i32> = HashMap::new();
    let mut unread = 0usize;
    let mut extras: Vec<Extras> = Vec::new();
    for (i, s) in sheets.into_iter().enumerate() {
        let at = i as u32;
        let hidden = s.style.as_ref().and_then(|n| formats.styles.get(n)).and_then(|n| n.child("table-properties")).and_then(|p| p.attr("display")) == Some("false");
        let mut column_styles: Vec<(u32, u32, String)> = Vec::new();
        for (from, n, style, hide) in s.columns {
            if let Some(cells) = style.as_ref().and_then(|s| s.strip_prefix('\0')) {
                if cells != "Default" { column_styles.push((from, n, cells.to_string())); }
                continue;
            }
            let wide = style.and_then(|n| formats.styles.get(&n)?.child("table-column-properties")?.attr("column-width").and_then(pixels));
            // A run to the last column says how the empty rest looks.
            for c in from..from + if n > 1_000 { 0 } else { n } {
                if let Some(w) = wide { m.set_column_width(at, c as i32 + 1, w.clamp(1.0, 2_000.0)).map_err(e)?; }
                if hide { m.set_column_hidden(at, c as i32 + 1, true).map_err(e)?; }
            }
        }
        for (from, n, style, hide) in s.rows {
            let props = style.and_then(|n| formats.styles.get(&n)?.child("table-row-properties"));
            // Heights that follow the text are worked out here again.
            let high = props.filter(|p| p.attr("use-optimal-row-height") != Some("true")).and_then(|p| pixels(p.attr("row-height")?));
            for r in from..from + if n > 1_000 { 0 } else { n } {
                if let Some(h) = high { m.set_row_height(at, r as i32 + 1, h.clamp(1.0, 2_000.0)).map_err(e)?; }
                if hide { m.set_row_hidden(at, r as i32 + 1, true).map_err(e)?; }
            }
        }
        if let Some((_, rows, columns)) = frozen.iter().find(|(n, ..)| *n == s.name) {
            m.set_frozen_rows(at, *rows).map_err(e)?;
            m.set_frozen_columns(at, *columns).map_err(e)?;
        }
        let outline = crate::SheetOutline { rows: odsrules::kept_groups(s.row_groups), columns: odsrules::kept_groups(s.column_groups) };
        // A folded group is one whose lines are hidden.
        for g in outline.rows.iter().filter(|g| g.collapsed) {
            for r in g.start..g.start + g.count { m.set_row_hidden(at, r as i32 + 1, true).map_err(e)?; }
        }
        for g in outline.columns.iter().filter(|g| g.collapsed) {
            for c in g.start..g.start + g.count { m.set_column_hidden(at, c as i32 + 1, true).map_err(e)?; }
        }
        let (colors, odd) = odsrules::rules_in(s.rules, |name| formats.styles.get(name).copied().and_then(odsrules::fill_of));
        if odd > 0 { notes.push(format!("{}: {} {} no equal here and {} left out.", names[i], crate::words::counted(odd as u64, "color rule"), crate::words::either(odd as u64, "has", "have"), crate::words::either(odd as u64, "was", "were"))); }
        let mut told = Vec::new();
        for c in s.cells {
            let (r, k) = (c.row as i32 + 1, c.column as i32 + 1);
            if let Some(style) = c.style.clone().or_else(|| column_styles.iter().find(|(from, n, _)| c.column >= *from && c.column - from < *n).map(|(.., s)| s.clone())) {
                let id = *index.entry(style.clone()).or_insert_with(|| {
                    let s = formats.style(&style);
                    m.workbook.styles.get_style_index(&s).unwrap_or_else(|| m.workbook.styles.create_new_style(&s))
                });
                m.workbook.worksheet_mut(at).map_err(e)?.set_cell_style(r, k, id).map_err(e)?;
            }
            let value = match c.kind.as_str() {
                "float" | "percentage" | "currency" => c.value.parse::<f64>().ok(),
                "date" => date_number(&c.value),
                "time" => duration_number(&c.value),
                _ => None,
            };
            let formula = c.formula.as_deref().map(|f| formula_in(f, &by_old));
            let wrote = match &formula {
                Some(Some(f)) => m.update_cell_with_formula(at, r, k, f.clone()).is_ok(),
                _ => false,
            };
            if !wrote {
                unread += formula.is_some() as usize;
                match (value, c.kind.as_str()) {
                    (Some(v), _) => m.update_cell_with_number(at, r, k, v).map_err(e)?,
                    (_, "boolean") => m.update_cell_with_bool(at, r, k, c.value == "true").map_err(e)?,
                    // A date before the calendar, or a text.
                    _ => {
                        let t = if c.kind == "string" && c.text.is_empty() || c.text.is_empty() && !c.value.is_empty() { &c.value } else { &c.text };
                        if !t.is_empty() { m.update_cell_with_text(at, r, k, t).map_err(e)?; }
                    }
                }
            }
            if let Some(to) = c.link.filter(|_| !wrote) {
                let link = match to.strip_prefix('#') {
                    Some(place) => {
                        let place = place.trim_start_matches('$');
                        let (sheet, cell) = place.rsplit_once('.').unwrap_or((place, "A1"));
                        let sheet = sheet.trim_matches('\'').replace("''", "'");
                        Link::Internal { location: format!("'{}'!{cell}", by_old.get(&sheet).unwrap_or(&sheet).replace('\'', "''")), tooltip: None }
                    }
                    None => Link::External { target: to, tooltip: None },
                };
                m.set_cell_link(at, r, k, link).map_err(e)?;
            }
            if c.span != (1, 1) {
                m.workbook.worksheet_mut(at).map_err(e)?.merged_cells.push(MergedCell { row: r, column: k, width: c.span.0.min(MAX_COLUMNS - c.column) as i32, height: c.span.1.min(MAX_ROWS - c.row) as i32 });
            }
            if !c.note.trim().is_empty() {
                told.push(CellNote { row: c.row, column: c.column, text: c.note.trim().chars().take(2_000).collect() });
            }
        }
        if hidden && i > 0 { m.workbook.worksheet_mut(at).map_err(e)?.state = SheetState::Hidden; }
        extras.push(Extras { notes: told, outline, colors });
    }
    // A file is only written from worked-out formulas.
    m.evaluate();
    if unread > 0 {
        notes.push(format!("{unread} formulas could not be read and were imported as their last values."));
    }
    let dir = tempfile::tempdir()?;
    let out = dir.path().join(format!("{}.xlsx", path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "import".into())));
    ironcalc::export::save_xlsx_to_writer(&m, std::io::BufWriter::new(std::fs::File::create(&out)?)).map_err(|e| anyhow!("could not read ods: {e}"))?;
    crate::xlsxparts::add_extras(&out, &extras)?;
    Ok(AsXlsx { path: out, notes, _dir: dir })
}

// ---------------------------------------------------------------- writing

fn color(c: &Color, m: &Model) -> Option<String> {
    let c = match c {
        Color::None => return None,
        Color::Rgb(c) => c.clone(),
        Color::Theme(slot, tint) => m.workbook.theme.resolve(*slot, *tint),
    };
    Some(c).filter(|c| crate::sheets::is_hex_color(c))
}

/// The properties of a style, without its name: cells that look alike share one.
fn style_xml(s: &Style, m: &Model, data: &mut BTreeMap<String, String>) -> String {
    let number = if data.contains_key(&s.num_fmt) { data.get(&s.num_fmt).cloned().filter(|n| !n.is_empty()) } else {
        let name = format!("N{}", data.len() + 1);
        let made = data_style(&s.num_fmt, &name);
        data.insert(s.num_fmt.clone(), if made.is_some() { name.clone() } else { String::new() });
        made.map(|_| name)
    };
    let mut cell = String::new();
    if let Some(c) = color(&s.fill.color, m) { cell += &format!(r#" fo:background-color="{c}""#); }
    for (side, b) in [("left", &s.border.left), ("right", &s.border.right), ("top", &s.border.top), ("bottom", &s.border.bottom)] {
        if let Some(b) = b { cell += &format!(r#" fo:border-{side}="{}""#, odsrules::border_out(b, &color(&b.color, m).unwrap_or_else(|| "#000000".into()))); }
    }
    let mut paragraph = String::new();
    if let Some(a) = &s.alignment {
        if a.wrap_text { cell += r#" fo:wrap-option="wrap""#; }
        match a.vertical { VerticalAlignment::Top => cell += r#" style:vertical-align="top""#, VerticalAlignment::Center => cell += r#" style:vertical-align="middle""#, _ => {} }
        match a.horizontal { HorizontalAlignment::Left => paragraph += "start", HorizontalAlignment::Center => paragraph += "center", HorizontalAlignment::Right => paragraph += "end", _ => {} }
        if !paragraph.is_empty() { cell += r#" style:text-align-source="fix""#; }
    }
    let mut text = String::new();
    if s.font.b { text += r#" fo:font-weight="bold""#; }
    if s.font.i { text += r#" fo:font-style="italic""#; }
    if s.font.u { text += r#" style:text-underline-style="solid" style:text-underline-width="auto" style:text-underline-color="font-color""#; }
    if s.font.strike { text += r#" style:text-line-through-style="solid""#; }
    if s.font.sz != Style::default().font.sz { text += &format!(r#" fo:font-size="{}pt""#, s.font.sz); }
    if let Some(c) = color(&s.font.color, m).filter(|c| !c.eq_ignore_ascii_case("#000000")) { text += &format!(r#" fo:color="{c}""#); }
    let mut out = number.map(|n| format!(r#" style:data-style-name="{n}""#)).unwrap_or_default();
    out.push('>');
    if !cell.is_empty() { out += &format!("<style:table-cell-properties{cell}/>"); }
    if !paragraph.is_empty() { out += &format!(r#"<style:paragraph-properties fo:text-align="{paragraph}"/>"#); }
    if !text.is_empty() { out += &format!("<style:text-properties{text}/>"); }
    out
}

/// Text as paragraphs, with its runs of spaces.
fn paragraphs(t: &str, link: Option<&str>) -> String {
    t.split('\n').map(|line| {
        let mut out = String::new();
        let mut spaces = 0;
        for c in line.chars().map(Some).chain([None]) {
            if c == Some(' ') { spaces += 1; continue; }
            if spaces > 0 {
                // One space may stand between words; the rest is counted.
                if spaces > 1 || out.is_empty() || c.is_none() { out += &format!(r#"<text:s text:c="{spaces}"/>"#); } else { out.push(' '); }
                spaces = 0;
            }
            match c { Some('\t') => out += "<text:tab/>", Some(c) => out += &esc(&c.to_string()), None => {} }
        }
        match link { Some(l) if !out.is_empty() => format!(r#"<text:p><text:a xlink:type="simple" xlink:href="{}">{out}</text:a></text:p>"#, esc(l)), _ => format!("<text:p>{out}</text:p>") }
    }).collect()
}

const SPACES: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2" xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0" office:version="1.3""#;

/// Write the sheets of a model as an .ods file; `told` holds by name what each sheet
/// has beside its cells.
fn write(m: &Model, told: &HashMap<String, Extras>, path: &Path) -> Result<Vec<String>> {
    let e = |e: String| anyhow!("could not write ods: {e}");
    let mut notes = Vec::new();
    let (mut data, mut cells, mut widths, mut heights) = (BTreeMap::new(), BTreeMap::<String, usize>::new(), BTreeMap::<u32, ()>::new(), BTreeMap::<u32, ()>::new());
    let mut by_index: HashMap<i32, String> = HashMap::new();
    let mut dated: HashMap<i32, bool> = HashMap::new();
    let mut body = String::new();
    let (mut frozen, mut rule_styles) = (Vec::new(), Vec::new());
    let nothing = Extras::default();
    for (at, ws) in m.workbook.worksheets.iter().enumerate() {
        let sheet = at as u32;
        if ws.name == crate::xlsx::RECORD_SHEET || ws.state == SheetState::VeryHidden {
            continue;
        }
        let mut rows: BTreeMap<i32, BTreeMap<i32, i32>> = BTreeMap::new();
        for (r, c, cell) in ws.sheet_data.cells() { rows.entry(r).or_default().insert(c, cell.get_style()); }
        let extras = told.get(&ws.name).unwrap_or(&nothing);
        let told = extras.notes.as_slice();
        frozen.push((ws.name.clone(), ws.frozen_rows, ws.frozen_columns));
        let (row_fences, column_fences) = (odsrules::fences(&extras.outline.rows), odsrules::fences(&extras.outline.columns));
        for n in told { rows.entry(n.row as i32 + 1).or_default().entry(n.column as i32 + 1).or_insert(0); }
        for (r, c) in ws.links.keys() { rows.entry(*r).or_default().entry(*c).or_insert(0); }
        for g in &ws.merged_cells { rows.entry(g.row).or_default().entry(g.column).or_insert(0); }
        for r in &ws.rows { if r.custom_height || r.hidden { rows.entry(r.r).or_default(); } }
        let last = rows.values().filter_map(|r| r.keys().next_back()).max().copied().unwrap_or(1)
            .max(ws.cols.iter().filter(|c| c.max - c.min < 1_000).map(|c| c.max).max().unwrap_or(1)).max(column_fences.keys().next_back().map_or(1, |c| *c as i32)).min(MAX_COLUMNS as i32);
        body += &format!(r#"<table:table table:name="{}" table:style-name="{}">"#, esc(&ws.name), if ws.state == SheetState::Visible { "ta1" } else { "ta2" });
        for c in 1..=last {
            if let Some(f) = column_fences.get(&(c as u32 - 1)) { body += &odsrules::fence_xml(f, "column"); }
            let w = ws.get_actual_column_width(c).map_err(e)?.round() as u32;
            widths.insert(w, ());
            body += &format!(r#"<table:table-column table:style-name="co{w}"{}/>"#, if ws.is_column_hidden(c).map_err(e)? { r#" table:visibility="collapse""# } else { "" });
        }
        if let Some(f) = column_fences.get(&(last as u32)) { body += &odsrules::fence_xml(f, "column"); }
        let mut next = 1;
        // Empty rows up to `to`, with the groups that begin and end among them and at `to`.
        let empty = |body: &mut String, mut next: i32, to: i32| {
            for (at, f) in row_fences.range(next as u32 - 1..to as u32) {
                let at = *at as i32 + 1;
                if at > next { *body += &format!(r#"<table:table-row table:number-rows-repeated="{}"><table:table-cell/></table:table-row>"#, at - next); }
                *body += &odsrules::fence_xml(f, "row");
                next = at;
            }
            if to > next { *body += &format!(r#"<table:table-row table:number-rows-repeated="{}"><table:table-cell/></table:table-row>"#, to - next); }
        };
        for (r, row) in &rows {
            empty(&mut body, next, *r);
            next = r + 1;
            let kept = ws.rows.iter().find(|x| x.r == *r);
            let style = kept.filter(|k| k.custom_height).and_then(|_| ws.row_height(*r).ok()).map(|h| { let h = h.round() as u32; heights.insert(h, ()); format!(r#" table:style-name="ro{h}""#) }).unwrap_or_default();
            body += &format!("<table:table-row{style}{}>", if kept.is_some_and(|k| k.hidden) { r#" table:visibility="collapse""# } else { "" });
            let mut at = 1;
            for (c, style) in row {
                if *c > at { body += &format!(r#"<table:table-cell table:number-columns-repeated="{}"/>"#, c - at); }
                at = c + 1;
                let look = by_index.entry(*style).or_insert_with(|| {
                    let xml = m.get_style_for_cell(sheet, *r, *c).map(|s| style_xml(&s, m, &mut data)).unwrap_or_default();
                    if xml == ">" || xml.is_empty() { return String::new(); }
                    let n = cells.len() + 1;
                    format!("ce{}", cells.entry(xml).or_insert(n))
                }).clone();
                let covered = ws.is_covered_cell(*r, *c);
                let mut attrs = if look.is_empty() { String::new() } else { format!(r#" table:style-name="{look}""#) };
                if let Some(g) = ws.merged_cells.iter().find(|g| (g.row, g.column) == (*r, *c)) {
                    attrs += &format!(r#" table:number-columns-spanned="{}" table:number-rows-spanned="{}""#, g.width, g.height);
                }
                if let Some(f) = m.get_cell_formula(sheet, *r, *c).map_err(e)? { attrs += &format!(r#" table:formula="{}""#, esc(&formula_out(&f))); }
                let shown = m.get_formatted_cell_value(sheet, *r, *c).map_err(e)?;
                let mut text = shown.clone();
                if !covered {
                    match m.get_cell_value_by_index(sheet, *r, *c).map_err(e)? {
                        // A number with a format of dates is a date, when the text of one says it exactly.
                        CellValue::Number(n) if n.is_finite() => match dated.entry(*style).or_insert_with(|| m.get_style_for_cell(sheet, *r, *c).is_ok_and(|s| data_style(&s.num_fmt, "").is_some_and(|d| d.starts_with("<number:date-style")))).then(|| date_text(n)).flatten() {
                            Some(d) => attrs += &format!(r#" office:value-type="date" office:date-value="{d}""#),
                            None => attrs += &format!(r#" office:value-type="float" office:value="{n}""#),
                        },
                        CellValue::Boolean(b) => attrs += &format!(r#" office:value-type="boolean" office:boolean-value="{b}""#),
                        CellValue::String(s) => { attrs += r#" office:value-type="string""#; text = s; }
                        _ => {}
                    }
                }
                let link = ws.links.get(&(*r, *c)).map(|l| match l {
                    Link::External { target, .. } => target.clone(),
                    Link::Internal { location, .. } => format!("#{}", location.rsplit_once('!').map_or(location.clone(), |(s, c)| format!("{s}.{}", c.replace('$', "")))),
                });
                let note = told.iter().find(|n| (n.row as i32 + 1, n.column as i32 + 1) == (*r, *c)).map(|n| format!("<office:annotation>{}</office:annotation>", paragraphs(&n.text, None))).unwrap_or_default();
                let inside = note + &if text.is_empty() { String::new() } else { paragraphs(&text, link.as_deref()) };
                let tag = if covered { "table:covered-table-cell" } else { "table:table-cell" };
                body += &if inside.is_empty() { format!("<{tag}{attrs}/>") } else { format!("<{tag}{attrs}>{inside}</{tag}>") };
            }
            if row.is_empty() { body += "<table:table-cell/>"; }
            body += "</table:table-row>";
        }
        if rows.is_empty() && row_fences.is_empty() { body += "<table:table-row><table:table-cell/></table:table-row>"; }
        if let Some(end) = row_fences.keys().next_back().map(|r| *r as i32 + 1).filter(|end| *end >= next) { empty(&mut body, next, end); }
        body += &odsrules::rules_out(&ws.name, &extras.colors, &mut rule_styles);
        body += "</table:table>";
    }
    let length = |px: &u32| format!("{:.4}in", *px as f64 / 96.0);
    let mut styles = String::from(r#"<style:style style:name="ta1" style:family="table"><style:table-properties table:display="true"/></style:style><style:style style:name="ta2" style:family="table"><style:table-properties table:display="false"/></style:style>"#);
    for w in widths.keys() { styles += &format!(r#"<style:style style:name="co{w}" style:family="table-column"><style:table-column-properties style:column-width="{}"/></style:style>"#, length(w)); }
    for h in heights.keys() { styles += &format!(r#"<style:style style:name="ro{h}" style:family="table-row"><style:table-row-properties style:row-height="{}" style:use-optimal-row-height="false"/></style:style>"#, length(h)); }
    for (code, name) in &data {
        if let Some(d) = data_style(code, name) { styles += &d; }
        if code.contains(';') && notes.len() < 100 { notes.push(format!("The number format {code} is written with its first part only.")); }
    }
    let mut looks: Vec<(&String, &usize)> = cells.iter().collect();
    looks.sort_by_key(|(_, n)| **n);
    for (xml, n) in looks { styles += &format!(r#"<style:style style:name="ce{n}" style:family="table-cell" style:parent-style-name="Default"{xml}</style:style>"#); }
    let head = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
    let kind = "application/vnd.oasis.opendocument.spreadsheet";
    let mut out = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(path)?));
    let options = |how| zip::write::SimpleFileOptions::default().compression_method(how);
    // The kind of file comes first and as it is, so that programs can tell.
    for (name, how, text) in [
        ("mimetype", zip::CompressionMethod::Stored, kind.to_string()),
        ("content.xml", zip::CompressionMethod::Deflated, format!("{head}<office:document-content {SPACES}><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{body}</office:spreadsheet></office:body></office:document-content>")),
        ("styles.xml", zip::CompressionMethod::Deflated, format!(r#"{head}<office:document-styles {SPACES}><office:styles><style:style style:name="Default" style:family="table-cell"/>{}</office:styles></office:document-styles>"#, odsrules::styles_out(&rule_styles))),
        ("settings.xml", zip::CompressionMethod::Deflated, format!("{head}{}", odsrules::settings_xml(&frozen))),
        ("META-INF/manifest.xml", zip::CompressionMethod::Deflated, format!(r#"{head}<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:version="1.3" manifest:media-type="{kind}"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="settings.xml" manifest:media-type="text/xml"/></manifest:manifest>"#)),
    ] {
        out.start_file(name, options(how)).map_err(|e| anyhow!("{e}"))?;
        out.write_all(text.as_bytes())?;
    }
    out.finish().map_err(|e| anyhow!("could not write ods: {e}"))?.flush()?;
    Ok(notes)
}

impl Reader {
    /// Export the sheets, and with `tables` every Table as a sheet, as an .ods file. Returns the
    /// notes: what was cut, left out or written as values.
    pub fn export_ods(&self, path: &Path, functions: &[String], tables: bool) -> Result<Vec<String>> {
        Ok(self.export_ods_report(path, functions, tables)?.notes)
    }

    /// [`Reader::export_ods`], saying also how much of each table the file holds.
    pub fn export_ods_report(&self, path: &Path, functions: &[String], tables: bool) -> Result<crate::xlsx::SheetsExport> {
        let dir = tempfile::tempdir()?;
        let xlsx = dir.path().join("sheets.xlsx");
        let (mut notes, records) = self.export_xlsx_cells(&xlsx, functions, tables)?;
        let m = ironcalc::import::load_from_xlsx_bytes(&std::fs::read(&xlsx)?, "export", "en", crate::clock::zone()).map_err(|e| anyhow!("could not read the exported sheets back: {e}"))?;
        let mut m = Model::from_workbook(m, "en").map_err(|e| anyhow!(e))?;
        m.evaluate();
        let sheets = self.sheets().list();
        let told = sheets.into_iter().map(|s| {
            let rules: crate::SheetRules = self.thing(s.index)?;
            Ok((s.name, Extras { notes: self.cell_notes(s.index)?, outline: self.sheet_outline(s.index)?, colors: rules.colors }))
        }).collect::<Result<HashMap<_, _>>>()?;
        // An .ods file has no record of its tables: they come back as sheets.
        for n in &mut notes {
            if let Some(kept) = n.strip_suffix(crate::xlsx::FORMULA_BACK) {
                *n = kept.to_string();
            }
        }
        notes.extend(write(&m, &told, path)?);
        let mut lost = Vec::new();
        self.left_out_of_ods(&mut lost)?;
        notes.extend(lost.into_iter().map(|l| format!("not in the file: {l}")));
        Ok(crate::xlsx::SheetsExport { notes, tables: records.into_iter().map(Into::into).collect() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_go_both_ways() {
        let names = HashMap::from([("A/B".to_string(), "A_B".to_string())]);
        for (of, here) in [
            ("of:=SUM([.A1:.B2];[$Other.C3])", "=SUM(A1:B2,'Other'!C3)"),
            ("of:=IF([.A1]=\"a;[b]\";{1;2|3;4};[$'It''s'.$B$2])", "=IF(A1=\"a;[b]\",{1,2;3,4},'It''s'!$B$2)"),
            ("of:=COM.MICROSOFT.XLOOKUP([.A1];[.B:.B];[$'A/B'.C1:.C9])", "=XLOOKUP(A1,B:B,'A_B'!C1:C9)"),
            ("of:=[.#REF!]+1.5", "=#REF!+1.5"),
            ("msoxl:=A1+1", "=A1+1"),
        ] {
            assert_eq!(formula_in(of, &names).as_deref(), Some(here));
        }
        for odd in ["of:=[']", "of:=['a.b]", "of:=[", "of:=[.]", "of:=[$]"] {
            assert_eq!(formula_in(odd, &names), None, "{odd}");
        }
        assert_eq!(formula_in("of:=['file:///x.ods'#$S.A1]", &names), None);
        for (here, of) in [
            ("=SUM(A1:B2,Other!C3)*LOG10($A$1)", "of:=SUM([.A1:.B2];[$'Other'.C3])*LOG10([.$A$1])"),
            ("='It''s'!A1&\"A1,B2\"", "of:=[$'It''s'.A1]&\"A1,B2\""),
            ("=_xlfn.XLOOKUP(rate,B:B,2:3,{1,2;3,4})+1.5E3", "of:=XLOOKUP(rate;[.B:.B];[.2:.3];{1;2|3;4})+1.5E3"),
            ("=1E-3*A1+2e+5", "of:=1E-3*[.A1]+2e+5"),
        ] {
            assert_eq!(formula_out(here), of);
        }
    }

    #[test]
    fn number_formats_go_both_ways() {
        for code in ["0.00", "#,##0.00", "0%", "yyyy-mm-dd", "dd/mm/yyyy hh:mm", "$#,##0.00", "0.0#", "0.00E+00", "[h]:mm:ss", "d mmmm yyyy", "h:mm AM/PM", "@"] {
            let xml = format!(r#"<x xmlns:number="n" xmlns:style="s">{}</x>"#, data_style(code, "N1").unwrap());
            let tree = parse(xml.as_bytes(), &[]).unwrap();
            assert_eq!(code_of(&tree.children[0], &HashMap::new(), 0), code);
        }
        assert_eq!(data_style("General", "N1"), None);
    }

    #[test]
    fn dates_and_lengths_are_numbers() {
        assert_eq!(date_number("1900-03-01"), Some(61.0));
        assert_eq!(date_number("2026-12-23T12:00:00"), Some(46_379.5));
        for text in ["2026-12-23", "1900-03-01", "2026-12-23T12:00:00", "2026-12-23T10:11:12.123456", "9999-12-31T23:59:59"] {
            assert_eq!(date_number(text).and_then(date_text).as_deref().and_then(date_number), date_number(text), "{text}");
        }
        for text in ["2025-01-01T08:52:30", "2025-01-01T09:29:30", "2026-12-23T10:11:12.123456"] {
            assert_eq!(date_number(text).and_then(date_text).as_deref(), Some(text));
        }
        assert_eq!(date_text(46_379.5).as_deref(), Some("2026-12-23T12:00:00"));
        assert_eq!((date_text(60.0), date_text(0.5), date_text(-3.0)), (None, None, None));
        assert_eq!(duration_number("PT36H30M00S"), Some(36.5 / 24.0));
        assert_eq!(pixels("2.54cm"), Some(96.0));
        assert_eq!(pixels("wide"), None);
    }

    /// G3 of security review 2: what repeats is counted before it is copied.
    #[test]
    fn repeated_text_is_refused_before_it_is_copied() {
        let read = |rows: &str| {
            let xml = format!(r#"<office:body><office:spreadsheet><table:table table:name="S">{rows}</table:table></office:spreadsheet></office:body>"#);
            read_sheets(xml.as_bytes(), &mut Vec::new())
        };
        let cell = |repeat: u32, text: &str| format!(r#"<table:table-cell table:number-columns-repeated="{repeat}" office:value-type="string"><text:p>{text}</text:p></table:table-cell>"#);
        let long = "a".repeat(1 << 20);
        let began = std::time::Instant::now();
        for rows in [
            format!("<table:table-row>{}</table:table-row>", cell(16_384, &long)),
            format!(r#"<table:table-row table:number-rows-repeated="1000">{}</table:table-row>"#, cell(1, &long)),
            // The same as an attribute, as a formula, and as spaces that are only a number.
            format!(r#"<table:table-row><table:table-cell table:number-columns-repeated="16384" office:value-type="string" office:string-value="{long}"/></table:table-row>"#),
            format!(r#"<table:table-row><table:table-cell table:number-columns-repeated="16384" table:formula="of:=&quot;{long}&quot;"/></table:table-row>"#),
            format!("<table:table-row>{}</table:table-row>", cell(1, &r#"<text:s text:c="1000"/>"#.repeat(300_000))),
            // Few bytes, too many cells.
            format!(r#"<table:table-row table:number-rows-repeated="1000000">{}</table:table-row>"#, cell(16_384, "x")),
        ] {
            let e = read(&rows).err().expect("it is too large");
            assert!(e.downcast_ref::<crate::limits::TooLarge>().is_some(), "{e:#}");
        }
        assert!(began.elapsed() < std::time::Duration::from_secs(30), "{:?}", began.elapsed());
        let sheets = read(&format!(r#"<table:table-row table:number-rows-repeated="3">{}</table:table-row>"#, cell(2, "ok"))).unwrap();
        let at: Vec<(u32, u32, &str)> = sheets[0].cells.iter().map(|c| (c.row, c.column, c.text.as_str())).collect();
        assert_eq!(at, [(0, 0, "ok"), (0, 1, "ok"), (1, 0, "ok"), (1, 1, "ok"), (2, 0, "ok"), (2, 1, "ok")]);
    }
}
