//! A hidden sheet at the end of an exported `.xlsx` file. It holds what the format wants in
//! cells and the workbook keeps elsewhere: the values of charts that read a Table or count
//! buckets, and lists of allowed values that do not fit in a rule. It is not a sheet of the
//! workbook: an import reads what it needs from it and leaves it out.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{anyhow, bail, Context, Result};
use quick_xml::events::{BytesStart, Event};

use super::{esc, parse, quoted, unescape, Package};
use crate::sheets::{column_name, CellArea, MAX_COLUMNS};

/// Its name; a number follows when a sheet has that name already.
pub(crate) const HELPER_SHEET: &str = "_alephgrid_data";

/// Most cells and bytes of text read from one sheet of a file for its lists and charts.
const MAX_READ_CELLS: usize = 200_000;
const MAX_READ_BYTES: usize = 32 << 20;

pub(super) enum Value {
    Text(String),
    Number(f64),
    /// A formula without its `=`, and what it gives now.
    Formula(String, f64),
}

pub(super) struct Helper {
    pub name: String,
    cells: BTreeMap<(u32, u32), Value>,
    row: u32,
    column: u32,
    deepest: u32,
}

impl Helper {
    pub fn new(sheets: &[(String, String)]) -> Helper {
        let taken = |n: &str| sheets.iter().any(|(s, _)| s.eq_ignore_ascii_case(n));
        let name = std::iter::once(HELPER_SHEET.to_string()).chain((2..).map(|i| format!("{HELPER_SHEET}{i}"))).find(|n| !taken(n)).unwrap_or_default();
        Helper { name, cells: BTreeMap::new(), row: 0, column: 0, deepest: 0 }
    }

    /// Room for so many columns and rows; returns the top-left cell.
    pub fn room(&mut self, columns: u32, rows: u32) -> (u32, u32) {
        if self.column + columns > MAX_COLUMNS {
            (self.row, self.column) = (self.deepest + 1, 0);
        }
        let at = (self.row, self.column);
        self.column += columns + 1;
        self.deepest = self.deepest.max(self.row + rows);
        at
    }

    pub fn put(&mut self, row: u32, column: u32, value: Value) {
        self.cells.insert((row, column), value);
    }

    /// `'_alephgrid_data'!$B$2:$B$9`
    pub fn reference(&self, a: &CellArea) -> String {
        absolute(&self.name, a)
    }

    /// What to tell the person who finds the sheet in the file; none when nothing is in it.
    pub fn note(&self) -> Option<String> {
        (!self.cells.is_empty()).then(|| format!("A hidden sheet, {}, holds values that charts and lists in the file read", self.name))
    }

