//! What the sheet engine leaves out of an `.xlsx` file: rules for what cells may hold and how
//! they are coloured. The file it wrote is opened again and the parts are put in; a file that
//! is imported is read for them once more, sheet by sheet.
//!
//! What only the other side knows (icon sets, rules by formula) stays with the sheet engine,
//! which keeps it in the workbook and writes it back.

use std::collections::HashMap;
use std::io::{Read, Write};

use anyhow::{anyhow, bail, Context, Result};
use quick_xml::events::{BytesStart, Event};

use crate::sheetrules::{AlertStyle, RuleCell, ColorScale, DataBar, ListCells, RuleKind, ScaleAt, ScalePoint, SheetColorRule, SheetRules, SheetValidation};
use crate::images::ImagePlace;
use crate::notes::CellNote;
use crate::sparklines::{SparkKind, Sparkline};
use crate::outline::{depth, groups_of, level, SheetOutline};
use crate::sheetlocks::SheetLocks;
use crate::sheets::{column_name, CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::Reader;

mod charts;
mod helper;
mod shapes;
mod threads;

/// An element of a small XML part: names without their prefix.
#[derive(Debug, Default, Clone)]
pub(crate) struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
    /// Every element of that name, at any depth.
    pub fn find(&self, name: &str) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut left = vec![self];
        while let Some(n) = left.pop() {
            for c in n.children.iter().rev() {
                left.push(c);
            }
            if n.name == name {
                out.push(n);
            }
        }
        out
    }
    /// Its text and that of what is in it.
    pub fn words(&self) -> String {
        self.children.iter().fold(self.text.clone(), |t, c| t + &c.words())
    }
    /// On or off, as the format writes it.
    pub fn on(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| v == "1" || v == "true")
    }
}

/// Deepest nesting that is read.
const MAX_DEPTH: usize = 64;

/// Read an XML part as a tree. Elements named in `skip` are left out with all that is in them.
pub(crate) fn parse(xml: &[u8], skip: &[&str]) -> Result<Node> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut open: Vec<Node> = vec![Node::default()];
    let mut skipping = 0usize;
    fn start(e: &BytesStart) -> Result<Node> {
        let name = e.local_name().as_ref().to_string();
        let mut attrs = Vec::new();
        for a in e.attributes().with_checks(false) {
            let a = a.map_err(|e| anyhow!("{e}"))?;
            let key = a.key.local_name().as_ref().to_string();
            attrs.push((key, unescape(&a.value)));
        }
        Ok(Node { name, attrs, ..Default::default() })
    }
    loop {
        match reader.read_event().map_err(|e| anyhow!("{e}"))? {
            Event::Start(_) if skipping > 0 => skipping += 1,
            Event::End(_) if skipping > 0 => skipping -= 1,
            Event::Eof => break,
            _ if skipping > 0 => {}
            Event::Start(e) => {
                let n = start(&e)?;
                if skip.contains(&n.name.as_str()) {
                    skipping = 1;
                } else if open.len() > MAX_DEPTH {
                    bail!("the file is nested too deeply");
                } else {
                    open.push(n);
                }
            }
            Event::Empty(e) => {
                let n = start(&e)?;
                if !skip.contains(&n.name.as_str()) {
                    if let Some(at) = open.last_mut() { at.children.push(n); }
                }
            }
            Event::End(_) => {
                if open.len() > 1 {
                    if let (Some(n), Some(at)) = (open.pop(), open.last_mut()) { at.children.push(n); }
                }
            }
            Event::Text(t) => if let Some(at) = open.last_mut() { at.text.push_str(&t); },
            Event::CData(t) => if let Some(at) = open.last_mut() { at.text.push_str(&t); },
            Event::GeneralRef(r) => if let Some(at) = open.last_mut() { at.text.push_str(&unescape(&format!("&{};", &*r))); },
            _ => {}
        }
    }
    open.swap_remove(0).children.into_iter().next().ok_or_else(|| anyhow!("an XML part is empty"))
}

fn unescape(s: &str) -> String {
    quick_xml::escape::unescape(s).map(|t| t.into_owned()).unwrap_or_else(|_| s.to_string())
}

pub(crate) fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            c if (c as u32) < 32 && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// `A1:B9` of an area, and back; `$` signs are allowed.
pub(crate) fn area_ref(a: &CellArea) -> String {
    let from = format!("{}{}", column_name(a.column), a.row + 1);
    let to = format!("{}{}", column_name(a.column + a.columns.max(1) - 1), a.row + a.rows.max(1));
    if from == to { from } else { format!("{from}:{to}") }
}

pub(crate) fn area_of(text: &str) -> Option<CellArea> {
    fn cell(t: &str) -> Option<(Option<u32>, Option<u32>)> {
        let t = t.trim().replace('$', "");
        let letters = t.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (l, d) = t.split_at(letters);
        let column = if l.is_empty() { None } else if l.len() > 3 { return None } else {
            Some(l.bytes().fold(0u32, |n, b| n * 26 + (b.to_ascii_uppercase() - b'A' + 1) as u32) - 1)
        };
        let row = if d.is_empty() { None } else { Some(d.parse::<u32>().ok()?.checked_sub(1)?) };
        (column.is_some() || row.is_some()).then_some((row, column))
    }
    let (a, b) = text.split_once(':').unwrap_or((text, text));
    let ((r0, c0), (r1, c1)) = (cell(a)?, cell(b)?);
    // Whole rows or columns leave one of the two out.
    let (r0, r1) = (r0.unwrap_or(0), r1.unwrap_or(MAX_ROWS - 1));
    let (c0, c1) = (c0.unwrap_or(0), c1.unwrap_or(MAX_COLUMNS - 1));
    let (row, column) = (r0.min(r1), c0.min(c1));
    (r0.max(r1) < MAX_ROWS && c0.max(c1) < MAX_COLUMNS).then(|| CellArea { row, column, rows: r0.max(r1) - row + 1, columns: c0.max(c1) - column + 1 })
}

fn areas_of(sqref: &str) -> Vec<CellArea> {
    sqref.split_whitespace().filter_map(area_of).collect()
}

pub(crate) fn quoted(sheet: &str) -> String {
    format!("'{}'", sheet.replace('\'', "''"))
}

/// `Sheet!A1:B2` taken apart; the sheet is none for the rule's own.
pub(crate) fn place_of(formula: &str) -> Option<(Option<String>, CellArea)> {
    let f = formula.trim().trim_start_matches('=');
    match f.rsplit_once('!') {
        Some((sheet, cells)) => {
            let s = sheet.trim();
            let s = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')).map(|x| x.replace("''", "'")).unwrap_or_else(|| s.to_string());
            Some((Some(s), area_of(cells)?))
        }
        None => Some((None, area_of(f)?)),
    }
}

/// The parts of a package, by path.
struct Package {
    parts: Vec<(String, Vec<u8>)>,
}

impl Package {
    fn open(path: &std::path::Path) -> Result<Package> {
        Self::read(std::fs::File::open(path)?)
    }

    fn read(from: impl Read + std::io::Seek) -> Result<Package> {
        let mut archive = zip::ZipArchive::new(from).map_err(|e| anyhow!("could not read xlsx: {e}"))?;
        let mut parts = Vec::with_capacity(archive.len());
        for i in 0..archive.len() {
            let f = archive.by_index(i).map_err(|e| anyhow!("could not read xlsx: {e}"))?;
            if f.is_dir() {
                continue;
            }
            let name = f.name().map_err(|e| anyhow!("could not read xlsx: {e}"))?.trim_start_matches('/').to_string();
            let mut bytes = Vec::new();
            f.take(crate::limits::XLSX_MAX_EXPANDED_BYTES).read_to_end(&mut bytes)?;
            parts.push((name, bytes));
        }
        Ok(Package { parts })
    }

    fn get(&self, name: &str) -> Option<&[u8]> {
        self.parts.iter().find(|(n, _)| n == name).map(|(_, b)| b.as_slice())
    }

    fn put(&mut self, name: &str, bytes: Vec<u8>) {
        match self.parts.iter_mut().find(|(n, _)| n == name) {
            Some((_, b)) => *b = bytes,
            None => self.parts.push((name.to_string(), bytes)),
        }
    }

    fn write(&self, path: &std::path::Path) -> Result<()> {
        self.write_to(std::io::BufWriter::new(std::fs::File::create(path)?), zip::CompressionMethod::Deflated)
    }

    fn write_to(&self, to: impl Write + std::io::Seek, how: zip::CompressionMethod) -> Result<()> {
        let mut out = zip::ZipWriter::new(to);
        for (name, bytes) in &self.parts {
            out.start_file(name.as_str(), zip::write::SimpleFileOptions::default().compression_method(how)).map_err(|e| anyhow!("{e}"))?;
            out.write_all(bytes)?;
        }
        out.finish().map_err(|e| anyhow!("could not write xlsx: {e}"))?.flush()?;
        Ok(())
    }

    /// What a part points to: id, and the path of the target in the package.
    fn relations(&self, part: &str) -> HashMap<String, String> {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let Some(tree) = self.get(&format!("{dir}/_rels/{file}.rels")).and_then(|b| parse(b, &[]).ok()) else { return HashMap::new() };
        let resolve = |target: &str| {
            if let Some(t) = target.strip_prefix('/') { return t.to_string(); }
            let mut at: Vec<&str> = dir.split('/').filter(|d| !d.is_empty()).collect();
            for step in target.split('/') {
                match step { ".." => { at.pop(); } "." => {} s => at.push(s) }
            }
            at.join("/")
        };
        tree.all("Relationship").filter(|r| r.attr("TargetMode") != Some("External"))
            .filter_map(|r| Some((r.attr("Id")?.to_string(), resolve(r.attr("Target")?)))).collect()
    }

