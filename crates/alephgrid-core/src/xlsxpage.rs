//! Page setup in an `.xlsx` file: the paper, margins, scale, breaks, header and footer of a
//! sheet's part, and the print area and repeated lines, which the format keeps as names.

use crate::pagesetup::{LineRun, PageFit, PageMargins, PageSetup, PageText, Paper, MAX_BREAKS, MAX_PART, SCALES};
use crate::sheets::{column_name, CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::xlsxparts::{esc, insert, parse, place_of, quoted, Node};

const AREA: &str = "_xlnm.Print_Area";
const TITLES: &str = "_xlnm.Print_Titles";
/// Characters a whole header or footer may take in the file.
const MAX_TEXT: usize = 255;

/// The names of a file that belong to its page setup.
pub(crate) fn is_print_name(name: &str) -> bool {
    [AREA, TITLES].iter().any(|n| n.eq_ignore_ascii_case(name))
}

const CODES: [(&str, char); 5] = [("{page}", 'P'), ("{pages}", 'N'), ("{sheet}", 'A'), ("{workbook}", 'F'), ("{date}", 'D')];

fn text_code(t: &PageText) -> String {
    let part = |code: &str, s: &str| {
        if s.is_empty() { return String::new(); }
        let mut s = s.replace('&', "&&");
        for (token, c) in CODES { s = s.replace(token, &format!("&{c}")); }
        format!("&{code}{s}")
    };
    part("L", &t.left) + &part("C", &t.center) + &part("R", &t.right)
}

/// A header or footer of the file; `lost` says what of it has no place here.
fn text_of(code: &str, lost: &mut Vec<&'static str>) -> PageText {
    let mut parts = [String::new(), String::new(), String::new()];
    // Text before any code is in the centre.
    let mut at = 1;
    let mut c = code.chars().peekable();
    while let Some(ch) = c.next() {
        if ch != '&' {
            parts[at].push(if ch.is_control() { ' ' } else { ch });
            continue;
        }
        match c.next().map(|x| x.to_ascii_uppercase()) {
            Some('&') => parts[at].push('&'),
            Some('L') => at = 0,
            Some('C') => at = 1,
            Some('R') => at = 2,
            Some('"') => { while c.next().is_some_and(|x| x != '"') {} lost.push("fonts and sizes"); }
            Some('K') => { for _ in 0..6 { c.next(); } lost.push("colours"); }
            Some('G') => lost.push("a picture"),
            Some('T') => lost.push("the time"),
            Some('Z') => lost.push("the file's folder"),
            Some(d) if d.is_ascii_digit() => { while c.next_if(char::is_ascii_digit).is_some() {} lost.push("fonts and sizes"); }
            Some(x) => match CODES.iter().find(|(_, code)| *code == x) {
                Some((token, _)) => parts[at].push_str(token),
                None => lost.push("fonts and sizes"),
            },
            None => {}
        }
    }
    let [left, center, right] = parts.map(|p| {
        let p = p.trim();
        if p.chars().count() > MAX_PART { lost.push("text past 80 characters"); }
        p.chars().take(MAX_PART).collect::<String>()
    });
    PageText { left, center, right }
}

/// Put a sheet's page setup into its part.
pub(crate) fn write(xml: &mut String, setup: &PageSetup, on: &str, notes: &mut Vec<String>) {
    let default = PageSetup::default();
    if *setup == default {
        return;
    }
    if setup.fit != PageFit::None {
        let fit = r#"<pageSetUpPr fitToPage="1"/>"#;
        let body = xml.find("<sheetData").unwrap_or(xml.len());
        match xml[..body].find("<sheetPr") {
            None => insert(xml, "sheetPr", &format!("<sheetPr>{fit}</sheetPr>")),
            Some(at) => {
                let end = at + xml[at..].find('>').unwrap_or(0);
                if xml[..end].ends_with('/') {
                    let head = xml[at..end - 1].to_string();
                    xml.replace_range(at..=end, &format!("{head}>{fit}</sheetPr>"));
                } else if let Some(close) = xml.find("</sheetPr>") {
                    xml.insert_str(close, fit);
                }
            }
        }
    }
    let flag = |on: bool, name: &str| if on { format!(r#" {name}="1""#) } else { String::new() };
    let options = flag(setup.center_across, "horizontalCentered") + &flag(setup.center_down, "verticalCentered") + &flag(setup.headings, "headings") + &flag(setup.gridlines, "gridLines");
    if !options.is_empty() {
        insert(xml, "printOptions", &format!("<printOptions{options}/>"));
    }
    let m = &setup.margins;
    let inches = |mm: f64| (mm / 25.4 * 10_000.0).round() / 10_000.0;
    insert(xml, "pageMargins", &format!(r#"<pageMargins left="{}" right="{}" top="{}" bottom="{}" header="{}" footer="{}"/>"#,
        inches(m.left), inches(m.right), inches(m.top), inches(m.bottom), inches(m.header), inches(m.footer)));
    let paper = match setup.paper { Paper::A4 => 9, Paper::A3 => 8, Paper::Letter => 1, Paper::Legal => 5 };
    let scale = match setup.fit {
        PageFit::None if setup.percent != 100 => format!(r#" scale="{}""#, setup.percent),
        PageFit::Width => r#" fitToWidth="1" fitToHeight="0""#.into(),
        _ => String::new(),
    };
    let order = if setup.over_then_down { r#" pageOrder="overThenDown""# } else { "" };
    insert(xml, "pageSetup", &format!(r#"<pageSetup paperSize="{paper}"{scale}{order} orientation="{}"/>"#, if setup.landscape { "landscape" } else { "portrait" }));
    let mut text = String::new();
    for (what, element, t) in [("header", "oddHeader", &setup.header), ("footer", "oddFooter", &setup.footer)] {
        let code = text_code(t);
        if code.chars().count() > MAX_TEXT {
            notes.push(format!("{on}: the {what} is longer than the file holds ({MAX_TEXT} characters) and was left out"));
        } else if !code.is_empty() {
            text += &format!("<{element}>{}</{element}>", esc(&code));
        }
    }
    if !text.is_empty() {
        insert(xml, "headerFooter", &format!("<headerFooter>{text}</headerFooter>"));
    }
    for (name, breaks, last) in [("rowBreaks", &setup.row_breaks, MAX_COLUMNS - 1), ("colBreaks", &setup.column_breaks, MAX_ROWS - 1)] {
        if !breaks.is_empty() {
            let each: String = breaks.iter().map(|b| format!(r#"<brk id="{b}" max="{last}" man="1"/>"#)).collect();
            insert(xml, name, &format!(r#"<{name} count="{0}" manualBreakCount="{0}">{each}</{name}>"#, breaks.len()));
        }
    }
}

fn columns_ref(start: u32, count: u32) -> String {
    format!("${}:${}", column_name(start), column_name(start + count - 1))
}

fn rows_ref(start: u32, count: u32) -> String {
    format!("${}:${}", start + 1, start + count)
}

/// The names that hold a sheet's print area and repeated lines; `at` is its place in the file.
pub(crate) fn names(setup: &PageSetup, sheet: &str, at: usize) -> String {
    let on = quoted(sheet);
    let name = |name: &str, value: String| format!(r#"<definedName name="{name}" localSheetId="{at}">{}</definedName>"#, esc(&value));
    let mut out = String::new();
    if let Some(a) = &setup.area {
        let cells = if a.row == 0 && a.rows >= MAX_ROWS { columns_ref(a.column, a.columns) }
            else if a.column == 0 && a.columns >= MAX_COLUMNS { rows_ref(a.row, a.rows) }
            else { format!("${}${}:${}${}", column_name(a.column), a.row + 1, column_name(a.column + a.columns - 1), a.row + a.rows) };
        out += &name(AREA, format!("{on}!{cells}"));
    }
    let titles: Vec<String> = setup.repeat_columns.iter().map(|r| format!("{on}!{}", columns_ref(r.start, r.count)))
        .chain(setup.repeat_rows.iter().map(|r| format!("{on}!{}", rows_ref(r.start, r.count)))).collect();
    if !titles.is_empty() {
        out += &name(TITLES, titles.join(","));
    }
    out
}

/// Put the names into the workbook part, in place of any the file has for printing.
pub(crate) fn write_names(xml: &mut String, new: &str) {
    let mut from = 0;
    while let Some(at) = xml[from..].find("<definedName ").map(|i| i + from) {
        let Some(end) = xml[at..].find("</definedName>").map(|i| at + i + "</definedName>".len()) else { break };
        if [AREA, TITLES].iter().any(|n| xml[at..end].contains(&format!("name=\"{n}\""))) { xml.replace_range(at..end, ""); from = at; } else { from = end; }
    }
    if new.is_empty() {
        return;
    }
    if let Some(at) = xml.find("</definedNames>") {
        xml.insert_str(at, new);
    } else if let Some(at) = xml.find("<definedNames/>") {
        xml.replace_range(at..at + "<definedNames/>".len(), &format!("<definedNames>{new}</definedNames>"));
    } else if let Some(at) = xml.find("</sheets>") {
        xml.insert_str(at + "</sheets>".len(), &format!("<definedNames>{new}</definedNames>"));
    }
}

/// The page setup of a sheet's part, and what of it has no place here.
pub(crate) fn read(tree: &Node) -> (PageSetup, Vec<String>) {
    let mut s = PageSetup::default();
    let mut notes = Vec::new();
    let number = |n: &Node, name: &str| n.attr(name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
    if let Some(o) = tree.child("printOptions") {
        s.gridlines = o.on("gridLines") == Some(true);
        s.headings = o.on("headings") == Some(true);
        s.center_across = o.on("horizontalCentered") == Some(true);
        s.center_down = o.on("verticalCentered") == Some(true);
    }
    if let Some(p) = tree.child("pageSetup") {
        s.landscape = p.attr("orientation") == Some("landscape");
        s.over_then_down = p.attr("pageOrder") == Some("overThenDown");
        s.paper = match p.attr("paperSize") {
            Some("1") => Paper::Letter,
            Some("5") => Paper::Legal,
            Some("8") => Paper::A3,
            None | Some("9") => Paper::A4,
            Some(_) => { notes.push("its paper size is not offered here; it prints on A4".to_string()); Paper::A4 }
        };
        if let Some(n) = number(p, "scale") {
            s.percent = (n as u32).clamp(*SCALES.start(), *SCALES.end());
        }
    }
    if tree.child("sheetPr").and_then(|p| p.child("pageSetUpPr")).and_then(|p| p.on("fitToPage")) == Some(true) {
        let n = |name: &str| tree.child("pageSetup").and_then(|p| number(p, name)).unwrap_or(1.0) as u32;
        let (wide, tall) = (n("fitToWidth"), n("fitToHeight"));
        s.fit = if (wide, tall) == (1, 1) { PageFit::Page } else { PageFit::Width };
        if !matches!((wide, tall), (1, 0 | 1)) {
            notes.push("it was fitted to a number of pages; here it fits the width of one page".to_string());
        }
    }
    if let Some(m) = tree.child("pageMargins") {
        let mm = |name: &str, or: f64| number(m, name).map_or(or, |v| (v * 254.0 + 1e-6).round() / 10.0);
        let d = s.margins;
        s.margins = PageMargins { top: mm("top", d.top), right: mm("right", d.right), bottom: mm("bottom", d.bottom), left: mm("left", d.left), header: mm("header", d.header), footer: mm("footer", d.footer) };
    }
    if let Some(h) = tree.child("headerFooter") {
        let mut lost = Vec::new();
        if let Some(t) = h.child("oddHeader") { s.header = text_of(&t.words(), &mut lost); }
        if let Some(t) = h.child("oddFooter") { s.footer = text_of(&t.words(), &mut lost); }
        if h.on("differentFirst") == Some(true) || h.on("differentOddEven") == Some(true) { lost.push("other text on the first or on even pages"); }
        lost.sort_unstable();
        lost.dedup();
        if !lost.is_empty() {
            notes.push(format!("its header and footer were kept without {}", lost.join(", ")));
        }
    }
    for (name, breaks) in [("rowBreaks", &mut s.row_breaks), ("colBreaks", &mut s.column_breaks)] {
        let all = || tree.child(name).into_iter().flat_map(|b| b.all("brk")).filter(|b| b.on("man") == Some(true)).filter_map(|b| b.attr("id")?.parse::<u32>().ok());
        if all().count() > MAX_BREAKS { notes.push(format!("only its first {MAX_BREAKS} page breaks were kept")); }
        breaks.extend(all().take(MAX_BREAKS));
    }
    (s, notes)
}

/// Text split at commas outside quoted sheet names.
fn split_places(s: &str) -> Vec<&str> {
    let mut quoted = false;
    s.split(|c| { if c == '\'' { quoted = !quoted; } c == ',' && !quoted }).collect()
}

/// Print areas and repeated lines of the workbook part, for the sheet at place `at`.
pub(crate) fn read_names(workbook: Option<&Node>, at: usize, s: &mut PageSetup, notes: &mut Vec<String>) {
    let at = at.to_string();
    for n in workbook.and_then(|w| w.child("definedNames")).into_iter().flat_map(|d| d.all("definedName")).filter(|n| n.attr("localSheetId") == Some(&at)) {
        let name = n.attr("name").unwrap_or("");
        let words = n.words();
        let areas: Vec<CellArea> = split_places(&words).into_iter().filter_map(place_of).map(|(_, a)| a).collect();
        if name.eq_ignore_ascii_case(AREA) {
            s.area = areas.first().copied();
            if areas.len() > 1 { notes.push("it had several print areas; the first one was kept".into()); }
        } else if name.eq_ignore_ascii_case(TITLES) {
            for a in areas {
                if a.columns >= MAX_COLUMNS { s.repeat_rows = Some(LineRun { start: a.row, count: a.rows }); }
                else if a.rows >= MAX_ROWS { s.repeat_columns = Some(LineRun { start: a.column, count: a.columns }); }
            }
        }
    }
}

/// The workbook part as a tree.
pub(crate) fn workbook(xml: Option<&[u8]>) -> Option<Node> {
    parse(xml?, &[]).ok()
}

/// What an export cannot say of a sheet's page setup.
pub(crate) fn left_out(setup: &PageSetup) -> Option<&'static str> {
    [&setup.header, &setup.footer].iter().any(|t| text_code(t).chars().count() > MAX_TEXT)
        .then_some("a header or footer is longer than the file holds (255 characters) and is left out")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_setup_survives_a_sheet_part() {
        let s = PageSetup {
            area: Some(CellArea { row: 1, column: 0, rows: 40, columns: 5 }), paper: Paper::Legal, landscape: true, fit: PageFit::Width, gridlines: true, headings: true,
            repeat_rows: Some(LineRun { start: 0, count: 2 }), repeat_columns: Some(LineRun { start: 0, count: 1 }), center_across: true, over_then_down: true,
            header: PageText { left: "R&D {sheet}".into(), center: String::new(), right: "{date}".into() },
            footer: PageText { center: "{page} of {pages} <{workbook}>".into(), ..Default::default() },
            row_breaks: vec![10, 20], column_breaks: vec![3], ..Default::default()
        };
        let mut xml = "<worksheet><sheetPr codeName=\"x\"/><sheetData/><mergeCells/><drawing/></worksheet>".to_string();
        let mut notes = vec![];
        write(&mut xml, &s, "S", &mut notes);
        let mut book = "<workbook><sheets><sheet name=\"It's, ok\"/></sheets><definedNames><definedName name=\"_xlnm.Print_Area\" localSheetId=\"0\">x</definedName></definedNames></workbook>".to_string();
        write_names(&mut book, &names(&s, "It's, ok", 0));
        assert_eq!(book.matches("Print_Area").count(), 1, "{book}");
        let (mut back, mut lost) = read(&parse(xml.as_bytes(), &[]).unwrap());
        read_names(workbook(Some(book.as_bytes())).as_ref(), 0, &mut back, &mut lost);
        assert_eq!((back, lost, notes), (s, vec![], vec![]), "{xml}");
        assert!(xml.find("<printOptions").unwrap() < xml.find("<pageMargins").unwrap() && xml.find("<colBreaks").unwrap() < xml.find("<drawing").unwrap());
    }

    #[test]
    fn page_setup_of_other_programs_is_read() {
        let xml = r##"<worksheet><sheetPr><pageSetUpPr fitToPage="1"/></sheetPr><pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/><pageSetup paperSize="11" fitToHeight="3"/><headerFooter><oddHeader>&amp;"Arial,Bold"&amp;14Sales &amp;&amp; costs&amp;R&amp;KFF0000&amp;P/&amp;N&amp;G</oddHeader></headerFooter><rowBreaks><brk id="4" man="1"/><brk id="9"/></rowBreaks></worksheet>"##;
        let (s, notes) = read(&parse(xml.as_bytes(), &[]).unwrap());
        assert_eq!(s.margins, PageMargins::default());
        assert_eq!((s.header.center.as_str(), s.header.right.as_str()), ("Sales & costs", "{page}/{pages}"));
        assert_eq!((s.fit, s.paper, s.row_breaks), (PageFit::Width, Paper::A4, vec![4]));
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert_eq!(split_places("'a,b'!$A:$A,'a,b'!$1:$2"), ["'a,b'!$A:$A", "'a,b'!$1:$2"]);
    }
}
