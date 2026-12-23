#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use regex::Regex;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use regex_lite::Regex;

use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    model::Model,
};

/// Most matches a function works through, so that a pattern that matches everywhere in a
/// long text stays cheap.
const MAX_MATCHES: usize = 1_000_000;

impl<'a> Model<'a> {
    /// The text and the pattern in the first two arguments, with the case sensitivity in
    /// argument `case`: 0 (the default) is sensitive, 1 is not.
    fn text_and_pattern(
        &mut self,
        args: &[Node],
        case: usize,
        cell: CellReferenceIndex,
    ) -> Result<(String, Regex), CalcResult> {
        let text = self.get_string(&args[0], cell)?;
        let pattern = self.get_string(&args[1], cell)?;
        let pattern = match self.whole_number(args, case, cell)? {
            0 => pattern,
            1 => format!("(?i){pattern}"),
            _ => {
                return Err(CalcResult::new_error(
                    Error::VALUE,
                    cell,
                    "case_sensitivity must be 0 or 1".to_string(),
                ))
            }
        };
        match Regex::new(&pattern) {
            Ok(re) => Ok((text, re)),
            Err(_) => Err(CalcResult::new_error(
                Error::VALUE,
                cell,
                "Invalid regular expression".to_string(),
            )),
        }
    }

    /// The whole number in an optional argument; 0 if it is not there.
    fn whole_number(
        &mut self,
        args: &[Node],
        index: usize,
        cell: CellReferenceIndex,
    ) -> Result<i64, CalcResult> {
        match args.get(index) {
            Some(arg) => Ok(self.get_number(arg, cell)?.trunc() as i64),
            None => Ok(0),
        }
    }

    /// REGEXEXTRACT(text, pattern, [return_mode], [case_sensitivity])
    ///
    /// return_mode 0 gives the first match, 1 every match and 2 the capture groups of the
    /// first match; the last two as a row. #N/A if there is no match, #VALUE! if the pattern
    /// is invalid.
    pub(crate) fn fn_regexextract(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if !(2..=4).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let mode = match self.whole_number(args, 2, cell) {
            Ok(mode) => mode,
            Err(error) => return error,
        };
        let (text, re) = match self.text_and_pattern(args, 3, cell) {
            Ok(found) => found,
            Err(error) => return error,
        };
        let string = |s: &str| ArrayNode::String(s.to_string());
        let row: Vec<ArrayNode> = match mode {
            0 => {
                return match re.find(&text) {
                    Some(m) => CalcResult::String(m.as_str().to_string()),
                    None => {
                        CalcResult::new_error(Error::NA, cell, "No match found".to_string())
                    }
                }
            }
            1 => re.find_iter(&text).take(MAX_MATCHES).map(|m| string(m.as_str())).collect(),
            2 => match re.captures(&text) {
                Some(groups) => {
                    groups.iter().skip(1).map(|g| string(g.map_or("", |g| g.as_str()))).collect()
                }
                None => Vec::new(),
            },
            _ => {
                return CalcResult::new_error(
                    Error::VALUE,
                    cell,
                    "return_mode must be 0, 1 or 2".to_string(),
                )
            }
        };
        if row.is_empty() {
            return CalcResult::new_error(Error::NA, cell, "No match found".to_string());
        }
        CalcResult::Array(vec![row])
    }

    /// REGEXREPLACE(text, pattern, replacement, [occurrence], [case_sensitivity])
    ///
    /// occurrence 0 replaces every match, 2 the second one and -1 the last one.
    pub(crate) fn fn_regexreplace(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if !(3..=5).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let (text, re) = match self.text_and_pattern(args, 4, cell) {
            Ok(found) => found,
            Err(error) => return error,
        };
        let replacement = match self.get_string(&args[2], cell) {
            Ok(s) => s,
            Err(error) => return error,
        };
        let occurrence = match self.whole_number(args, 3, cell) {
            Ok(n) => n,
            Err(error) => return error,
        };
        if occurrence == 0 {
            return CalcResult::String(re.replace_all(&text, replacement.as_str()).into_owned());
        }
        let count = if occurrence < 0 { re.find_iter(&text).count() as i64 } else { 0 };
        let wanted = if occurrence > 0 { occurrence - 1 } else { count + occurrence };
        let found = usize::try_from(wanted).ok().and_then(|n| re.captures_iter(&text).nth(n));
        let Some((groups, all)) = found.and_then(|g| g.get(0).map(|all| all.range()).map(|r| (g, r))) else {
            return CalcResult::String(text);
        };
        let mut result = text[..all.start].to_string();
        groups.expand(&replacement, &mut result);
        result.push_str(&text[all.end..]);
        CalcResult::String(result)
    }

    /// REGEXTEST(text, pattern, [case_sensitivity])
    ///
    /// Whether the pattern matches anywhere in the text.
    pub(crate) fn fn_regextest(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(2..=3).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        match self.text_and_pattern(args, 2, cell) {
            Ok((text, re)) => CalcResult::Boolean(re.is_match(&text)),
            Err(error) => error,
        }
    }
}
