//! `DBCS`, `JIS`, `BAHTTEXT`, `PHONETIC` and `EUROCONVERT`.

use super::{fail, given, is_union};
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    model::Model,
};

/// The full-width form of U+FF61 to U+FF9F, in order.
const KANA: &str =
    "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン゛゜";

/// Half-width letters, digits, signs and katakana as full-width ones. A kana and the voice mark
/// after it become one character. Other text stays.
fn to_full_width(text: &str) -> String {
    let kana: Vec<char> = KANA.chars().collect();
    let mut out = String::with_capacity(text.len() * 3);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let code = c as u32;
        let full = match code {
            0x20 => '\u{3000}',
            0x21..=0x7E => char::from_u32(code + 0xFEE0).unwrap_or(c),
            0xFF61..=0xFF9F => {
                let base = kana.get((code - 0xFF61) as usize).copied().unwrap_or(c);
                let after = match (base, chars.peek()) {
                    ('ウ', Some('\u{FF9E}')) => Some('ヴ'),
                    ('カ'..='ト', Some('\u{FF9E}')) if !"ッナ".contains(base) => next_char(base, 1),
                    ('ハ' | 'ヒ' | 'フ' | 'ヘ' | 'ホ', Some('\u{FF9E}')) => next_char(base, 1),
                    ('ハ' | 'ヒ' | 'フ' | 'ヘ' | 'ホ', Some('\u{FF9F}')) => next_char(base, 2),
                    _ => None,
                };
                if after.is_some() {
                    chars.next();
                }
                after.unwrap_or(base)
            }
            _ => c,
        };
        out.push(full);
    }
    out
}

fn next_char(c: char, by: u32) -> Option<char> {
    char::from_u32(c as u32 + by)
}

/// A whole number, given by its digits, in Thai words.
fn thai_number(digits: &str) -> String {
    const DIGITS: [&str; 10] = [
        "ศูนย์", "หนึ่ง", "สอง", "สาม", "สี่", "ห้า", "หก", "เจ็ด", "แปด", "เก้า",
    ];
    const PLACES: [&str; 6] = ["", "สิบ", "ร้อย", "พัน", "หมื่น", "แสน"];
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return DIGITS[0].to_string();
    }
    // Groups of six digits: every group before the last is followed by the word for a million
    let first = digits.len() % 6;
    let mut groups = Vec::new();
    if first > 0 {
        groups.push(&digits[..first]);
    }
    let mut at = first;
    while at < digits.len() {
        groups.push(&digits[at..at + 6]);
        at += 6;
    }
    let mut out = String::new();
    let mut anything = false;
    for (i, group) in groups.iter().enumerate() {
        for (j, b) in group.bytes().enumerate() {
            let digit = (b - b'0') as usize;
            let place = group.len() - 1 - j;
            if digit == 0 {
                continue;
            }
            match (place, digit) {
                (1, 1) => {}
                (1, 2) => out.push_str("ยี่"),
                (0, 1) if anything => out.push_str("เอ็ด"),
                _ => out.push_str(DIGITS[digit]),
            }
            out.push_str(PLACES[place]);
            anything = true;
        }
        if i + 1 < groups.len() {
            out.push_str("ล้าน");
        }
    }
    out
}

fn baht_text(n: f64) -> String {
    let rounded = (n.abs() * 100.0).round() / 100.0;
    let written = format!("{rounded:.2}");
    let (whole, part) = written.split_once('.').unwrap_or((&written, "00"));
    let mut out = String::new();
    if n < 0.0 && rounded > 0.0 {
        out.push_str("ลบ");
    }
    let no_whole = whole.bytes().all(|b| b == b'0');
    if part == "00" {
        out.push_str(&thai_number(whole));
        out.push_str("บาทถ้วน");
        return out;
    }
    if !no_whole {
        out.push_str(&thai_number(whole));
        out.push_str("บาท");
    }
    out.push_str(&thai_number(part));
    out.push_str("สตางค์");
    out
}

/// Units of a currency for one euro, and the decimals its amounts are calculated with.
fn euro_rate(code: &str) -> Option<(f64, i32)> {
    Some(match code {
        "EUR" => (1.0, 2),
        "BEF" => (40.3399, 0),
        "LUF" => (40.3399, 0),
        "DEM" => (1.95583, 2),
        "ESP" => (166.386, 0),
        "FRF" => (6.55957, 2),
        "IEP" => (0.787564, 2),
        "ITL" => (1936.27, 0),
        "NLG" => (2.20371, 2),
        "ATS" => (13.7603, 2),
        "PTE" => (200.482, 0),
        "FIM" => (5.94573, 2),
        "GRD" => (340.750, 0),
        "SIT" => (239.640, 2),
        _ => return None,
    })
}

