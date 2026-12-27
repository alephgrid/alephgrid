//! Flash fill: a few results typed next to a column show what is wanted; the pattern is found
//! by trying every way the pieces of a row can be put together to give them. Nothing leaves the
//! computer and nothing is guessed that the examples do not show.
//!
//! A pattern is a list of pieces: words, numbers and parts of the cells to the left and right,
//! in another case, dates and numbers written another way, and fixed text between them.

use std::collections::{BinaryHeap, HashMap, HashSet};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheets::series::{civil_from_serial, serial_from_civil};
use crate::sheets::whatif::Held;
use crate::sheets::{column_name, literal_text, CellArea, SheetInput};
use crate::Reader;

const MAX_ROWS: u32 = 50_000;
/// Cells to the left and right that are looked at.
const MAX_SOURCES: usize = 20;
const MAX_EXAMPLES: usize = 20;
/// The longest text taken apart.
const MAX_TEXT: usize = 400;
/// Partial patterns looked at before giving up.
const MAX_STATES: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FlashFill {
    /// What to write where; nothing is written yet.
    pub cells: Vec<SheetInput>,
    /// The same as it will read on screen.
    pub shown: Vec<String>,
    /// The pattern in words.
    pub pattern: String,
    /// How many typed cells showed it.
    pub examples: u32,
    /// Rows the pattern does not fit; they stay empty.
    pub left_out: u32,
    /// The cells the values come from. Send them along when writing: their labels go along.
    pub reads: Vec<crate::SheetRange>,
}

/// One cell of a row the pattern reads.
#[derive(Debug, Clone, Default)]
struct Source {
    text: String,
    number: Option<f64>,
    /// Days, as spreadsheets count them.
    date: Option<i64>,
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Cut {
    All,
    /// A run of letters, digits or both, counted from 0; negative ones from the end.
    Letters(i32),
    Digits(i32),
    Word(i32),
    /// What lies between two of these characters.
    Field(char, i32),
    /// Everything after the first, or before the last, of these characters.
    After(char),
    Before(char),
    /// From one character to another, each counted from the start (true) or the end.
    Span((bool, u16), (bool, u16)),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Case {
    Same,
    Upper,
    Lower,
    Proper,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum DatePart {
    Year,
    ShortYear,
    Month,
    MonthTwo,
    MonthName,
    MonthShort,
    Day,
    DayTwo,
    Weekday,
    WeekdayShort,
}

const DATE_PARTS: [DatePart; 10] = [
    DatePart::Year, DatePart::ShortYear, DatePart::MonthTwo, DatePart::Month, DatePart::MonthName,
    DatePart::MonthShort, DatePart::DayTwo, DatePart::Day, DatePart::Weekday, DatePart::WeekdayShort,
];

/// A piece of a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Piece {
    Fixed(String),
    /// Part of a source; `first` keeps so many characters of it (negative: the last ones).
    Part { source: usize, cut: Cut, first: i32, case: Case },
    Date(usize, DatePart),
    /// Decimals, a comma between thousands, and a width to fill with zeros.
    Number { source: usize, decimals: u8, thousands: bool, width: u8 },
}

fn runs(text: &str, belongs: impl Fn(char) -> bool) -> Vec<&str> {
    text.split(|c: char| !belongs(c)).filter(|s| !s.is_empty()).collect()
}

fn nth<'a>(list: &[&'a str], i: i32) -> Option<&'a str> {
    let at = if i < 0 { list.len() as i32 + i } else { i };
    usize::try_from(at).ok().and_then(|i| list.get(i)).copied()
}