    /// Add the sheet to the package, when it holds anything.
    pub fn write(self, package: &mut Package) -> Result<()> {
        if self.cells.is_empty() {
            return Ok(());
        }
        let mut body = String::new();
        let mut open = None;
        for ((r, c), v) in &self.cells {
            if open != Some(*r) {
                body += if open.is_some() { "</row>" } else { "" };
                body += &format!(r#"<row r="{}">"#, r + 1);
                open = Some(*r);
            }
            let at = format!("{}{}", column_name(*c), r + 1);
            body += &match v {
                Value::Text(t) => format!(r#"<c r="{at}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, esc(t)),
                Value::Number(n) => format!(r#"<c r="{at}"><v>{n}</v></c>"#),
                Value::Formula(f, n) => format!(r#"<c r="{at}"><f>{}</f><v>{n}</v></c>"#, esc(f)),
            };
        }
        body += "</row>";
        let part = package.free("xl/worksheets/sheet", "xml");
        package.put(&part, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{body}</sheetData></worksheet>"#).into_bytes());
        package.content_type(&part, "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml");
        let id = package.relate("xl/workbook.xml", "worksheet", &part);
        let mut xml = String::from_utf8(package.get("xl/workbook.xml").context("the file has no workbook part")?.to_vec())?;
        let tree = parse(xml.as_bytes(), &[])?;
        let last = tree.find("sheet").iter().filter_map(|s| s.attr("sheetId")?.parse::<u32>().ok()).max().unwrap_or(0);
        let at = xml.find("</sheets>").ok_or_else(|| anyhow!("the file names no sheets"))?;
        xml.insert_str(at, &format!(r#"<sheet {} name="{}" sheetId="{}" state="hidden" r:id="{id}"/>"#, super::REL, esc(&self.name), last + 1));
        package.put("xl/workbook.xml", xml.into_bytes());
        Ok(())
    }
}

/// `'Sheet'!$A$1:$B$9`
pub(super) fn absolute(sheet: &str, a: &CellArea) -> String {
    let from = format!("${}${}", column_name(a.column), a.row + 1);
    let to = format!("${}${}", column_name(a.column + a.columns - 1), a.row + a.rows);
    if from == to { format!("{}!{from}", quoted(sheet)) } else { format!("{}!{from}:{to}", quoted(sheet)) }
}

pub(super) fn is_helper(name: &str) -> bool {
    name.strip_prefix(HELPER_SHEET).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
}

/// Where the workbook part names a helper sheet that stands last. Only then can it be taken
/// out without a change to what counts sheets.
pub(super) fn named_last(xml: &str) -> Option<std::ops::Range<usize>> {
    let end = xml.find("</sheets>")?;
    let from = xml[..end].rfind("<sheet ")?;
    let to = from + xml[from..end].find('>')? + 1;
    let tag = &xml[from..to];
    let name = tag.split(" name=\"").nth(1)?.split('"').next()?;
    (is_helper(name) && tag.contains("state=\"hidden\"") && tag.ends_with("/>") && xml[to..end].trim().is_empty() && xml[..from].contains("<sheet ")).then_some(from..to)
}

/// The texts of a sheet's cells, by row and column, as a file has them. Bounded: a sheet that
/// holds more is refused.
pub(super) fn texts(package: &Package, part: &str) -> Result<HashMap<(u32, u32), String>> {
    let xml = package.get(part).context("the sheet's part is missing")?;
    let attr = |e: &BytesStart, name: &str| e.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == name).map(|a| unescape(&a.value));
    let mut out = HashMap::new();
    let mut shared: Vec<((u32, u32), usize)> = Vec::new();
    let mut at: Option<((u32, u32), String)> = None;
    let (mut inside, mut text, mut bytes) = (false, String::new(), 0usize);
    let mut reader = quick_xml::Reader::from_reader(xml);
    loop {
        match reader.read_event().map_err(|e| anyhow!("{e}"))? {
            Event::Start(e) => match e.local_name().as_ref() {
                "c" => {
                    text.clear();
                    at = attr(&e, "r").and_then(|r| super::area_of(&r)).map(|a| ((a.row, a.column), attr(&e, "t").unwrap_or_default()));
                }
                "v" | "t" => inside = true,
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                "v" | "t" => inside = false,
                "c" => if let Some((cell, kind)) = at.take() {
                    bytes += text.len();
                    if out.len() + shared.len() >= MAX_READ_CELLS || bytes > MAX_READ_BYTES {
                        bail!("it holds too many cells");
                    }
                    match (kind.as_str(), text.trim().parse::<usize>()) {
                        ("s", Ok(i)) => shared.push((cell, i)),
                        _ if !text.is_empty() => { out.insert(cell, std::mem::take(&mut text)); }
                        _ => {}
                    }
                },
                _ => {}
            },
            Event::Text(t) if inside => text.push_str(&t),
            Event::CData(t) if inside => text.push_str(&t),
            Event::GeneralRef(r) if inside => text.push_str(&unescape(&format!("&{};", &*r))),
            Event::Eof => break,
            _ => {}
        }
    }
    if shared.is_empty() {
        return Ok(out);
    }
    let wanted: HashSet<usize> = shared.iter().map(|(_, i)| *i).collect();
    let found = shared_texts(package.get("xl/sharedStrings.xml").unwrap_or_default(), &wanted)?;
    for (cell, i) in shared {
        if let Some(t) = found.get(&i) {
            bytes += t.len();
            if bytes > MAX_READ_BYTES {
                bail!("it holds too much text");
            }
            out.insert(cell, t.clone());
        }
    }
    Ok(out)
}

/// Those of the file's shared texts that are wanted, by number.
fn shared_texts(xml: &[u8], wanted: &HashSet<usize>) -> Result<HashMap<usize, String>> {
    let mut out = HashMap::new();
    let (mut n, mut inside, mut spelled, mut text) = (0usize, false, false, String::new());
    let mut reader = quick_xml::Reader::from_reader(xml);
    loop {
        match reader.read_event().map_err(|e| anyhow!("{e}"))? {
            Event::Start(e) => match e.local_name().as_ref() {
                "si" => text.clear(),
                "rPh" => spelled = true,
                "t" => inside = !spelled && wanted.contains(&n),
                _ => {}
            },
            Event::Empty(e) if e.local_name().as_ref() == "si" => n += 1,
            Event::End(e) => match e.local_name().as_ref() {
                "si" => {
                    if wanted.contains(&n) { out.insert(n, std::mem::take(&mut text)); }
                    n += 1;
                }
                "rPh" => spelled = false,
                "t" => inside = false,
                _ => {}
            },
            Event::Text(t) if inside => text.push_str(&t),
            Event::CData(t) if inside => text.push_str(&t),
            Event::GeneralRef(r) if inside => text.push_str(&unescape(&format!("&{};", &*r))),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}