fn round_to(n: f64, decimals: i32) -> f64 {
    let scale = 10f64.powi(decimals);
    let scaled = n * scale;
    if !scaled.is_finite() {
        return n;
    }
    // What is a half in decimal can be just under it in binary
    let nudge = scaled.abs() * 4.0 * f64::EPSILON;
    ((scaled.abs() + nudge).round() / scale).copysign(n)
}

fn round_to_digits(n: f64, digits: i32) -> f64 {
    if n == 0.0 || !n.is_finite() {
        return n;
    }
    round_to(n, digits - 1 - n.abs().log10().floor() as i32)
}

impl<'a> Model<'a> {
    pub(super) fn fn_dbcs(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        self.for_each_place(args, cell, &|_, v| {
            let text = crate::cast::array_node_to_string(&v[0])?;
            Ok(ArrayNode::String(to_full_width(&text)))
        })
    }

    pub(super) fn fn_bahttext(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        self.for_each_place(args, cell, &|model, v| {
            let n = model.node_number(&v[0])?;
            // Beyond this a number no longer holds its last digits
            if n.abs() >= 1e15 {
                return Err(Error::VALUE);
            }
            Ok(ArrayNode::String(baht_text(n)))
        })
    }

    /// `PHONETIC(reference)`: the reading stored with the text of the first cell. No reading is
    /// kept here, and none is guessed, so it is the text.
    pub(super) fn fn_phonetic(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        if is_union(&args[0]) {
            return fail(Error::NA, cell, "PHONETIC takes one range");
        }
        let range = match self.get_reference(&args[0], cell) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let value = self.evaluate_cell(range.left);
        match self.cast_to_string(value, cell) {
            Ok(s) => CalcResult::String(s),
            Err(e) => e,
        }
    }

    /// `EUROCONVERT(number, source, target, [full_precision], [triangulation_precision])`
    pub(super) fn fn_euroconvert(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(3..=5).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let full = match self.flag(args, 3, false, cell) {
            Ok(b) => b,
            Err(e) => return e,
        };
        let digits = match given(args, 4) {
            Some(_) => match self.whole(args, 4, 0, cell) {
                Ok(n) if (3..=15).contains(&n) => Some(n as i32),
                Ok(n) if n > 15 => None,
                Ok(_) => return fail(Error::VALUE, cell, "The triangulation precision is 3 or more"),
                Err(e) => return e,
            },
            None => None,
        };
        self.for_each_place(&args[..3], cell, &|model, v| {
            let n = model.node_number(&v[0])?;
            let code = |v: &ArrayNode| match v {
                ArrayNode::String(s) => Ok(s.trim().to_uppercase()),
                _ => Err(Error::VALUE),
            };
            let (source, target) = (code(&v[1])?, code(&v[2])?);
            let (source_rate, _) = euro_rate(&source).ok_or(Error::VALUE)?;
            let (target_rate, decimals) = euro_rate(&target).ok_or(Error::VALUE)?;
            if source == target {
                return Ok(ArrayNode::Number(n));
            }
            let mut euro = n / source_rate;
            if let (Some(digits), true) = (digits, source != "EUR") {
                euro = round_to_digits(euro, digits);
            }
            let result = euro * target_rate;
            Ok(ArrayNode::Number(if full { result } else { round_to(result, decimals) }))
        })
    }

    /// `ROT13(text)`: each letter of the Latin alphabet 13 places on.
    pub(super) fn fn_rot13(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        let turn = |c: char| match c {
            'a'..='m' | 'A'..='M' => (c as u8 + 13) as char,
            'n'..='z' | 'N'..='Z' => (c as u8 - 13) as char,
            other => other,
        };
        self.for_each_place(args, cell, &|_, v| {
            Ok(ArrayNode::String(match &v[0] {
                ArrayNode::String(s) => s.chars().map(turn).collect(),
                ArrayNode::Number(n) => format!("{n}"),
                ArrayNode::Boolean(b) => {
                    (if *b { "TRUE" } else { "FALSE" }).chars().map(turn).collect()
                }
                ArrayNode::Empty => String::new(),
                ArrayNode::Error(e) => return Err(e.clone()),
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn thai_words() {
        assert_eq!(baht_text(101.0), "หนึ่งร้อยเอ็ดบาทถ้วน");
        assert_eq!(baht_text(0.25), "ยี่สิบห้าสตางค์");
        assert_eq!(baht_text(20_000_000.0), "ยี่สิบล้านบาทถ้วน");
    }

    #[test]
    fn full_width() {
        assert_eq!(to_full_width("ｶﾞﾎﾟﾅﾞ"), "ガポナ゛");
    }
}