fn proper(text: &str) -> String {
    let mut start = true;
    text.chars().flat_map(|c| {
        let out: Vec<char> = if start { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
        start = !c.is_alphanumeric() && c != '\'';
        out
    }).collect()
}

fn letter(c: char) -> bool {
    c.is_alphabetic() || c == '\''
}

fn cut(text: &str, how: Cut) -> Option<String> {
    let out = match how {
        Cut::All => text.trim().to_string(),
        Cut::Letters(i) => nth(&runs(text, letter), i)?.to_string(),
        Cut::Digits(i) => nth(&runs(text, |c| c.is_ascii_digit()), i)?.to_string(),
        Cut::Word(i) => nth(&text.split_whitespace().collect::<Vec<_>>(), i)?.to_string(),
        Cut::Field(by, i) => {
            let fields: Vec<&str> = text.split(by).map(str::trim).collect();
            if fields.len() < 2 { return None; }
            nth(&fields, i)?.to_string()
        }
        Cut::After(by) => text.split_once(by)?.1.trim().to_string(),
        Cut::Before(by) => text.rsplit_once(by)?.0.trim().to_string(),
        Cut::Span(a, b) => {
            let chars: Vec<char> = text.chars().collect();
            let place = |(front, n): (bool, u16)| if front { Some(n as usize) } else { chars.len().checked_sub(n as usize) };
            let (a, b) = (place(a)?, place(b)?);
            chars.get(a..b)?.iter().collect()
        }
    };
    (!out.is_empty()).then_some(out)
}

fn group(digits: &str) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Piece {
    /// Which source it reads.
    fn source(&self) -> Option<usize> {
        match self {
            Piece::Fixed(_) => None,
            Piece::Part { source, .. } | Piece::Date(source, _) | Piece::Number { source, .. } => Some(*source),
        }
    }

    /// The text it gives for one row; `None` when the row has no such part.
    fn read(&self, row: &[Source]) -> Option<String> {
        match self {
            Piece::Fixed(t) => Some(t.clone()),
            Piece::Part { source, cut: how, first, case } => {
                let t = cut(&row[*source].text, *how)?;
                let t: String = match *first {
                    0 => t,
                    n if n > 0 => t.chars().take(n as usize).collect(),
                    n => { let skip = t.chars().count().saturating_sub(-n as usize); t.chars().skip(skip).collect() }
                };
                Some(match case { Case::Same => t, Case::Upper => t.to_uppercase(), Case::Lower => t.to_lowercase(), Case::Proper => proper(&t) })
            }
            Piece::Date(source, part) => {
                let serial = row[*source].date?;
                let (y, m, d) = civil_from_serial(serial);
                // Serial 2 is a Monday.
                let weekday = DAYS[(serial - 2).rem_euclid(7) as usize];
                Some(match part {
                    DatePart::Year => format!("{y:04}"),
                    DatePart::ShortYear => format!("{:02}", y % 100),
                    DatePart::Month => m.to_string(),
                    DatePart::MonthTwo => format!("{m:02}"),
                    DatePart::MonthName => MONTHS[m as usize - 1].into(),
                    DatePart::MonthShort => MONTHS[m as usize - 1][..3].into(),
                    DatePart::Day => d.to_string(),
                    DatePart::DayTwo => format!("{d:02}"),
                    DatePart::Weekday => weekday.into(),
                    DatePart::WeekdayShort => weekday[..3].into(),
                })
            }
            Piece::Number { source, decimals, thousands, width } => {
                let n = row[*source].number.filter(|n| n.abs() < 1e15)?;
                let t = format!("{:.*}", *decimals as usize, n.abs());
                let (whole, rest) = t.split_once('.').map_or((t.as_str(), None), |(a, b)| (a, Some(b)));
                let whole = if *thousands { group(whole) } else { format!("{whole:0>width$}", width = *width as usize) };
                Some(format!("{}{whole}{}", if n < 0.0 { "-" } else { "" }, rest.map(|r| format!(".{r}")).unwrap_or_default()))
            }
        }
    }

    /// How unlikely it is; the pattern with the least sum is taken first.
    fn cost(&self) -> u32 {
        let index = |i: i32| if i >= 0 { (i.unsigned_abs() * 3).min(30) } else { ((-i - 1) as u32 * 3 + 1).min(30) };
        match self {
            // Letters and digits that stand in no cell are more likely missing from the pattern.
            Piece::Fixed(t) => t.chars().map(|c| if c.is_alphanumeric() { 26 } else { 5 }).sum(),
            Piece::Part { source, cut, first, case } => {
                (match cut {
                    Cut::All => 8,
                    Cut::Word(i) => 14 + index(*i),
                    Cut::Letters(i) | Cut::Digits(i) => 15 + index(*i),
                    Cut::Field(_, i) => 14 + index(*i),
                    Cut::After(_) | Cut::Before(_) => 17,
                    Cut::Span(..) => 28,
                }) + match first.abs() {
                    0 => 0,
                    1 => 6,
                    // Three letters of a text are more likely its first word than a count.
                    _ => 9,
                } + if *case == Case::Same { 0 } else { 3 } + *source as u32
            }
            Piece::Date(source, part) => 11 + *source as u32 + matches!(part, DatePart::ShortYear | DatePart::Month | DatePart::Day) as u32,
            Piece::Number { source, decimals, thousands, width } => 14 + *source as u32 + *decimals as u32 / 2 + !*thousands as u32 + if *width > 1 { 2 } else { 0 },
        }
    }

    fn words(&self, names: &[String]) -> String {
        let count = |i: i32, what: &str| match i {
            0 => format!("the first {what}"),
            1 => format!("the second {what}"),
            2 => format!("the third {what}"),
            -1 => format!("the last {what}"),
            i if i < 0 => format!("{what} {} from the end", -i),
            i => format!("{what} {}", i + 1),
        };
        match self {
            Piece::Fixed(t) => format!("“{t}”"),
            Piece::Part { source, cut, first, case } => {
                let whole = match cut {
                    Cut::All => names[*source].clone(),
                    Cut::Word(i) => format!("{} of {}", count(*i, "word"), names[*source]),
                    Cut::Letters(i) => format!("{} of {}", count(*i, "run of letters"), names[*source]),
                    Cut::Digits(i) => format!("{} of {}", count(*i, "number"), names[*source]),
                    Cut::Field(by, i) => format!("{} of {} between “{by}”", count(*i, "part"), names[*source]),
                    Cut::After(by) => format!("{} after the first “{by}”", names[*source]),
                    Cut::Before(by) => format!("{} before the last “{by}”", names[*source]),
                    Cut::Span(..) => format!("some characters of {} by their place", names[*source]),
                };
                let part = match first { 0 => whole, 1 => format!("the first letter of {whole}"), n if *n > 0 => format!("the first {n} characters of {whole}"), n => format!("the last {} characters of {whole}", -n) };
                match case { Case::Same => part, Case::Upper => format!("{part} in capitals"), Case::Lower => format!("{part} in small letters"), Case::Proper => format!("{part} with a capital for each word") }
            }
            Piece::Date(source, part) => format!("the {} of {}", match part {
                DatePart::Year | DatePart::ShortYear => "year",
                DatePart::Month | DatePart::MonthTwo | DatePart::MonthName | DatePart::MonthShort => "month",
                DatePart::Day | DatePart::DayTwo => "day",
                DatePart::Weekday | DatePart::WeekdayShort => "weekday",
            }, names[*source]),
            Piece::Number { source, .. } => format!("{} written as a number", names[*source]),
        }
    }
}

/// Every piece that gives the beginning of `rest` for this row.
fn pieces(row: &[Source], rest: &str) -> Vec<(Piece, usize)> {
    let mut out: Vec<(Piece, usize)> = Vec::new();
    let mut found: HashSet<Piece> = HashSet::new();
    let mut add = |piece: Piece, text: &str| {
        if !text.is_empty() && rest.starts_with(text) && found.insert(piece.clone()) {
            out.push((piece, text.len()));
        }
    };
    for (source, s) in row.iter().enumerate() {
        if s.text.trim().is_empty() {
            continue;
        }
        let mut cuts = vec![Cut::All];
        let both = |n: usize| (0..n.min(12) as i32).chain((1..=n.min(12) as i32).map(|i| -i));
        cuts.extend(both(s.text.split_whitespace().count()).map(Cut::Word));
        cuts.extend(both(runs(&s.text, letter).len()).map(Cut::Letters));
        cuts.extend(both(runs(&s.text, |c| c.is_ascii_digit()).len()).map(Cut::Digits));
        let marks: std::collections::BTreeSet<char> = s.text.chars().filter(|c| !c.is_alphanumeric() && !c.is_whitespace()).collect();
        for by in marks.into_iter().take(8) {
            cuts.extend(both(s.text.split(by).count()).map(|i| Cut::Field(by, i)));
            cuts.extend([Cut::After(by), Cut::Before(by)]);
        }
        cuts.extend([Cut::After(' '), Cut::Before(' ')]);
        for how in cuts {
            let Some(text) = cut(&s.text, how) else { continue };
            let length = text.chars().count() as i32;
            for case in [Case::Same, Case::Upper, Case::Lower, Case::Proper] {
                let cased = match case { Case::Same => text.clone(), Case::Upper => text.to_uppercase(), Case::Lower => text.to_lowercase(), Case::Proper => proper(&text) };
                // Another case that changes nothing here may still be what is meant; it costs more.
                add(Piece::Part { source, cut: how, first: 0, case }, &cased);
                for n in 1..length.min(5) {
                    let head: String = cased.chars().take(n as usize).collect();
                    add(Piece::Part { source, cut: how, first: n, case }, &head);
                    if case != Case::Proper {
                        let tail: String = cased.chars().skip((length - n) as usize).collect();
                        add(Piece::Part { source, cut: how, first: -n, case }, &tail);
                    }
                }
            }
        }
        // By place: the longest match from every character on.
        let chars: Vec<char> = s.text.chars().collect();
        let wanted: Vec<char> = rest.chars().take(chars.len()).collect();
        for a in 0..chars.len() {
            let n = chars[a..].iter().zip(&wanted).take_while(|(x, y)| x == y).count();
            if n >= 2 {
                let text: String = chars[a..a + n].iter().collect();
                let (len, b) = (chars.len(), a + n);
                for from in [(true, a as u16), (false, (len - a) as u16)] {
                    for to in [(true, b as u16), (false, (len - b) as u16)] {
                        add(Piece::Part { source, cut: Cut::Span(from, to), first: 0, case: Case::Same }, &text);
                    }
                }
            }
        }
        if s.date.is_some() {
            for part in DATE_PARTS {
                let p = Piece::Date(source, part);
                if let Some(t) = p.read(row) { add(p, &t); }
            }
        }
        if s.number.is_some() && s.date.is_none() {
            for decimals in 0..=4 {
                for (thousands, width) in [(true, 1), (false, 1), (false, 2), (false, 3), (false, 4), (false, 5), (false, 6), (false, 8), (false, 10)] {
                    let p = Piece::Number { source, decimals, thousands, width };
                    if let Some(t) = p.read(row) { add(p, &t); }
                }
            }
        }
    }
    if let Some(c) = rest.chars().next() {
        add(Piece::Fixed(c.to_string()), &c.to_string());
    }
    out
}

#[derive(PartialEq, Eq)]
struct State {
    cost: u32,
    turn: usize,
    at: Vec<usize>,
    pieces: Vec<Piece>,
}

impl Ord for State {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        // The cheapest first; among equals the one found first.
        o.cost.cmp(&self.cost).then(o.turn.cmp(&self.turn))
    }
}
impl PartialOrd for State {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

/// What a piece costs more or less because of the ones before it.
fn beside(before: &[Piece], piece: &Piece) -> i32 {
    use DatePart::{DayTwo, MonthName, MonthShort};
    match piece {
        // Characters by place mostly go on where the last ones ended.
        Piece::Part { source, cut: Cut::Span(from, _), .. } => {
            let end = before.iter().rev().find_map(|p| match p {
                Piece::Part { source: s, cut: Cut::Span(_, to), first: 0, .. } if s == source => Some(*to),
                Piece::Part { source: s, cut: Cut::All, first, .. } if s == source && *first > 0 => Some((true, *first as u16)),
                _ => None,
            });
            if end == Some(*from) { -6 } else { 0 }
        }
        // Beside a month's name a day is written without a zero.
        Piece::Date(_, DayTwo) if before.iter().any(|p| matches!(p, Piece::Date(_, MonthName | MonthShort))) => 2,
        Piece::Date(_, MonthName | MonthShort) if before.iter().any(|p| matches!(p, Piece::Date(_, DayTwo))) => 2,
        _ => 0,
    }
}

/// Whether pieces show a pattern. Fixed text alone does not. Neither do, in a single example,
/// letters picked one by one with others added: any word, such as a heading, can be spelled so.
fn telling(pieces: &[Piece], examples: &[(&[Source], &str)]) -> bool {
    let picked = |p: &Piece| match p {
        Piece::Fixed(_) => true,
        Piece::Part { .. } => p.read(examples[0].0).is_none_or(|t| t.chars().count() < 2),
        _ => false,
    };
    let added = pieces.iter().any(|p| matches!(p, Piece::Fixed(t) if t.chars().any(char::is_alphanumeric)));
    pieces.iter().any(|p| !matches!(p, Piece::Fixed(_))) && !(examples.len() == 1 && added && pieces.iter().all(picked))
}

/// The likeliest patterns that give every example, the best first.
fn patterns(examples: &[(&[Source], &str)], most: usize) -> Vec<Vec<Piece>> {
    let mut out = Vec::new();
    let mut heap = BinaryHeap::new();
    let mut been: HashMap<Vec<usize>, usize> = HashMap::new();
    let mut turn = 0;
    heap.push(State { cost: 0, turn, at: vec![0; examples.len()], pieces: vec![] });
    while let Some(state) = heap.pop() {
        let ends = state.at.iter().zip(examples).filter(|(at, e)| **at == e.1.len()).count();
        if ends == examples.len() {
            if telling(&state.pieces, examples) {
                out.push(joined(state.pieces));
                if out.len() == most {
                    break;
                }
            }
            continue;
        }
        if ends > 0 {
            continue;
        }
        // The few cheapest ways to one place are enough.
        let visits = been.entry(state.at.clone()).or_default();
        *visits += 1;
        if *visits > 6 || turn > MAX_STATES {
            continue;
        }
        for (piece, length) in pieces(examples[0].0, &examples[0].1[state.at[0]..]) {
            let mut at = Vec::with_capacity(examples.len());
            at.push(state.at[0] + length);
            for ((row, wanted), from) in examples.iter().zip(&state.at).skip(1) {
                match piece.read(row) {
                    Some(t) if !t.is_empty() && wanted[*from..].starts_with(&t) => at.push(from + t.len()),
                    _ => break,
                }
            }
            if at.len() == examples.len() {
                turn += 1;
                let mut pieces = state.pieces.clone();
                let cost = (state.cost + piece.cost()).saturating_add_signed(beside(&pieces, &piece));
                pieces.push(piece);
                heap.push(State { cost, turn, at, pieces });
            }
        }
    }
    out
}

/// Fixed characters side by side as one text.
fn joined(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for p in pieces {
        match (out.last_mut(), p) {
            (Some(Piece::Fixed(a)), Piece::Fixed(b)) => a.push_str(&b),
            (_, p) => out.push(p),
        }
    }
    out
}

fn write(pattern: &[Piece], row: &[Source]) -> Option<String> {
    pattern.iter().map(|p| p.read(row)).collect()
}

/// A date written year first, or with the month's name.
fn date_of(text: &str) -> Option<i64> {
    let t = text.trim();
    let parts: Vec<&str> = t.split(['-', '/', '.', ' ', ',']).filter(|p| !p.is_empty()).collect();
    let [a, b, c] = parts[..] else { return None };
    let month = |t: &str| MONTHS.iter().position(|m| t.len() >= 3 && t.is_char_boundary(3) && (m.eq_ignore_ascii_case(t) || m[..3].eq_ignore_ascii_case(t))).map(|i| i as u32 + 1);
    let year = |t: &str| (t.len() == 4).then(|| t.parse::<i64>().ok()).flatten().filter(|y| (1900..=9999).contains(y));
    let (y, m, d) = if let Some(y) = year(a) {
        (y, b.parse().ok().or_else(|| month(b))?, c.parse::<u32>().ok()?)
    } else if let (Some(m), Some(y)) = (month(b), year(c)) {
        (y, m, a.parse().ok()?)
    } else if let (Some(m), Some(y)) = (month(a), year(c)) {
        (y, m, b.parse().ok()?)
    } else {
        return None;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let serial = serial_from_civil(y, m, d);
    (civil_from_serial(serial) == (y, m, d)).then_some(serial)
}

fn number_in(text: &str) -> Option<f64> {
    let t = text.trim().replace(',', "");
    (t.len() <= 20 && t.bytes().any(|b| b.is_ascii_digit()) && !t.contains(['e', 'E'])).then(|| t.parse().ok()).flatten()
}

/// The pattern the examples show that also fits the other rows best.
fn find(rows: &[Vec<Source>], examples: &[(usize, String)], others: &[usize]) -> Option<Vec<Piece>> {
    let shown: Vec<(&[Source], &str)> = examples.iter().take(MAX_EXAMPLES).map(|(r, t)| (rows[*r].as_slice(), t.as_str())).collect();
    let all = patterns(&shown, 12);
    let sample: Vec<usize> = others.iter().copied().step_by((others.len() / 200).max(1)).collect();
    // Every example counts, also those past the ones the pattern was read from.
    let good = |p: &Vec<Piece>| examples.iter().all(|(r, t)| write(p, &rows[*r]).as_deref() == Some(t));
    let fits = |p: &Vec<Piece>| sample.iter().filter(|r| write(p, &rows[**r]).is_some()).count();
    let mut best: Option<(usize, Vec<Piece>)> = None;
    for p in all.into_iter().filter(good) {
        let n = fits(&p);
        // A likelier pattern gives way only to one that fits clearly more rows.
        if best.as_ref().is_none_or(|(m, _)| n > m + (sample.len() / 10).max(1)) {
            best = Some((n, p));
        }
    }
    best.map(|b| b.1)
}

impl Reader {
    /// What flash fill would write into the empty cells of the column of a cell.
    pub fn flash_fill(&self, sheet: u32, row: u32, column: u32) -> Result<FlashFill> {
        let s = self.sheets();
        CellArea { row, column, rows: 1, columns: 1 }.check("flash fill")?;
        let region = s.current_region(sheet, row, column)?;
        if region.columns < 2 {
            bail!("flash fill reads the cells beside the column; there are none here");
        }
        if region.rows > MAX_ROWS {
            bail!(crate::limits::TooLarge(format!("flash fill works on at most {MAX_ROWS} rows")));
        }
        // The nearest columns, those to the left first.
        let mut columns: Vec<u32> = (region.column..column).rev().chain(column + 1..region.column + region.columns).take(MAX_SOURCES).collect();
        columns.sort_unstable();
        let dated = |f: &str| ironcalc::base::formatter::lexer::is_likely_date_number_format(f);
        let mut rows: Vec<Vec<Source>> = Vec::with_capacity(region.rows as usize);
        let mut typed: Vec<(usize, String)> = Vec::new();
        let mut empty: Vec<usize> = Vec::new();
        let mut as_text = true;
        for r in region.row..region.row + region.rows {
            let mut line = Vec::with_capacity(columns.len());
            for &c in &columns {
                let held = s.held(sheet, r, c)?;
                let mut text = s.shown_text(sheet, r, c)?;
                if text.len() > MAX_TEXT {
                    text.clear();
                }
                let date = match &held {
                    Held::Number(n) if *n >= 1.0 && *n < 2_900_000.0 && dated(&s.number_format(sheet, r, c)?) => Some(*n as i64),
                    Held::Text(t) => date_of(t),
                    _ => None,
                };
                let number = held.number().or_else(|| number_in(&text));
                line.push(Source { text, number, date });
            }
            let i = rows.len();
            match s.held(sheet, r, column)? {
                Held::Empty if s.typed(sheet, r, column)?.is_empty() => {
                    if line.iter().any(|s| !s.text.is_empty()) { empty.push(i); }
                }
                held => {
                    let text = s.shown_text(sheet, r, column)?;
                    if !text.is_empty() && text.len() <= MAX_TEXT {
                        as_text &= matches!(held, Held::Text(_));
                        typed.push((i, text));
                    }
                }
            }
            rows.push(line);
        }
        if typed.is_empty() {
            bail!("Type one or two results in this column first. Flash fill copies their pattern.");
        }
        if empty.is_empty() {
            bail!("no cell of this column is left to fill");
        }
        // The first row may be a heading: it is an example only when the pattern holds with it.
        let mut found = find(&rows, &typed, &empty).map(|p| (p, typed.len()));
        if found.is_none() && typed.len() > 1 && typed[0].0 == 0 {
            found = find(&rows, &typed[1..], &empty).map(|p| (p, typed.len() - 1));
            as_text = as_text || typed[1..].iter().all(|(i, _)| matches!(s.held(sheet, region.row + *i as u32, column), Ok(Held::Text(_))));
        }
        let Some((pattern, examples)) = found else {
            bail!("no pattern gives all results typed in this column. Correct them, or type one or two more");
        };
        let code = s.number_format(sheet, region.row + typed[typed.len() - 1].0 as u32, column)?;
        let mut out = FlashFill { cells: vec![], shown: vec![], pattern: String::new(), examples: examples as u32, left_out: 0, reads: vec![] };
        for i in empty {
            match write(&pattern, &rows[i]).filter(|t| !t.trim().is_empty()) {
                Some(t) => {
                    // As the examples: a text stays one, whatever it looks like.
                    let formula = t.starts_with(['=', '+', '-', '@']) && number_in(&t).is_none();
                    // A date reads as in the examples: day first if their format has the day first.
                    let day = crate::sheets::times::date_in(&t, &code).filter(|n| crate::sheets::times::date_in(&t, &s.number_format(sheet, region.row + i as u32, column).unwrap_or_default()) != Some(*n));
                    let day = day.and_then(|n| ironcalc::base::formatter::dates::from_excel_date(n as i64).ok().filter(|_| n.fract() == 0.0 && !as_text));
                    let t = day.map_or(t, |d| d.format("%Y-%m-%d").to_string());
                    let value = if formula || (as_text && looks_typed(&t)) { format!("'{t}") } else { literal_text(&t) };
                    out.cells.push(SheetInput { row: region.row + i as u32, column, value, base: Some(String::new()) });
                    out.shown.push(t);
                }
                None => out.left_out += 1,
            }
        }
        if out.cells.is_empty() {
            bail!("the pattern of the typed results fits no other row");
        }
        let mut used: Vec<u32> = pattern.iter().filter_map(Piece::source).map(|i| columns[i]).collect();
        used.sort_unstable();
        used.dedup();
        out.reads = used.into_iter().map(|c| crate::SheetRange { sheet, area: CellArea { row: region.row, column: c, rows: region.rows, columns: 1 }, gone: None }).collect();
        let names: Vec<String> = columns.iter().map(|c| column_name(*c)).collect();
        out.pattern = pattern.iter().map(|p| p.words(&names)).collect::<Vec<_>>().join(", then ");
        Ok(out)
    }
}

/// Whether a typed text would be read as a number, a date or a yes or no.
fn looks_typed(t: &str) -> bool {
    t.bytes().any(|b| b.is_ascii_digit()) || t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(t: &str) -> Source {
        Source { text: t.into(), number: number_in(t), date: date_of(t) }
    }

    /// The results for `rows` after the first `shown.len()` ones, which are the examples.
    fn fill(rows: &[&[&str]], shown: &[&str]) -> Vec<String> {
        let rows: Vec<Vec<Source>> = rows.iter().map(|r| r.iter().map(|t| source(t)).collect()).collect();
        let examples: Vec<(usize, String)> = shown.iter().enumerate().map(|(i, t)| (i, t.to_string())).collect();
        let others: Vec<usize> = (shown.len()..rows.len()).collect();
        let p = find(&rows, &examples, &others).unwrap_or_else(|| panic!("no pattern for {shown:?}"));
        others.iter().map(|r| write(&p, &rows[*r]).unwrap_or_else(|| "-".into())).collect()
    }

    #[test]
    fn it_splits_and_joins() {
        assert_eq!(fill(&[&["Ada Lovelace"], &["Alan Turing"], &["Grace Brewster Hopper"]], &["Ada"]), ["Alan", "Grace"]);
        assert_eq!(fill(&[&["Ada Lovelace"], &["Alan Turing"], &["Grace Brewster Hopper"]], &["Lovelace", "Turing"]), ["Hopper"]);
        assert_eq!(fill(&[&["Ada", "Lovelace"], &["Alan", "Turing"]], &["Lovelace, Ada"]), ["Turing, Alan"]);
        assert_eq!(fill(&[&["Ada", "Lovelace"], &["Alan", "Turing"]], &["A. Lovelace"]), ["A. Turing"]);
        assert_eq!(fill(&[&["ada@example.com"], &["alan.t@bletchley.org"]], &["example.com"]), ["bletchley.org"]);
        assert_eq!(fill(&[&["Ada", "Lovelace"], &["Alan", "Turing"]], &["ada.lovelace@corp.com"]), ["alan.turing@corp.com"]);
    }

    #[test]
    fn it_cuts_by_place_and_mark() {
        assert_eq!(fill(&[&["AB-1234-X"], &["CD-77-YZ"]], &["1234"]), ["77"]);
        assert_eq!(fill(&[&["SKU00417DE"], &["SKU00522FR"]], &["DE"]), ["FR"]);
        assert_eq!(fill(&[&["4155550132"], &["2125550187"]], &["(415) 555-0132"]), ["(212) 555-0187"]);
        assert_eq!(fill(&[&["Oslo, Norway"], &["Lima, Peru"]], &["Norway"]), ["Peru"]);
    }

    #[test]
    fn it_changes_case_numbers_and_dates() {
        assert_eq!(fill(&[&["ada lovelace"], &["alan turing"]], &["Ada Lovelace"]), ["Alan Turing"]);
        assert_eq!(fill(&[&["oslo"], &["lima"]], &["OSLO"]), ["LIMA"]);
        assert_eq!(fill(&[&["1234.5"], &["987654.321"]], &["1,234.50"]), ["987,654.32"]);
        assert_eq!(fill(&[&["7"], &["42"]], &["007"]), ["042"]);
        assert_eq!(fill(&[&["2026-03-25"], &["2025-11-07"]], &["25/03/2026"]), ["07/11/2025"]);
        assert_eq!(fill(&[&["2026-03-25"], &["2025-11-07"]], &["Mar 25, 2026"]), ["Nov 7, 2025"]);
        assert_eq!(fill(&[&["2026-03-25"], &["2025-11-07"]], &["25 March 2026"]), ["7 November 2025"]);
        assert_eq!(fill(&[&["2026-03-25"], &["2025-11-07"]], &["Wednesday"]), ["Friday"]);
    }

    #[test]
    fn it_says_when_there_is_no_pattern() {
        let rows = vec![vec![source("Oslo")], vec![source("Lima")]];
        assert!(find(&rows, &[(0, "42 x".into())], &[1]).is_none());
        assert!(find(&rows, &[(0, "Oslo".into()), (1, "Oslo".into())], &[]).is_none());
        // A row without the part stays out.
        assert_eq!(fill(&[&["red-wine"], &["white-rice"], &["none"]], &["wine", "rice"]), ["-"]);
        // A heading spelled from letters of the other headings is no pattern.
        let rows = vec![vec![source("Name"), source("First")], vec![source("Ada"), source("Ada")]];
        assert!(find(&rows, &[(0, "Note".into())], &[1]).is_none());
    }
}