    /// Point `part` at another part of the package; returns the relationship's id.
    fn relate(&mut self, part: &str, kind: &str, target: &str) -> String {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let path = format!("{dir}/_rels/{file}.rels");
        let mut xml = self.get(&path).map(|b| String::from_utf8_lossy(b).into_owned()).filter(|x| x.contains("</Relationships>"))
            .unwrap_or_else(|| r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#.to_string());
        let id = (1..).map(|i| format!("rIdA{i}")).find(|i| !xml.contains(&format!("\"{i}\""))).unwrap_or_default();
        // From the part's folder, as every program writes it.
        let to = match target.strip_prefix("xl/") {
            Some(rest) if dir.starts_with("xl/") => format!("{}{rest}", "../".repeat(dir.split('/').count() - 1)),
            _ => format!("/{target}"),
        };
        let at = xml.rfind("</Relationships>").unwrap_or(xml.len());
        // Kinds that came later have a whole address as their name.
        let kind = if kind.starts_with("http") { kind.to_string() } else { format!("http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}") };
        xml.insert_str(at, &format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{to}"/>"#));
        self.put(&path, xml.into_bytes());
        id
    }

    /// Say what kind of content a part, or every part with an extension, holds.
    fn content_type(&mut self, name: &str, content: &str) {
        let Some(mut xml) = self.get("[Content_Types].xml").map(|b| String::from_utf8_lossy(b).into_owned()) else { return };
        let new = match name.strip_prefix('.') {
            Some(ext) if xml.contains(&format!("Extension=\"{ext}\"")) => return,
            // Defaults come first.
            Some(ext) => format!(r#"<Default Extension="{ext}" ContentType="{content}"/>"#),
            None => format!(r#"<Override PartName="/{name}" ContentType="{content}"/>"#),
        };
        let at = if name.starts_with('.') { xml.find("<Types").and_then(|i| xml[i..].find('>').map(|e| i + e + 1)) } else { xml.rfind("</Types>") };
        if let Some(at) = at {
            xml.insert_str(at, &new);
            self.put("[Content_Types].xml", xml.into_bytes());
        }
    }

    /// A path for a new part that is not taken: `xl/comments1.xml`.
    fn free(&self, stem: &str, ext: &str) -> String {
        (1..).map(|i| format!("{stem}{i}.{ext}")).find(|n| self.get(n).is_none()).unwrap_or_default()
    }

    /// The sheets in order: name, and the path of the part.
    fn sheets(&self) -> Result<Vec<(String, String)>> {
        let tree = parse(self.get("xl/workbook.xml").context("the file has no workbook part")?, &[])?;
        let targets = self.relations("xl/workbook.xml");
        Ok(tree.child("sheets").into_iter().flat_map(|s| s.all("sheet"))
            .filter_map(|s| Some((s.attr("name")?.to_string(), targets.get(s.attr("id")?)?.clone()))).collect())
    }
}

/// The file without what points to its comments and without the hidden sheet of an own export
/// (`helper.rs`), and with every list of styles; None when there is nothing to change. The
/// library that reads the cells finds comments only where some programs put them, and refuses
/// the whole file otherwise; notes are read here ([`read_notes`]). It also counts on lists of
/// styles that a file may leave out ([`crate::xlsxstyles::complete`]).
pub(crate) fn without_comments(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut package = Package::read(std::io::Cursor::new(bytes))?;
    let mut any = false;
    if let Some(styles) = crate::xlsxstyles::complete(package.get("xl/styles.xml")) {
        package.put("xl/styles.xml", styles.into_bytes());
        any = true;
    }
    if let Some(mut book) = package.get("xl/workbook.xml").map(|b| String::from_utf8_lossy(b).into_owned()) {
        if let Some(at) = helper::named_last(&book) {
            book.replace_range(at, "");
            package.put("xl/workbook.xml", book.into_bytes());
            any = true;
        }
    }
    for (name, part) in &mut package.parts {
        if !(name.starts_with("xl/worksheets/_rels/") && name.ends_with(".rels")) {
            continue;
        }
        let xml = String::from_utf8_lossy(part).into_owned();
        let mut kept = String::with_capacity(xml.len());
        let mut rest = xml.as_str();
        while let Some(i) = rest.find("<Relationship ") {
            let end = rest[i..].find('>').map_or(rest.len(), |e| i + e + 1);
            kept.push_str(&rest[..i]);
            if rest[i..end].contains("/comments\"") || rest[i..end].contains("/comments'") {
                any = true;
                if !rest[i..end].ends_with("/>") {
                    rest = &rest[end..];
                    rest = rest.strip_prefix("</Relationship>").unwrap_or(rest);
                    continue;
                }
            } else {
                kept.push_str(&rest[i..end]);
            }
            rest = &rest[end..];
        }
        kept.push_str(rest);
        *part = kept.into_bytes();
    }
    if !any {
        return Ok(None);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    package.write_to(&mut out, zip::CompressionMethod::Stored)?;
    Ok(Some(out.into_inner()))
}

/// The names of the workbooks that a file's formulas read, in the order formulas number them,
/// and how the file wants to be calculated. Nothing is opened but the file.
pub(crate) fn outside_and_calculation(bytes: &[u8]) -> (Vec<String>, Option<crate::CalculationOptions>) {
    let Ok(package) = Package::read(std::io::Cursor::new(bytes)) else { return Default::default() };
    let Some(book) = package.get("xl/workbook.xml") else { return Default::default() };
    let calculation = crate::calculation::read_xlsx(book);
    let Ok(tree) = parse(book, &["sheets"]) else { return (Vec::new(), calculation) };
    let parts = package.relations("xl/workbook.xml");
    let name = |id: Option<&str>| {
        let (dir, file) = parts.get(id?)?.rsplit_once('/')?;
        let rels = parse(package.get(&format!("{dir}/_rels/{file}.rels"))?, &[]).ok()?;
        rels.child("Relationship").and_then(|r| r.attr("Target")).map(crate::booklinks::book_name)
    };
    let books = tree.child("externalReferences").into_iter().flat_map(|r| r.all("externalReference"))
        .enumerate().map(|(i, r)| name(r.attr("id")).unwrap_or_else(|| format!("workbook {}", i + 1))).collect();
    (books, calculation)
}

/// The names of a file's sheets, in order.
pub(crate) fn sheet_names(path: &std::path::Path) -> Result<Vec<String>> {
    let package = Package::open(path)?;
    let mut names: Vec<String> = package.sheets()?.into_iter().map(|(n, _)| n).collect();
    if package.get("xl/workbook.xml").is_some_and(|b| helper::named_last(&String::from_utf8_lossy(b)).is_some()) { names.pop(); }
    Ok(names)
}

/// What is read from a sheet's part.
#[derive(Default)]
struct Parts {
    scenarios: Vec<crate::scenarios::Scenario>,
    locks: SheetLocks,
    outline: SheetOutline,
    notes: Vec<CellNote>,
    /// With the sheet the numbers are on.
    sparklines: Vec<(Option<String>, Sparkline)>,
    rules: SheetRules,
    /// Lists on other sheets, by the validation's position and the sheet's name.
    lists: Vec<(usize, String)>,
    /// With notes about what of it has no place here.
    page: (crate::PageSetup, Vec<String>),
    shows: crate::SheetShows,
}

/// One part of a package that is in memory.
pub(crate) fn part_of(bytes: &[u8], name: &str) -> Option<Vec<u8>> {
    Package::read(std::io::Cursor::new(bytes)).ok()?.get(name).map(<[u8]>::to_vec)
}

pub(crate) fn number(s: Option<&str>) -> Option<f64> {
    s.and_then(|t| t.trim().trim_start_matches('=').parse::<f64>().ok()).filter(|n| n.is_finite())
}

/// `FFRRGGBB` as `#RRGGBB`.
fn color_of(n: &Node) -> Option<String> {
    let rgb = n.attr("rgb")?;
    let hex = rgb.get(rgb.len().checked_sub(6)?..)?;
    hex.bytes().all(|b| b.is_ascii_hexdigit()).then(|| format!("#{}", hex.to_uppercase()))
}

pub(crate) fn argb(color: &str) -> String {
    format!("FF{}", color.trim_start_matches('#').get(..6).unwrap_or("FFFFFF").to_uppercase())
}

/// The fills of the differential formats, by position.
fn fills(styles: Option<&[u8]>) -> Vec<Option<String>> {
    let Some(tree) = styles.and_then(|b| parse(b, &["cellXfs", "cellStyleXfs", "fonts", "borders"]).ok()) else { return vec![] };
    tree.child("dxfs").into_iter().flat_map(|d| d.all("dxf"))
        .map(|d| d.child("fill").and_then(|f| f.child("patternFill")).and_then(|p| p.child("bgColor").and_then(color_of).or_else(|| p.child("fgColor").and_then(color_of)))).collect()
}

/// A validation of the file as a rule; none when Alephgrid has nothing like it.
fn validation_of(n: &Node) -> Option<(SheetValidation, Option<String>)> {
    let text = |name: &str| n.child(name).map(|f| f.words()).filter(|t| !t.trim().is_empty());
    let (f1, f2) = (text("formula1"), text("formula2"));
    let says = |name: &str, most: usize| n.attr(name).map(|m| m.chars().take(most).collect::<String>()).filter(|m| !m.trim().is_empty());
    let shows = n.on("showErrorMessage") != Some(false);
    let mut v = SheetValidation {
        warn: !shows || matches!(n.attr("errorStyle"), Some("warning" | "information")),
        alert: match n.attr("errorStyle") { Some("warning") if shows => Some(AlertStyle::Warning), Some("information") if shows => Some(AlertStyle::Information), _ => None },
        message: says("error", 256),
        title: says("errorTitle", 64),
        prompt: says("prompt", 256),
        prompt_title: says("promptTitle", 64),
        ..SheetValidation::new(CellArea { row: 0, column: 0, rows: 1, columns: 1 })
    };
    let whole = match n.attr("type")? {
        "list" => {
            v.kind = Some(RuleKind::List);
            let f = f1?;
            if let Some(list) = f.trim().strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
                v.list = list.replace("\"\"", "\"").split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
                return (!v.list.is_empty()).then_some((v, None));
            }
            let (sheet, area) = place_of(&f)?;
            v.from = Some(ListCells { sheet_id: 0, area });
            return Some((v, Some(sheet.unwrap_or_default())));
        }
        "whole" => { v.kind = Some(RuleKind::Whole); true }
        "decimal" => { v.kind = Some(RuleKind::Number); false }
        "date" => { v.kind = Some(RuleKind::Date); true }
        "time" => { v.kind = Some(RuleKind::Time); false }
        "textLength" => { v.kind = Some(RuleKind::Text); true }
        "custom" => {
            v.kind = Some(RuleKind::Custom);
            v.formula = Some(format!("={}", f1?.trim().trim_start_matches('=')));
            return Some((v, None));
        }
        _ => return None,
    };
    let (a, b) = (number(f1.as_deref()), number(f2.as_deref()));
    // Bounds are kept inclusive: the next number up or down stands for "more than".
    let up = |n: f64| if whole { n.floor() + 1.0 } else { n.next_up() };
    let down = |n: f64| if whole { n.ceil() - 1.0 } else { n.next_down() };
    match n.attr("operator").unwrap_or("between") {
        "between" => { v.min = Some(a?); v.max = Some(b?); }
        "equal" => { v.min = Some(a?); v.max = Some(a?); }
        "greaterThan" => v.min = Some(up(a?)),
        "greaterThanOrEqual" => v.min = Some(a?),
        "lessThan" => v.max = Some(down(a?)),
        "lessThanOrEqual" => v.max = Some(a?),
        _ => return None,
    }
    Some((v, None))
}

/// A conditional format of the file as a colour rule; none when Alephgrid has nothing like it.
fn color_rule_of(n: &Node, fills: &[Option<String>]) -> Option<SheetColorRule> {
    let area = CellArea { row: 0, column: 0, rows: 1, columns: 1 };
    let mut rule = SheetColorRule { area, condition: String::new(), value: String::new(), color: String::new(), scale: None, bar: None };
    let formula = n.child("formula").map(|f| f.words());
    let points = |s: &Node| -> Option<Vec<(ScaleAt, Option<f64>)>> {
        s.all("cfvo").map(|c| {
            let v = number(c.attr("val"));
            Some(match c.attr("type")? {
                "min" | "autoMin" => (ScaleAt::Lowest, None),
                "max" | "autoMax" => (ScaleAt::Highest, None),
                "num" => (ScaleAt::Number, Some(v?)),
                "percent" => (ScaleAt::Percent, Some(v?)),
                "percentile" => (ScaleAt::Percentile, Some(v?)),
                _ => return None,
            })
        }).collect()
    };
    match n.attr("type")? {
        "colorScale" => {
            let s = n.child("colorScale")?;
            let colors: Vec<String> = s.all("color").map(color_of).collect::<Option<_>>()?;
            let mut at = points(s)?.into_iter().zip(colors).map(|((at, value), color)| ScalePoint { at, value, color });
            let (low, second, third) = (at.next()?, at.next()?, at.next());
            let (mid, high) = match third { Some(h) => (Some(second), h), None => (None, second) };
            rule.condition = "scale".into();
            rule.color = high.color.clone();
            rule.scale = Some(ColorScale { low, mid, high });
            return Some(rule);
        }
        "dataBar" => {
            let s = n.child("dataBar")?;
            let at = points(s)?;
            let num = |p: Option<&(ScaleAt, Option<f64>)>| p.filter(|p| p.0 == ScaleAt::Number).and_then(|p| p.1);
            rule.condition = "bar".into();
            rule.color = s.child("color").and_then(color_of)?;
            rule.bar = Some(DataBar { low: num(at.first()), high: num(at.get(1)) }).filter(|b| !matches!((b.low, b.high), (Some(a), Some(z)) if a >= z));
            rule.bar.as_ref()?;
            return Some(rule);
        }
        "cellIs" => {
            let f = formula?;
            rule.condition = match n.attr("operator")? { "greaterThan" => "greater", "lessThan" => "less", "equal" => "equal", _ => return None }.into();
            let text = f.trim().strip_prefix('"').and_then(|t| t.strip_suffix('"')).map(|t| t.replace("\"\"", "\""));
            rule.value = match (number(Some(&f)), text) {
                (Some(n), _) => format!("{n}"),
                (None, Some(t)) if rule.condition == "equal" => t,
                _ => return None,
            };
        }
        "containsText" => { rule.condition = "contains".into(); rule.value = n.attr("text")?.to_string(); }
        "containsBlanks" => rule.condition = "empty".into(),
        "notContainsBlanks" => rule.condition = "not_empty".into(),
        _ => return None,
    }
    rule.color = fills.get(n.attr("dxfId")?.parse::<usize>().ok()?)?.clone()?;
    Some(rule)
}

fn read_sheet(xml: &[u8], fills: &[Option<String>]) -> Result<Parts> {
    let tree = parse(xml, &["sheetData"])?;
    let mut out = Parts { locks: read_locks(&tree), outline: read_outline(xml, &tree)?, sparklines: read_sparklines(&tree), page: crate::xlsxpage::read(&tree), shows: crate::xlsxstyles::read_shows(&tree), scenarios: crate::scenarios::read_xlsx(&tree), ..Default::default() };
    let mut colors: Vec<(i64, SheetColorRule)> = Vec::new();
    for c in tree.all("conditionalFormatting") {
        for r in c.all("cfRule") {
            let Some(rule) = color_rule_of(r, fills) else { continue };
            let priority = r.attr("priority").and_then(|p| p.parse().ok()).unwrap_or(i64::MAX);
            colors.extend(areas_of(c.attr("sqref").unwrap_or("")).into_iter().map(|area| (priority, SheetColorRule { area, ..rule.clone() })));
        }
    }
    colors.sort_by_key(|(p, _)| *p);
    out.rules.colors = colors.into_iter().map(|(_, r)| r).take(100).collect();
    // Lists on other sheets are written in an extension, with the cells in an element.
    for n in tree.find("dataValidation") {
        let Some((v, sheet)) = validation_of(n) else { continue };
        let sqref = n.attr("sqref").map(str::to_string).or_else(|| n.child("sqref").map(Node::words)).unwrap_or_default();
        for area in areas_of(&sqref) {
            if out.rules.validations.len() == 100 {
                break;
            }
            if let Some(s) = &sheet {
                out.lists.push((out.rules.validations.len(), s.clone()));
            }
            out.rules.validations.push(SheetValidation { area, ..v.clone() });
        }
    }
    Ok(out)
}

/// The cells of a sheet that are in none of `areas`, as rectangles.
fn all_but(areas: &[CellArea]) -> Vec<CellArea> {
    let mut left = vec![CellArea { row: 0, column: 0, rows: MAX_ROWS, columns: MAX_COLUMNS }];
    for a in areas {
        let (r0, r1, c0, c1) = (a.row, a.row + a.rows, a.column, a.column + a.columns);
        left = left.into_iter().flat_map(|b| {
            let (b0, b1, d0, d1) = (b.row, b.row + b.rows, b.column, b.column + b.columns);
            if r0 >= b1 || r1 <= b0 || c0 >= d1 || c1 <= d0 {
                return vec![b];
            }
            let (m0, m1) = (r0.max(b0), r1.min(b1));
            let part = |row: u32, end: u32, column: u32, stop: u32| (end > row && stop > column).then(|| CellArea { row, column, rows: end - row, columns: stop - column });
            [part(b0, m0, d0, d1), part(m1, b1, d0, d1), part(m0, m1, d0, c0.max(d0)), part(m0, m1, c1.min(d1), d1)].into_iter().flatten().collect()
        }).collect();
    }
    left
}

/// A locked sheet is a protected one, whose open cells are ranges anyone may edit. A password is
/// written as the salted hash the format defines: it tells a program to ask, and protects nothing.
fn write_locks(locks: &SheetLocks) -> (String, String) {
    let open = if locks.sheet { locks.open.clone() } else if locks.ranges.is_empty() { return Default::default() } else { all_but(&locks.ranges.iter().map(|r| r.area).collect::<Vec<_>>()) };
    let ranges: String = open.iter().enumerate().map(|(i, a)| format!(r#"<protectedRange sqref="{}" name="Open{}"/>"#, area_ref(a), i + 1)).collect();
    let a = locks.allow;
    // In the file "1" means refused. What a range lock leaves alone stays allowed.
    let mut p = r#"<sheetProtection"#.to_string();
    if let Some(w) = locks.password.as_ref().filter(|w| !w.hash.is_empty()) {
        p += &format!(r#" algorithmName="{}" hashValue="{}" saltValue="{}" spinCount="{}""#, w.algorithm, w.hash, w.salt, w.rounds);
    }
    p += r#" sheet="1" scenarios="1""#;
    for (name, allowed, refused_by_default) in [("objects", a.objects, false), ("formatCells", a.format_cells, true), ("formatColumns", a.format_columns, true), ("formatRows", a.format_rows, true), ("insertColumns", a.insert_columns, true), ("insertRows", a.insert_rows, true), ("deleteColumns", a.delete_columns, true), ("deleteRows", a.delete_rows, true), ("sort", a.sort, true), ("autoFilter", a.filter, true), ("selectLockedCells", a.select_locked, false), ("selectUnlockedCells", a.select_open, false)] {
        if allowed == refused_by_default {
            p += &format!(r#" {name}="{}""#, u8::from(!allowed));
        }
    }
    p += "/>";
    (p, if ranges.is_empty() { ranges } else { format!("<protectedRanges>{ranges}</protectedRanges>") })
}

fn read_locks(tree: &Node) -> SheetLocks {
    if tree.child("sheetProtection").and_then(|p| p.on("sheet")) != Some(true) {
        return SheetLocks::default();
    }
    // A range with a password is closed to whoever does not have it.
    let open = tree.child("protectedRanges").into_iter().flat_map(|p| p.all("protectedRange")).filter(|r| r.attr("password").is_none() && r.attr("hashValue").is_none())
        .flat_map(|r| areas_of(r.attr("sqref").unwrap_or(""))).take(200).collect();
    let p = tree.child("sheetProtection");
    let refused = |name: &str, or: bool| p.and_then(|p| p.on(name)).unwrap_or(or);
    let text = |name: &str| p.and_then(|p| p.attr(name)).unwrap_or("");
    let password = crate::sheetlocks::SheetPassword::from_file(text("algorithmName"), text("saltValue"), text("hashValue"), text("spinCount").parse().unwrap_or(0)).filter(|w| !w.hash.is_empty());
    let allow = crate::SheetAllowed {
        select_locked: !refused("selectLockedCells", false),
        select_open: !refused("selectUnlockedCells", false),
        format_cells: !refused("formatCells", true),
        format_columns: !refused("formatColumns", true),
        format_rows: !refused("formatRows", true),
        insert_columns: !refused("insertColumns", true),
        insert_rows: !refused("insertRows", true),
        delete_columns: !refused("deleteColumns", true),
        delete_rows: !refused("deleteRows", true),
        sort: !refused("sort", true),
        filter: !refused("autoFilter", true),
        objects: !refused("objects", false),
    };
    SheetLocks { sheet: true, open, allow, password, ..Default::default() }
}

const REL: &str = r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// Grid pixels in the format's unit of length.
const EMU: u64 = 9_525;

/// Write pictures and charts as a drawing over the cells; a picture inside a cell stands over
/// its cell.
fn write_drawing(package: &mut Package, part: &str, xml: &mut String, images: &[(crate::SheetImage, String, Vec<u8>)], charts: &[(crate::SheetChart, String)]) {
    if images.is_empty() && charts.is_empty() || xml.contains("<drawing ") {
        return;
    }
    let drawing = package.free("xl/drawings/drawing", "xml");
    // Taken before its pictures are related to it.
    package.put(&drawing, Vec::new());
    let mut files: HashMap<String, String> = HashMap::new();
    let mut each = String::new();
    for (i, (p, kind, bytes)) in images.iter().enumerate() {
        let id = files.entry(p.file.clone()).or_insert_with(|| {
            let media = package.free("xl/media/image", kind);
            package.put(&media, bytes.clone());
            package.content_type(&format!(".{kind}"), &format!("image/{kind}"));
            package.relate(&drawing, "image", &media)
        });
        let (w, h) = (p.width as u64 * EMU, p.height as u64 * EMU);
        each.push_str(&format!(
            r#"<xdr:oneCellAnchor><xdr:from><xdr:col>{}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="{w}" cy="{h}"/><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{}" name="Picture {}" descr="{}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="{id}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:oneCellAnchor>"#,
            p.column, p.row, i + 2, i + 1, esc(&p.alt)));
    }
    each += &charts::anchors(package, &drawing, charts, images.len());
    package.put(&drawing, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" {REL}>{each}</xdr:wsDr>"#).into_bytes());
    package.content_type(&drawing, "application/vnd.openxmlformats-officedocument.drawing+xml");
    let id = package.relate(part, "drawing", &drawing);
    insert(xml, "drawing", &format!(r#"<drawing {REL} r:id="{id}"/>"#));
}

/// The pictures of a sheet whose files are in the package; one that points elsewhere is not
/// followed. Cropping and turning are not read.
fn read_images(package: &Package, part: &str) -> Vec<(Vec<u8>, ImagePlace)> {
    let mut out = Vec::new();
    for at in package.relations(part).into_values().filter(|t| t.starts_with("xl/drawings/") && t.ends_with(".xml")) {
        let Some(tree) = package.get(&at).and_then(|b| parse(b, &[]).ok()) else { continue };
        let files = package.relations(&at);
        for anchor in tree.children.iter().filter(|a| a.name.ends_with("CellAnchor")) {
            let Some(pic) = anchor.child("pic") else { continue };
            let Some(bytes) = pic.find("blip").first().and_then(|b| files.get(b.attr("embed")?)).and_then(|f| package.get(f)) else { continue };
            if crate::image_kind(bytes).is_none() || bytes.len() > crate::MAX_IMAGE_BYTES {
                continue;
            }
            let from = |name: &str| anchor.child("from").and_then(|f| f.child(name)).and_then(|n| n.words().trim().parse::<u32>().ok());
            let (Some(row), Some(column)) = (from("row"), from("col")) else { continue };
            let size = anchor.child("ext").or_else(|| pic.find("xfrm").first().and_then(|x| x.child("ext")));
            let side = |name: &str| size.and_then(|e| e.attr(name)).and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0).map_or(200, |v| (v / EMU).clamp(8, 4_000) as u32);
            let alt = pic.find("cNvPr").first().and_then(|n| n.attr("descr")).unwrap_or("").chars().take(500).collect();
            out.push((bytes.to_vec(), ImagePlace { row, column, width: side("cx"), height: side("cy"), alt, in_cell: false }));
        }
    }
    out
}

/// Sparklines are an extension of the format: a group for each kind.
fn write_sparklines(xml: &mut String, lines: &[Sparkline], sheet: &str) {
    if lines.is_empty() || xml.contains("<extLst") {
        return;
    }
    let sheet = esc(&format!("'{}'", sheet.replace('\'', "''")));
    let groups: String = [(SparkKind::Line, ""), (SparkKind::Bars, r#" type="column""#), (SparkKind::WinLoss, r#" type="stacked" negative="1""#)].iter().filter_map(|(kind, says)| {
        let each: String = lines.iter().filter(|s| s.kind == *kind).map(|s| format!("<x14:sparkline><xm:f>{sheet}!{}</xm:f><xm:sqref>{}{}</xm:sqref></x14:sparkline>", area_ref(&s.data), column_name(s.column), s.row + 1)).collect();
        (!each.is_empty()).then(|| format!(r#"<x14:sparklineGroup{says} displayEmptyCellsAs="gap"><x14:colorSeries rgb="FF047857"/><x14:colorNegative rgb="FFB91C1C"/><x14:sparklines>{each}</x14:sparklines></x14:sparklineGroup>"#))
    }).collect();
    insert(xml, "extLst", &format!(r#"<extLst><ext uri="{{05C60535-1F16-4fd2-B633-F4F36F0B64E0}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">{groups}</x14:sparklineGroups></ext></extLst>"#));
}

/// Those that draw one row or column of cells, with the sheet the cells are on.
fn read_sparklines(tree: &Node) -> Vec<(Option<String>, Sparkline)> {
    tree.find("sparklineGroup").into_iter().flat_map(|g| {
        let kind = match g.attr("type") { Some("column") => SparkKind::Bars, Some("stacked") => SparkKind::WinLoss, _ => SparkKind::Line };
        g.find("sparkline").into_iter().filter_map(move |s| {
            let (sheet, data) = place_of(&s.child("f")?.words())?;
            let at = area_of(&s.child("sqref")?.words())?;
            ((data.rows == 1 || data.columns == 1) && data.rows as u64 * data.columns as u64 <= 500).then_some((sheet, Sparkline { row: at.row, column: at.column, data, kind }))
        })
    }).take(1_000).collect()
}

/// What a file of another format holds beside its cells, for one sheet.
#[derive(Default)]
pub(crate) struct Extras {
    pub notes: Vec<CellNote>,
    pub outline: SheetOutline,
    pub colors: Vec<SheetColorRule>,
}

/// Put those in a finished file, one for each sheet in order.
pub(crate) fn add_extras(path: &std::path::Path, extras: &[Extras]) -> Result<()> {
    if extras.iter().all(|e| e.notes.is_empty() && e.colors.is_empty() && e.outline == SheetOutline::default()) {
        return Ok(());
    }
    let mut package = Package::open(path)?;
    let known = fills(package.get("xl/styles.xml")).len();
    let (mut dxfs, mut done) = (Vec::new(), Vec::new());
    for ((name, part), e) in package.sheets()?.into_iter().zip(extras) {
        let Some(mut xml) = package.get(&part).map(|b| String::from_utf8_lossy(b).into_owned()) else { continue };
        write_outline(&mut xml, &e.outline);
        threads::write(&mut package, &part, &mut xml, &name, &e.notes, &[], &mut Default::default(), &mut Vec::new());
        insert(&mut xml, "conditionalFormatting", &write_colors(&e.colors, &mut dxfs));
        done.push((part, xml));
    }
    put_sheets(&mut package, done, &dxfs, known)?;
    package.write(path)
}

/// Put finished sheets in the package, and the formats of their rules after the `known` ones.
fn put_sheets(package: &mut Package, done: Vec<(String, String)>, dxfs: &[String], known: usize) -> Result<()> {
    for (part, mut xml) in done {
        for i in (0..dxfs.len()).rev() {
            xml = xml.replace(&format!("dxfId=\"@{i}\""), &format!("dxfId=\"{}\"", known + i));
        }
        package.put(&part, xml.into_bytes());
    }
    if dxfs.is_empty() {
        return Ok(());
    }
    let mut styles = String::from_utf8(package.get("xl/styles.xml").context("the file has no styles")?.to_vec())?;
    let start = styles.find("<dxfs").context("the styles have no place for formats")?;
    let head = start + styles[start..].find('>').context("the styles are cut off")? + 1;
    let open = format!("<dxfs count=\"{}\">", known + dxfs.len());
    if styles[start..head].ends_with("/>") {
        styles.replace_range(start..head, &format!("{open}{}</dxfs>", dxfs.concat()));
    } else {
        let end = head + styles[head..].find("</dxfs>").context("the styles are cut off")?;
        styles.insert_str(end, &dxfs.concat());
        styles.replace_range(start..head, &open);
    }
    package.put("xl/styles.xml", styles.into_bytes());
    Ok(())
}

/// The notes of a sheet, from the part that holds them.
fn read_notes(package: &Package, part: &str) -> Vec<CellNote> {
    let Some(at) = package.relations(part).into_values().find(|t| t.contains("comments") && !t.contains("threaded")) else { return vec![] };
    let Some(tree) = package.get(&at).and_then(|b| parse(b, &[]).ok()) else { return vec![] };
    tree.find("comment").into_iter().filter_map(|c| {
        let a = area_of(c.attr("ref")?)?;
        // The texts only: not how a phonetic guide spells them.
        let text: String = c.child("text")?.find("t").into_iter().map(Node::words).collect();
        let text = text.trim().chars().take(2_000).collect::<String>();
        (!text.is_empty()).then_some(CellNote { row: a.row, column: a.column, text })
    }).take(5_000).collect()
}

/// The groups of a sheet, from the levels of its rows and columns.
fn read_outline(xml: &[u8], tree: &Node) -> Result<SheetOutline> {
    let mut columns = Vec::new();
    for c in tree.child("cols").into_iter().flat_map(|c| c.all("col")) {
        let n = |name: &str| c.attr(name).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let level = n("outlineLevel") as usize;
        if level > 0 && n("min") > 0 {
            columns.extend((n("min") - 1..n("max").min(MAX_COLUMNS)).map(|i| (i, level, c.on("hidden") == Some(true))));
        }
    }
    let mut rows = Vec::new();
    let mut reader = quick_xml::Reader::from_reader(xml);
    loop {
        match reader.read_event()? {
            quick_xml::events::Event::Start(e) | quick_xml::events::Event::Empty(e) if e.local_name().as_ref() == "row" => {
                let (mut at, mut level, mut hidden) = (0u32, 0usize, false);
                for a in e.attributes().flatten() {
                    let v = a.value.as_ref();
                    match a.key.as_ref() {
                        "r" => at = v.parse().unwrap_or(0),
                        "outlineLevel" => level = v.parse().unwrap_or(0),
                        "hidden" => hidden = matches!(v, "1" | "true"),
                        _ => {}
                    }
                }
                if level > 0 && at > 0 && at < MAX_ROWS {
                    rows.push((at - 1, level.min(7), hidden));
                }
            }
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
    }
    columns.sort();
    rows.sort();
    Ok(SheetOutline { rows: groups_of(&rows), columns: groups_of(&columns) })
}

/// Write the levels of grouped rows and columns into a sheet's part.
fn write_outline(xml: &mut String, outline: &SheetOutline) {
    if outline.rows.is_empty() && outline.columns.is_empty() {
        return;
    }
    // Rows and columns after a folded group carry its button.
    let says = |groups: &[crate::LineGroup], line: u32| {
        let mut s = String::new();
        let n = level(groups, line);
        if n > 0 { s += &format!(r#" outlineLevel="{n}""#); }
        if groups.iter().any(|g| g.collapsed && g.start + g.count == line) { s += r#" collapsed="1""#; }
        s
    };
    if !outline.rows.is_empty() {
        let mut due: std::collections::BTreeMap<u32, String> = outline.rows.iter().flat_map(|g| g.start..=g.start + g.count).map(|r| (r, says(&outline.rows, r))).filter(|(_, s)| !s.is_empty()).collect();
        let empty = |r: u32, s: &str| format!(r#"<row r="{}"{s}/>"#, r + 1);
        if let Some(at) = xml.find("<sheetData/>") {
            xml.replace_range(at..at + 12, "<sheetData></sheetData>");
        }
        if let (Some(from), Some(to)) = (xml.find("<sheetData>").map(|i| i + 11), xml.rfind("</sheetData>")) {
            let body = &xml[from..to];
            let mut out = String::with_capacity(body.len() + due.len() * 24);
            let mut rest = body;
            while let Some(i) = rest.find("<row ") {
                let end = rest[i..].find('>').map_or(rest.len(), |e| i + e);
                let tag = &rest[i..end];
                let r = tag.find(" r=\"").and_then(|a| tag[a + 4..].split('"').next()).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1) - 1;
                out += &rest[..i];
                while let Some((&before, _)) = due.first_key_value().filter(|(b, _)| **b < r) {
                    let s = due.remove(&before).unwrap_or_default();
                    out += &empty(before, &s);
                }
                out += "<row";
                out += &due.remove(&r).unwrap_or_default();
                out += &tag[4..];
                rest = &rest[end..];
            }
            out += rest;
            for (r, s) in due { out += &empty(r, &s); }
            xml.replace_range(from..to, &out);
        }
    }
    if !outline.columns.is_empty() {
        // One element for each column that is said anything about.
        let mut each: std::collections::BTreeMap<u32, String> = Default::default();
        if let (Some(from), Some(to)) = (xml.find("<cols>"), xml.find("</cols>").map(|i| i + 7)) {
            if let Ok(tree) = parse(&xml.as_bytes()[from..to], &[]) {
                for c in tree.find("col") {
                    let n = |name: &str| c.attr(name).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1);
                    let kept: String = c.attrs.iter().filter(|(k, _)| k != "min" && k != "max").map(|(k, v)| format!(r#" {k}="{}""#, esc(v))).collect();
                    // A file may say column 0, which there is not.
                    for i in n("min").max(1) - 1..n("max").min(MAX_COLUMNS) { each.insert(i, kept.clone()); }
                }
            }
            xml.replace_range(from..to, "");
        }
        for c in outline.columns.iter().flat_map(|g| g.start..=g.start + g.count) {
            let s = says(&outline.columns, c);
            if !s.is_empty() && each.get(&c).is_none_or(|e| !e.contains("outlineLevel") && !e.contains("collapsed")) {
                each.entry(c).or_insert_with(|| r#" width="12.7""#.to_string()).push_str(&s);
            }
        }
        // Neighbours alike share one.
        let mut runs: Vec<(u32, u32, String)> = Vec::new();
        for (c, s) in each {
            match runs.last_mut() {
                Some((_, last, same)) if *last + 1 == c && *same == s => *last = c,
                _ => runs.push((c, c, s)),
            }
        }
        let cols: String = runs.iter().map(|(a, b, s)| format!(r#"<col min="{}" max="{}"{s}/>"#, a + 1, b + 1)).collect();
        insert(xml, "cols", &format!("<cols>{cols}</cols>"));
    }
    let levels = format!(r#" outlineLevelRow="{}" outlineLevelCol="{}""#, depth(&outline.rows), depth(&outline.columns));
    match xml.find("<sheetFormatPr") {
        Some(at) if !xml[at..].split('>').next().unwrap_or("").contains("outlineLevel") => xml.insert_str(at + 14, &levels),
        Some(_) => {}
        None => insert(xml, "sheetFormatPr", &format!(r#"<sheetFormatPr defaultRowHeight="15"{levels}/>"#)),
    }
}

/// Where new elements go: the parts of a worksheet have a fixed order.
const ORDER: &[&str] = &[
    "sheetPr", "dimension", "sheetViews", "sheetFormatPr", "cols", "sheetData", "sheetCalcPr", "sheetProtection", "protectedRanges", "scenarios", "autoFilter",
    "sortState", "dataConsolidate", "customSheetViews", "mergeCells", "phoneticPr", "conditionalFormatting", "dataValidations", "hyperlinks", "printOptions", "pageMargins",
    "pageSetup", "headerFooter", "rowBreaks", "colBreaks", "customProperties", "cellWatches", "ignoredErrors", "smartTags", "drawing", "legacyDrawing",
    "legacyDrawingHF", "drawingHF", "picture", "oleObjects", "controls", "webPublishItems", "tableParts", "extLst",
];

/// Put `new`, elements named `name`, at their place in the worksheet part `xml`.
pub(crate) fn insert(xml: &mut String, name: &str, new: &str) {
    let after = ORDER.iter().position(|o| *o == name).map_or(ORDER.len(), |i| i + 1);
    let body = xml.find("<sheetData").unwrap_or(0);
    // Cells hold no element of these names, so the first hit is the element itself.
    let from = if ORDER[..after.min(ORDER.len())].contains(&"sheetData") { body } else { 0 };
    let at = ORDER[after.min(ORDER.len())..].iter().filter_map(|o| {
        xml[from..].match_indices(&format!("<{o}")).map(|(i, m)| (i + from, i + from + m.len()))
            .find(|(_, end)| xml[*end..].starts_with([' ', '>', '/', '\n', '\r', '\t'])).map(|(i, _)| i)
    }).min().or_else(|| xml.rfind("</worksheet>"));
    if let Some(at) = at {
        xml.insert_str(at, new);
    }
}

/// Take out the conditional formats that `written` writes itself.
fn without_known_formats(xml: &mut String, fills: &[Option<String>]) {
    let mut from = 0;
    while let Some(start) = xml[from..].find("<conditionalFormatting").map(|i| i + from) {
        let Some(end) = xml[start..].find("</conditionalFormatting>").map(|i| start + i + "</conditionalFormatting>".len()) else { break };
        let known = parse(&xml.as_bytes()[start..end], &[]).is_ok_and(|n| n.children.iter().all(|r| r.name != "cfRule" || color_rule_of(r, fills).is_some()));
        if known { xml.replace_range(start..end, ""); } else { from = end; }
    }
}

/// The colour scale of a rule; a shade by "low,high" is a scale from white.
pub(crate) fn scale_of(r: &SheetColorRule) -> Option<ColorScale> {
    if r.condition != "scale" {
        return None;
    }
    r.scale.clone().or_else(|| {
        let (a, b) = r.value.split_once(',')?;
        let point = |v: f64, color: &str| ScalePoint { at: ScaleAt::Number, value: Some(v), color: color.into() };
        Some(ColorScale { low: point(number(Some(a))?, "#FFFFFF"), mid: None, high: point(number(Some(b))?, &r.color) })
    })
}

pub(crate) fn write_colors(rules: &[SheetColorRule], dxfs: &mut Vec<String>) -> String {
    let mut out = String::new();
    for (i, r) in rules.iter().enumerate() {
        let (priority, at) = (i + 1, area_ref(&r.area));
        let first = format!("{}{}", column_name(r.area.column), r.area.row + 1);
        let point = |p: &ScalePoint| {
            let v = p.value.unwrap_or(0.0);
            match p.at {
                ScaleAt::Lowest => r#"<cfvo type="min"/>"#.to_string(),
                ScaleAt::Highest => r#"<cfvo type="max"/>"#.to_string(),
                ScaleAt::Number => format!(r#"<cfvo type="num" val="{v}"/>"#),
                ScaleAt::Percent => format!(r#"<cfvo type="percent" val="{v}"/>"#),
                ScaleAt::Percentile => format!(r#"<cfvo type="percentile" val="{v}"/>"#),
            }
        };
        let rule = if let Some(b) = &r.bar {
            let edge = |n: Option<f64>, auto: &str| n.map_or(format!(r#"<cfvo type="{auto}"/>"#), |n| format!(r#"<cfvo type="num" val="{n}"/>"#));
            format!(r#"<cfRule type="dataBar" priority="{priority}"><dataBar>{}{}<color rgb="{}"/></dataBar></cfRule>"#, edge(b.low, "min"), edge(b.high, "max"), argb(&r.color))
        } else if let Some(s) = scale_of(r) {
            let points: Vec<&ScalePoint> = [Some(&s.low), s.mid.as_ref(), Some(&s.high)].into_iter().flatten().collect();
            let (at, colors): (String, String) = (points.iter().map(|p| point(p)).collect(), points.iter().map(|p| format!(r#"<color rgb="{}"/>"#, argb(&p.color))).collect());
            format!(r#"<cfRule type="colorScale" priority="{priority}"><colorScale>{at}{colors}</colorScale></cfRule>"#)
        } else {
            let quote = |t: &str| esc(&format!("\"{}\"", t.replace('"', "\"\"")));
            let value = number(Some(&r.value)).map_or_else(|| quote(&r.value), |n| format!("{n}"));
            let (kind, formula) = match r.condition.as_str() {
                "greater" => (r#"type="cellIs" operator="greaterThan""#.to_string(), value),
                "less" => (r#"type="cellIs" operator="lessThan""#.to_string(), value),
                "equal" => (r#"type="cellIs" operator="equal""#.to_string(), value),
                "contains" => (format!(r#"type="containsText" operator="containsText" text="{}""#, esc(&r.value)), format!("NOT(ISERROR(SEARCH({},{first})))", quote(&r.value))),
                "empty" => (r#"type="containsBlanks""#.to_string(), format!("LEN(TRIM({first}))=0")),
                "not_empty" => (r#"type="notContainsBlanks""#.to_string(), format!("LEN(TRIM({first}))&gt;0")),
                _ => continue,
            };
            dxfs.push(format!(r#"<dxf><fill><patternFill patternType="solid"><fgColor rgb="{0}"/><bgColor rgb="{0}"/></patternFill></fill></dxf>"#, argb(&r.color)));
            // The position is made absolute when the styles are written.
            format!(r#"<cfRule {kind} dxfId="@{}" priority="{priority}"><formula>{formula}</formula></cfRule>"#, dxfs.len() - 1)
        };
        out.push_str(&format!(r#"<conditionalFormatting sqref="{at}">{rule}</conditionalFormatting>"#));
    }
    out
}

fn write_validations(rules: &[SheetValidation], sheet_name: &impl Fn(u32) -> Option<String>, notes: &mut Vec<String>, on: &str, helper: &mut helper::Helper) -> String {
    let mut out = String::new();
    let mut n = 0;
    for v in rules {
        let kind = v.kind.unwrap_or(if v.list.is_empty() && v.from.is_none() { RuleKind::Number } else { RuleKind::List });
        let at = area_ref(&v.area);
        let mut formulas = String::new();
        let mut operator = "";
        let name = match kind {
            RuleKind::List => {
                let f = match &v.from {
                    // Its cells were deleted.
                    Some(f) if f.area.rows == 0 => "#REF!".to_string(),
                    Some(f) => {
                        let Some(s) = sheet_name(f.sheet_id) else { continue };
                        let a = &f.area;
                        format!("{}!${}${}:${}${}", quoted(&s), column_name(a.column), a.row + 1, column_name(a.column + a.columns - 1), a.row + a.rows)
                    }
                    None if v.list.iter().any(|t| t.contains(',')) || v.list.join(",").chars().count() > 255 => {
                        // Too long for the rule itself, or its commas would cut it: the values
                        // go to cells of the hidden sheet.
                        let count = v.list.len() as u32;
                        let (row, column) = helper.room(1, 1 + count);
                        helper.put(row, column, helper::Value::Text(format!("{on}!{at}")));
                        for (i, t) in v.list.iter().enumerate() {
                            let value = match t.parse::<f64>() { Ok(n) if n.to_string() == *t => helper::Value::Number(n), _ => helper::Value::Text(t.clone()) };
                            helper.put(row + 1 + i as u32, column, value);
                        }
                        helper.reference(&CellArea { row: row + 1, column, rows: count, columns: 1 })
                    }
                    None => format!("\"{}\"", v.list.join(",").replace('"', "\"\"")),
                };
                formulas = format!("<formula1>{}</formula1>", esc(&f));
                if v.several || v.chips {
                    notes.push(format!("{on}!{at}: the file has the list, but not its chips{}", if v.several { ", and offers one value at a time" } else { "" }));
                }
                "list"
            }
            RuleKind::Checkbox => {
                notes.push(format!("{on}!{at}: checkboxes are in the file as cells with TRUE or FALSE"));
                formulas = "<formula1>\"TRUE,FALSE\"</formula1>".into();
                "list"
            }
            RuleKind::Custom => {
                let Some((f, _)) = v.formula_parts() else { continue };
                if f.chars().count() > 255 {
                    notes.push(format!("{on}!{at}: the formula of a rule is longer than the file allows (255 characters) and was left out"));
                    continue;
                }
                formulas = format!("<formula1>{}</formula1>", esc(f));
                "custom"
            }
            _ => {
                if v.contains.is_some() {
                    notes.push(format!("{on}!{at}: a rule for words a text contains has no equal in the file; only its length was written"));
                }
                operator = match (v.min, v.max) {
                    (Some(_), Some(_)) => "between",
                    (Some(_), None) => "greaterThanOrEqual",
                    (None, Some(_)) => "lessThanOrEqual",
                    // Any number or date: between the least and the most there can be.
                    (None, None) if kind == RuleKind::Text => continue,
                    (None, None) => "greaterThanOrEqual",
                };
                let least = if matches!(kind, RuleKind::Date | RuleKind::Time) { 0.0 } else { -1e307 };
                for (i, x) in [v.min, v.max].into_iter().flatten().chain((v.min.is_none() && v.max.is_none()).then_some(least)).enumerate() {
                    formulas.push_str(&format!("<formula{0}>{x}</formula{0}>", i + 1));
                }
                match kind { RuleKind::Whole => "whole", RuleKind::Date => "date", RuleKind::Time => "time", RuleKind::Text => "textLength", _ => "decimal" }
            }
        };
        let style = match (v.warn, v.alert) { (false, _) => "", (true, Some(AlertStyle::Information)) => r#" errorStyle="information""#, _ => r#" errorStyle="warning""# };
        let says = |name: &str, text: &Option<String>, most: usize| text.as_ref().filter(|t| !t.trim().is_empty()).map(|t| format!(r#" {name}="{}""#, esc(&t.chars().take(most).collect::<String>()))).unwrap_or_default();
        let prompt = format!("{}{}", says("promptTitle", &v.prompt_title, 32), says("prompt", &v.prompt, 255));
        let shows = if prompt.is_empty() { "" } else { r#" showInputMessage="1""# };
        let title = says("errorTitle", &v.title, 32);
        let operator = if operator.is_empty() || operator == "between" { String::new() } else { format!(r#" operator="{operator}""#) };
        // A rule that only marks says nothing when a value is entered.
        let error_shows = !(v.warn && v.alert.is_none()) as u8;
        let error = v.message.as_ref().map(|m| format!(r#" error="{}""#, esc(&m.chars().take(225).collect::<String>()))).unwrap_or_default();
        out.push_str(&format!(r#"<dataValidation type="{name}"{style}{operator} allowBlank="1"{shows} showErrorMessage="{error_shows}"{title}{error}{prompt} sqref="{at}">{formulas}</dataValidation>"#));
        n += 1;
    }
    if n == 0 { String::new() } else { format!(r#"<dataValidations count="{n}">{out}</dataValidations>"#) }
}

impl Reader {
    /// Add to the file at `path`, which holds this workbook's sheets, what the sheet engine left
    /// out. `tables` are those the file has a sheet for. Returns notes about what the format
    /// cannot hold.
    pub(crate) fn write_xlsx_parts(&self, path: &std::path::Path, tables: &[crate::xlsx::TableRecord]) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        // A hidden sheet is still a sheet: it keeps its rules, charts and the rest.
        let _all = crate::sheets::HiddenToo::new();
        let sheets = self.sheets().list();
        let ids: HashMap<u32, String> = { let s = self.sheets(); sheets.iter().filter_map(|i| Some((s.sheet_id(i.index).ok()?, i.name.clone()))).collect() };
        let mut package = Package::open(path)?;
        let mut dxfs = Vec::new();
        let known = fills(package.get("xl/styles.xml"));
        let mut done = Vec::new();
        let mut print_names = String::new();
        let mut helper = helper::Helper::new(&package.sheets()?);
        let mut people = threads::People::default();
        for (at, (name, part)) in package.sheets()?.into_iter().enumerate() {
            // The colour rules of the Table whose records are here.
            let of_table = |dxfs: &mut Vec<String>| tables.iter().find(|t| t.sheet == name).and_then(|t| Some(crate::xlsxtables::write_rules(t.look.as_ref()?, &t.columns, &t.dates, t.kept, dxfs))).unwrap_or_default();
            let Some(info) = sheets.iter().find(|s| s.name == name) else {
                let added = of_table(&mut dxfs);
                if let Some(xml) = package.get(&part).filter(|_| !added.is_empty()) {
                    let mut xml = String::from_utf8(xml.to_vec()).context("a sheet's part is not text")?;
                    insert(&mut xml, "conditionalFormatting", &added);
                    done.push((part, xml));
                }
                continue;
            };
            let rules: SheetRules = self.thing(info.index)?;
            let Some(xml) = package.get(&part) else { continue };
            let mut xml = String::from_utf8(xml.to_vec()).context("a sheet's part is not text")?;
            write_outline(&mut xml, &self.sheet_outline(info.index)?);
            crate::xlsxstyles::write_shows(&mut xml, &self.sheet_shows(info.index)?);
            let (locked, open) = write_locks(&self.thing(info.index)?);
            insert(&mut xml, "sheetProtection", &locked);
            insert(&mut xml, "protectedRanges", &open);
            let (fit, large): (Vec<_>, Vec<_>) = self.scenarios(info.index)?.into_iter().partition(|s| s.cells.len() <= crate::scenarios::FILE_CELLS);
            notes.extend(large.iter().map(|s| format!("{name}: the scenario {:?} changes more than {} cells, more than a file holds, and was left out", s.name, crate::scenarios::FILE_CELLS)));
            insert(&mut xml, "scenarios", &crate::scenarios::write_xlsx(&fit));
            let page: crate::PageSetup = self.thing(info.index)?;
            crate::xlsxpage::write(&mut xml, &page, &name, &mut notes);
            print_names += &crate::xlsxpage::names(&page, &name, at);
            write_sparklines(&mut xml, &self.sparkline_list(info.index)?, &name);
            let mut pictures = Vec::new();
            for p in self.images(info.index)? {
                let (kind, bytes) = self.image_data(&p.file)?;
                pictures.push((p, kind, bytes));
            }
            let charts = self.chart_parts(info.index, &name, tables, &mut helper, &mut notes)?;
            write_drawing(&mut package, &part, &mut xml, &pictures, &charts);
            shapes::write(&mut package, &part, &mut xml, &self.shapes(info.index)?);
            threads::write(&mut package, &part, &mut xml, &name, &self.cell_notes(info.index)?, &self.comments(info.index)?, &mut people, &mut notes);
            without_known_formats(&mut xml, &known);
            let colors = write_colors(&rules.colors, &mut dxfs) + &of_table(&mut dxfs);
            insert(&mut xml, "conditionalFormatting", &colors);
            // In the file a formula is written for the first cell of its area.
            let mut validations = rules.validations.clone();
            for v in validations.iter_mut().filter(|v| v.is() == RuleKind::Custom) {
                let first = RuleCell { row: v.area.row, column: v.area.column };
                if let Some(f) = self.sheets().formula_for(info.index, v, first) {
                    v.formula = Some(f);
                }
            }
            insert(&mut xml, "dataValidations", &write_validations(&validations, &|id| ids.get(&id).cloned(), &mut notes, &name, &mut helper));
            done.push((part, xml));
        }
        put_sheets(&mut package, done, &dxfs, known.len())?;
        let mut errors = crate::xlsxerrors::Errors::default();
        for (_, part) in package.sheets()? {
            let mended = package.get(&part).and_then(|xml| errors.mend(std::str::from_utf8(xml).ok()?));
            if let Some(xml) = mended { package.put(&part, xml.into_bytes()); }
        }
        notes.extend(errors.notes());
        people.write(&mut package);
        notes.extend(helper.note());
        helper.write(&mut package)?;
        if let Some(styles) = package.get("xl/styles.xml") {
            let styles = crate::xlsxstyles::write(std::str::from_utf8(styles)?, &self.sheets().border_table());
            package.put("xl/styles.xml", styles.into_bytes());
        }
        let mut book = String::from_utf8(package.get("xl/workbook.xml").context("the file has no workbook part")?.to_vec())?;
        crate::xlsxpage::write_names(&mut book, &print_names);
        crate::calculation::write_xlsx(&mut book, &self.sheets().calculation().options);
        package.put("xl/workbook.xml", book.into_bytes());
        package.write(path)?;
        Ok(notes)
    }
}

/// What waits until the sheets that were tables are tables again: that gives them new sheets.
pub(crate) struct Later {
    /// The name of each sheet in the file, and its name now.
    names: Vec<(String, String)>,
    sheets: Vec<LaterSheet>,
}

struct LaterSheet {
    name: String,
    charts: Vec<charts::Filed>,
    threads: Vec<crate::comments::FiledThread>,
    locks: SheetLocks,
}

impl Workbook {
    /// Put on the sheets what waited. `tables` pairs the name of each table in the file with
    /// its name now. Returns notes.
    pub(crate) fn finish_xlsx_import(&mut self, later: Later, tables: &[(String, String)]) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        let _all = crate::sheets::HiddenToo::new();
        for s in later.sheets {
            let name = &s.name;
            let now = self.sheets().list();
            let index_of = |name: &str| now.iter().find(|i| i.name.eq_ignore_ascii_case(name)).map(|i| i.index);
            let Some(index) = index_of(name) else { continue };
            let mut charts: Vec<crate::SheetChart> = Vec::new();
            for f in s.charts {
                let mut c = f.chart;
                if let Some(to) = f.to {
                    let layout = self.sheets().layout(index)?;
                    (c.width, c.height) = charts::size_to(&layout, &c, to);
                }
                let at = format!("{name}: the chart at {}{}", column_name(c.column), c.row + 1);
                if let Some(other) = &f.cells {
                    let other = later.names.iter().find(|(n, _)| n.eq_ignore_ascii_case(other)).map_or(other, |(_, n)| n);
                    let Some(i) = index_of(other) else { notes.push(format!("{at} was left out: it reads the sheet {other:?}, which was not imported")); continue };
                    c.data_sheet = if i == index { None } else { Some(self.sheets().sheet_id(i)?) };
                }
                if let Some(source) = &mut c.source {
                    let Some((_, made)) = tables.iter().find(|(t, _)| *t == source.table) else { notes.push(format!("{at} was left out: it draws the table {:?}, which is not in the file", source.table)); continue };
                    source.table = made.clone();
                }
                c.chart = crate::comments::new_id(&self.conn)?;
                // Each is tried with those before it: one that is refused costs no other.
                charts.push(c);
                if let Err(e) = self.set_sheet_charts(index, charts.clone()) {
                    charts.pop();
                    notes.push(format!("{at} was left out ({e:#})"));
                }
            }
            if !s.threads.is_empty() {
                self.add_filed_threads(index, &s.threads)?;
            }
            // Last: a locked sheet takes nothing more.
            if s.locks.sheet {
                notes.push(match self.set_sheet_locks(index, s.locks) {
                    Ok(()) => format!("{name}: the sheet was protected in the file and is locked here; an owner can unlock it."),
                    Err(e) => format!("{name}: the sheet's protection was not kept ({e:#})"),
                });
            }
        }
        Ok(notes)
    }

    /// Read from an imported file what the sheet engine leaves out. `made` pairs each sheet's
    /// name in the file with where it is now. Returns notes, and what
    /// [`Workbook::finish_xlsx_import`] adds.
    pub(crate) fn read_xlsx_parts(&mut self, path: &std::path::Path, made: &[(String, u32)]) -> Result<(Vec<String>, Later)> {
        let package = Package::open(path)?;
        let fills = fills(package.get("xl/styles.xml"));
        let mut notes = Vec::new();
        let _all = crate::sheets::HiddenToo::new();
        let book = crate::xlsxpage::workbook(package.get("xl/workbook.xml"));
        let now = self.sheets().list();
        let names = made.iter().filter_map(|(n, i)| Some((n.clone(), now.iter().find(|s| s.index == *i)?.name.clone()))).collect::<Vec<_>>();
        let mut later = Later { names, sheets: Vec::new() };
        let people = threads::people(&package);
        let mut seen = 0;
        // The hidden sheet of an own export is read when something points at it.
        let hidden = package.sheets()?.into_iter().find(|(n, _)| helper::is_helper(n));
        let mut texts: Option<HashMap<(u32, u32), String>> = None;
        let mut text_at = |row: u32, column: u32| {
            let (_, part) = hidden.as_ref()?;
            texts.get_or_insert_with(|| helper::texts(&package, part).unwrap_or_default()).get(&(row, column)).cloned()
        };
        for (at, (name, part)) in package.sheets()?.into_iter().enumerate() {
            let Some((_, index)) = made.iter().find(|(n, _)| *n == name) else { continue };
            if !now.iter().any(|s| s.index == *index) { continue; }
            let Some(xml) = package.get(&part) else { continue };
            let mut parts = match read_sheet(xml, &fills) {
                Ok(p) => p,
                Err(e) => { notes.push(format!("{name}: its rules could not be read ({e:#})")); continue; }
            };
            // The lists' sheets by the ids they have here; one that was left out takes its rule along.
            let mut gone = Vec::new();
            for (at, sheet) in &parts.lists {
                if helper::is_helper(sheet) {
                    let v = &mut parts.rules.validations[*at];
                    if let Some(a) = v.from.take().map(|f| f.area) {
                        v.list = (a.row..a.row + a.rows.min(1_000)).filter_map(|r| text_at(r, a.column)).collect();
                    }
                    if v.list.is_empty() { gone.push(*at); }
                    continue;
                }
                let sheet = if sheet.is_empty() { &name } else { sheet };
                let id = made.iter().find(|(n, _)| n.eq_ignore_ascii_case(sheet)).and_then(|(_, i)| self.sheets().sheet_id(*i).ok());
                match (id, parts.rules.validations[*at].from.as_mut()) {
                    (Some(id), Some(from)) => from.sheet_id = id,
                    _ => gone.push(*at),
                }
            }
            for at in gone.iter().rev() {
                parts.rules.validations.remove(*at);
            }
            if parts.rules != SheetRules::default() {
                if let Err(e) = self.set_sheet_rules(*index, parts.rules) {
                    notes.push(format!("{name}: its rules were not kept ({e:#})"));
                }
            }
            for s in std::mem::take(&mut parts.scenarios) {
                let called = s.name.clone();
                if let Err(e) = self.set_scenario(*index, None, s) {
                    notes.push(format!("{name}: the scenario {called:?} was left out ({e:#})"));
                }
            }
            if !parts.sparklines.is_empty() {
                let everywhere = CellArea { row: 0, column: 0, rows: MAX_ROWS, columns: MAX_COLUMNS };
                let all = parts.sparklines.len();
                let own: Vec<Sparkline> = std::mem::take(&mut parts.sparklines).into_iter().filter(|(s, _)| s.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(&name))).map(|(_, l)| l).collect();
                if own.len() < all {
                    notes.push(format!("{name}: {} sparklines draw numbers of another sheet and were left out", all - own.len()));
                }
                self.put_sparklines(*index, &everywhere, own)?;
            }
            for (bytes, place) in read_images(&package, &part) {
                if let Err(e) = self.add_image(*index, &bytes, place) {
                    notes.push(format!("{name}: a picture was left out ({e:#})"));
                }
            }
            let (drawn, others) = shapes::read(&package, &part);
            if !drawn.is_empty() {
                if let Err(e) = self.edit_shapes(*index, crate::ShapeEdit { put: drawn, ..Default::default() }) {
                    notes.push(format!("{name}: its shapes were left out ({e:#})"));
                }
            }
            if others > 0 {
                notes.push(format!("{name}: {} of a kind that is not drawn here, or in a group, {} left out", crate::words::counted(others as u64, "shape"), crate::words::either(others as u64, "was", "were")));
            }
            let (threads, more) = threads::read(&package, &part, &people);
            if more { notes.push(format!("{name}: the sheet has more comments than are kept; the first ones were imported")); }
            let (charts, looked) = charts::read(&package, &part, &name, &mut text_at, &mut notes);
            seen += looked;
            // The old comment beside a thread says the same.
            parts.notes = read_notes(&package, &part).into_iter().filter(|n| !threads.iter().any(|t| (t.row, t.column) == (n.row, n.column))).collect();
            if !parts.notes.is_empty() {
                self.set_cell_notes(*index, std::mem::take(&mut parts.notes))?;
            }
            if parts.outline != SheetOutline::default() {
                self.set_sheet_outline(*index, &parts.outline)?;
            }
            if parts.shows != crate::SheetShows::default() {
                self.set_sheet_shows(*index, Some(parts.shows.gridlines), Some(parts.shows.headings))?;
            }
            let (mut page, mut lost) = std::mem::take(&mut parts.page);
            crate::xlsxpage::read_names(book.as_ref(), at, &mut page, &mut lost);
            if page != crate::PageSetup::default() {
                if let Err(e) = self.set_sheet_page_setup(*index, page) { lost.push(format!("its page setup was not kept ({e:#})")); }
            }
            notes.extend(lost.iter().map(|l| format!("{name}: {l}")));
            if let Some((_, now)) = later.names.iter().find(|(n, _)| *n == name) {
                later.sheets.push(LaterSheet { name: now.clone(), charts, threads, locks: parts.locks });
            }
        }
        let charts = package.parts.iter().filter(|(n, _)| n.starts_with("xl/charts/chart") && n.ends_with(".xml")).count();
        if charts > seen {
            notes.push(format!("{} of the file {} on no sheet that was read and {} left out.", crate::words::counted((charts - seen) as u64, "chart"), crate::words::either((charts - seen) as u64, "stands", "stand"), crate::words::either((charts - seen) as u64, "was", "were")));
        }
        Ok((notes, later))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_read_and_written() {
        let a = area_of("$B$2:C9").unwrap();
        assert_eq!((a.row, a.column, a.rows, a.columns), (1, 1, 8, 2));
        assert_eq!(area_ref(&a), "B2:C9");
        assert_eq!(area_of("A:A").unwrap().rows, MAX_ROWS);
        assert_eq!(area_of("A0"), None);
        assert_eq!(area_of("ABCD1"), None);
        assert_eq!(place_of("'It''s'!$A$1").unwrap().0.as_deref(), Some("It's"));
    }

    #[test]
    fn what_is_not_locked_is_all_the_rest() {
        let a = CellArea { row: 2, column: 1, rows: 3, columns: 2 };
        let cells: u64 = all_but(&[a, CellArea { row: 3, column: 0, rows: 4, columns: 2 }]).iter().map(|a| a.rows as u64 * a.columns as u64).sum();
        // They share two cells.
        assert_eq!(cells, MAX_ROWS as u64 * MAX_COLUMNS as u64 - 6 - 8 + 2);
    }

    #[test]
    fn elements_go_where_the_format_wants_them() {
        let mut x = "<worksheet><sheetData><c/></sheetData><pageMargins/><tableParts/></worksheet>".to_string();
        insert(&mut x, "dataValidations", "<dataValidations/>");
        insert(&mut x, "sheetProtection", "<sheetProtection/>");
        insert(&mut x, "sheetPr", "<sheetPr/>");
        assert_eq!(x, "<worksheet><sheetPr/><sheetData><c/></sheetData><sheetProtection/><dataValidations/><pageMargins/><tableParts/></worksheet>");
    }
}
