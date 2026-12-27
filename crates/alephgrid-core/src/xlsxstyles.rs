//! The formats of an `.xlsx` file that its reader and writer leave out: line styles by their
//! right names, double underlines, raised and lowered text, indent, rotation, shrink to fit, and
//! named styles. Also what a sheet shows around its cells.
//!
//! The writer keeps fonts, borders and formats in the order the sheet engine has them, and puts
//! what is packed into a font's family class (`area_format.rs` of the engine) into the file as
//! that number. Here it is taken apart again.

use ironcalc::base::types::{BorderStyle, Font, Styles, Workbook};
use ironcalc::base::{Script, STACKED};

use crate::sheets::is_font_name;
use crate::xlsxparts::{parse, part_of, Node};
use crate::SheetShows;

/// The longest number format, in characters. Real ones are far shorter; each number that is shown
/// reads its format again. A longer one in a file is left out, and the import says so.
pub(crate) const MAX_FORMAT: usize = 1_000;

const LINES: [(&str, BorderStyle); 13] = [
    ("thin", BorderStyle::Thin), ("medium", BorderStyle::Medium), ("thick", BorderStyle::Thick), ("double", BorderStyle::Double),
    ("dotted", BorderStyle::Dotted), ("dashed", BorderStyle::Dashed), ("hair", BorderStyle::Hair), ("dashDot", BorderStyle::DashDot),
    ("dashDotDot", BorderStyle::DashDotDot), ("slantDashDot", BorderStyle::SlantDashDot), ("mediumDashed", BorderStyle::MediumDashed),
    ("mediumDashDot", BorderStyle::MediumDashDot), ("mediumDashDotDot", BorderStyle::MediumDashDotDot),
];

/// Numbers the format gives to the styles every program knows.
const STYLES: [(&str, u32); 13] = [
    ("Normal", 0), ("Currency", 4), ("Percent", 5), ("Note", 10), ("Heading 1", 16), ("Heading 2", 17), ("Heading 3", 18),
    ("Input", 20), ("Calculation", 22), ("Total", 25), ("Good", 26), ("Bad", 27), ("Neutral", 28),
];

// ------------------------------------------------------------------ reading

/// The lists of styles the reader counts on, with what each holds at least.
const LISTS: [(&str, &str); 6] = [
    ("fonts", r#"<font><sz val="11"/><name val="Calibri"/><family val="2"/></font>"#),
    ("fills", r#"<fill><patternFill patternType="none"/></fill>"#),
    ("borders", "<border><left/><right/><top/><bottom/><diagonal/></border>"),
    ("cellStyleXfs", r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>"#),
    ("cellXfs", r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#),
    ("cellStyles", r#"<cellStyle name="Normal" xfId="0" builtinId="0"/>"#),
];

/// The styles part of a file (`None`: it has no such part) with the lists it left out: the
/// format lets a file leave out each of them, and the part. `None` when nothing is missing,
/// or when the part cannot be read, which the reader then says.
pub(crate) fn complete(xml: Option<&[u8]>) -> Option<String> {
    let own = |lists: &str| format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{lists}</styleSheet>"#);
    let list = |(name, item): &(&str, &str)| format!(r#"<{name} count="1">{item}</{name}>"#);
    let Some(xml) = xml else { return Some(own(&LISTS.iter().map(list).collect::<String>())) };
    let tree = parse(xml, &[]).ok()?;
    let missing: String = LISTS.iter().filter(|(name, _)| tree.child(name).is_none()).map(list).collect();
    if missing.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(xml).into_owned();
    // Before the end of the part. Its elements may be written with a prefix.
    let Some(end) = text.rfind("</").filter(|_| !tree.children.is_empty()) else { return Some(own(&missing)) };
    let prefix = text[end + 2..].split_once(':').map(|(p, _)| p.trim().to_string()).filter(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')));
    let missing = match prefix {
        Some(p) => missing.replace("</", "\u{1}").replace('<', &format!("<{p}:")).replace('\u{1}', &format!("</{p}:")),
        None => missing,
    };
    Some(format!("{}{missing}{}", &text[..end], &text[end..]))
}

/// Point nothing at a style that is not there: the engine takes each of these numbers for a
/// place in a list. What does so gets the plain style.
pub(crate) fn mend(book: &mut Workbook) -> usize {
    let s = &mut book.styles;
    if s.fonts.is_empty() { s.fonts.push(Default::default()); }
    if s.fills.is_empty() { s.fills.push(Default::default()); }
    if s.borders.is_empty() { s.borders.push(Default::default()); }
    if s.cell_style_xfs.is_empty() { s.cell_style_xfs.push(Default::default()); }
    if s.cell_xfs.is_empty() { s.cell_xfs.push(Default::default()); }
    let (fonts, fills, borders, named, plain) = (s.fonts.len(), s.fills.len(), s.borders.len(), s.cell_style_xfs.len(), s.cell_xfs.len());
    let fit = |id: &mut i32, len: usize| if !usize::try_from(*id).is_ok_and(|i| i < len) { *id = 0 };
    for x in &mut s.cell_style_xfs {
        fit(&mut x.font_id, fonts);
        fit(&mut x.fill_id, fills);
        fit(&mut x.border_id, borders);
    }
    for x in &mut s.cell_xfs {
        fit(&mut x.font_id, fonts);
        fit(&mut x.fill_id, fills);
        fit(&mut x.border_id, borders);
        fit(&mut x.xf_id, named);
    }
    let mut left_out = 0;
    for f in s.num_fmts.iter_mut().filter(|f| f.format_code.chars().count() > MAX_FORMAT) {
        f.format_code = "general".into();
        left_out += 1;
    }
    s.cell_styles.iter_mut().for_each(|c| fit(&mut c.xf_id, named));
    for sheet in &mut book.worksheets {
        sheet.rows.iter_mut().for_each(|r| fit(&mut r.s, plain));
        sheet.cols.iter_mut().filter_map(|c| c.style.as_mut()).for_each(|s| fit(s, plain));
        let lost: Vec<_> = sheet.sheet_data.cells().filter(|(_, _, c)| !usize::try_from(c.get_style()).is_ok_and(|i| i < plain)).map(|(row, column, _)| (row, column)).collect();
        for (row, column) in lost {
            // The place exists: the cell was read from it.
            let _ = sheet.set_cell_style(row, column, 0);
        }
    }
    left_out
}

/// Add to the styles read from a file what the reader left out.
pub(crate) fn read(file: &[u8], styles: &mut Styles) {
    let Some(tree) = part_of(file, "xl/styles.xml").and_then(|xml| parse(&xml, &["dxfs"]).ok()) else { return };
    let list = |name: &str| tree.child(name).map(|n| n.children.as_slice()).unwrap_or_default();
    // By position: a list of another length than the reader made is left as it is.
    if list("fonts").len() == styles.fonts.len() {
        for (n, font) in list("fonts").iter().zip(&mut styles.fonts) { read_font(n, font); }
    } else {
        styles.fonts.iter_mut().for_each(|f| f.family = f.family.clamp(0, 14));
    }
    if list("borders").len() == styles.borders.len() {
        for (n, border) in list("borders").iter().zip(&mut styles.borders) {
            for (name, line) in [("left", &mut border.left), ("right", &mut border.right), ("top", &mut border.top), ("bottom", &mut border.bottom), ("diagonal", &mut border.diagonal)] {
                let style = n.child(name).and_then(|l| l.attr("style"));
                if style == Some("none") { *line = None; }
                if let (Some(line), Some((_, style))) = (line, style.and_then(|s| LINES.iter().find(|(name, _)| name.eq_ignore_ascii_case(s)))) {
                    line.style = style.clone();
                }
            }
        }
    }
    // A file may hold tens of thousands of formats: each kind of turned font is made once and
    // found again here, never by a search through all fonts.
    let mut made = std::collections::HashMap::new();
    if list("cellXfs").len() == styles.cell_xfs.len() {
        for (i, n) in list("cellXfs").iter().enumerate() {
            styles.cell_xfs[i].font_id = turned(&mut styles.fonts, &mut made, styles.cell_xfs[i].font_id, n);
        }
    }
    if list("cellStyleXfs").len() == styles.cell_style_xfs.len() {
        for (i, n) in list("cellStyleXfs").iter().enumerate() {
            styles.cell_style_xfs[i].font_id = turned(&mut styles.fonts, &mut made, styles.cell_style_xfs[i].font_id, n);
        }
    }
}

fn read_font(n: &Node, font: &mut Font) {
    // `<b val="0"/>` says that it is not bold.
    let off = |name: &str| n.child(name).is_some_and(|c| matches!(c.attr("val"), Some("0" | "false" | "none")));
    font.b &= !off("b");
    font.i &= !off("i");
    font.strike &= !off("strike");
    font.u &= !off("u");
    if !is_font_name(&font.name) { font.name = Font::default().name; }
    font.family = font.family.clamp(0, 14);
    let mut more = font.more();
    more.double_underline = font.u && n.child("u").and_then(|u| u.attr("val")).is_some_and(|v| v.starts_with("double"));
    more.script = match n.child("vertAlign").and_then(|v| v.attr("val")) {
        Some("superscript") => Script::Super,
        Some("subscript") => Script::Sub,
        _ => Script::None,
    };
    font.set_more(more);
}

/// The font at `id` with the alignment that the format `n` adds; made when there is none yet.
fn turned(fonts: &mut Vec<Font>, made: &mut std::collections::HashMap<(i32, u8, u8, bool), i32>, id: i32, n: &Node) -> i32 {
    let Some(a) = n.child("alignment") else { return id };
    let number = |name: &str| a.attr(name).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let (indent, rotation, shrink) = (number("indent").min(15) as u8, number("textRotation"), a.on("shrinkToFit") == Some(true));
    let rotation = match rotation { 255 => STACKED, r @ 0..=180 => r as u8, _ => 0 };
    let Some(font) = usize::try_from(id).ok().and_then(|i| fonts.get(i)) else { return id };
    if indent == 0 && rotation == 0 && !shrink { return id; }
    if let Some(&known) = made.get(&(id, indent, rotation, shrink)) { return known; }
    let mut font = font.clone();
    let mut more = font.more();
    (more.indent, more.rotation, more.shrink) = (indent, rotation, shrink);
    font.set_more(more);
    // A file this program wrote has the turn in the font already.
    if usize::try_from(id).ok().and_then(|i| fonts.get(i)) == Some(&font) { return id; }
    fonts.push(font);
    let new = (fonts.len() - 1) as i32;
    made.insert((id, indent, rotation, shrink), new);
    new
}

pub(crate) fn read_shows(sheet: &Node) -> SheetShows {
    let view = sheet.child("sheetViews").and_then(|v| v.child("sheetView"));
    let on = |name: &str| view.and_then(|v| v.on(name)).unwrap_or(true);
    SheetShows { gridlines: on("showGridLines"), headings: on("showRowColHeaders") }
}

// ------------------------------------------------------------------ writing

/// The sheet engine writes the gridlines; the headings are added.
pub(crate) fn write_shows(xml: &mut String, shows: &SheetShows) {
    if !shows.headings {
        *xml = xml.replacen("<sheetView ", "<sheetView showRowColHeaders=\"0\" ", 1);
    }
}

/// The value of an attribute in the opening tag of `element`.
fn attr<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let head = &element[..element.find('>')?];
    let from = head.find(&format!(" {name}=\""))? + name.len() + 3;
    head[from..].split('"').next()
}

/// Change each `item` of `list` in the styles part, which the writer made: no prefixes, no
/// comments, items not nested.
fn each(xml: &str, list: &str, item: &str, mut change: impl FnMut(usize, &str) -> String) -> String {
    let Some(start) = xml.find(&format!("<{list} ")).and_then(|s| Some(s + xml[s..].find('>')? + 1)) else { return xml.to_string() };
    let Some(end) = xml[start..].find(&format!("</{list}>")).map(|e| start + e) else { return xml.to_string() };
    let mut out = xml[..start].to_string();
    let mut rest = &xml[start..end];
    let (open, close) = (format!("<{item}"), format!("</{item}>"));
    let mut i = 0;
    while let Some(at) = rest.find(&open) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(head) = rest.find('>') else { break };
        let size = if rest[..head].ends_with('/') { head + 1 } else { rest.find(&close).map_or(rest.len(), |c| c + close.len()) };
        out.push_str(&change(i, &rest[..size]));
        rest = &rest[size..];
        i += 1;
    }
    out.push_str(rest);
    out.push_str(&xml[end..]);
    out
}

/// The format keeps the ids below 164 for formats of its own, and gives a meaning to some of them
/// only. The sheet engine numbers a workbook's formats from 50: those get an id of their own.
fn own_format_ids(xml: &str) -> String {
    let mut used: Vec<u32> = Vec::new();
    each(xml, "numFmts", "numFmt", |_, f| { used.extend(attr(f, "numFmtId").and_then(|i| i.parse::<u32>().ok())); String::new() });
    let free = used.iter().copied().max().unwrap_or(0).max(163) + 1;
    let mut out = xml.to_string();
    for (next, id) in (free..).zip(used.into_iter().filter(|id| matches!(id, 23..=36 | 50..=163))) {
        out = out.replace(&format!(" numFmtId=\"{id}\""), &format!(" numFmtId=\"{next}\""));
    }
    out
}

/// The styles part as it should have been written.
pub(crate) fn write(xml: &str, borders: &[[Option<BorderStyle>; 5]]) -> String {
    let mut fonts: Vec<Font> = Vec::new();
    let xml = each(&own_format_ids(xml), "fonts", "font", |_, f| {
        let family = f.find("<family val=\"").and_then(|at| f[at + 13..].split('"').next()).unwrap_or("2");
        let font = Font { family: family.parse().unwrap_or(2), ..Default::default() };
        let more = font.more();
        let mut out = f.replace(&format!("<family val=\"{family}\"/>"), &format!("<family val=\"{}\"/>", font.family_class().clamp(0, 14)));
        if more.double_underline { out = out.replace("<u/>", "<u val=\"double\"/>"); }
        let script = match more.script { Script::None => "", Script::Super => "superscript", Script::Sub => "subscript" };
        if !script.is_empty() { out = out.replace("</font>", &format!("<vertAlign val=\"{script}\"/></font>")); }
        // The format has no scheme of that name.
        out = out.replace("<scheme val=\"none\"/>", "");
        fonts.push(font);
        out
    });
    let xml = each(&xml, "borders", "border", |i, b| {
        let mut out = b.to_string();
        for (name, style) in ["left", "right", "top", "bottom", "diagonal"].into_iter().zip(borders.get(i).into_iter().flatten()) {
            let Some((right, _)) = LINES.iter().find(|(_, s)| Some(s) == style.as_ref()) else { continue };
            let from = format!("<{name} style=\"");
            if let Some(at) = out.find(&from).map(|a| a + from.len()) {
                let size = out[at..].find('"').unwrap_or(0);
                out.replace_range(at..at + size, right);
            }
        }
        out
    });
    let align = |xf: &str| {
        let more = attr(xf, "fontId").and_then(|i| i.parse::<usize>().ok()).and_then(|i| fonts.get(i)).map(Font::more).unwrap_or_default();
        let mut add = String::new();
        if more.indent > 0 { add += &format!(" indent=\"{}\"", more.indent); }
        if more.rotation > 0 { add += &format!(" textRotation=\"{}\"", more.rotation); }
        if more.shrink { add += " shrinkToFit=\"1\""; }
        if add.is_empty() { return xf.to_string(); }
        let xf = if xf.contains(" applyAlignment=") { xf.to_string() } else { xf.replacen("<xf ", "<xf applyAlignment=\"1\" ", 1) };
        if xf.contains("<alignment") {
            xf.replacen("<alignment", &format!("<alignment{add}"), 1)
        } else {
            format!("{}><alignment{add}/></xf>", xf.trim_end_matches("/>").trim_end())
        }
    };
    let xml = each(&xml, "cellStyleXfs", "xf", |_, xf| align(xf));
    let xml = each(&xml, "cellXfs", "xf", |_, xf| align(xf));
    each(&xml, "cellStyles", "cellStyle", |_, s| {
        let (Some(name), Some(id), Some(xf)) = (attr(s, "name"), attr(s, "builtinId"), attr(s, "xfId")) else { return s.to_string() };
        if id != "0" { return s.to_string(); }
        match STYLES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some((name, 0)) => format!("<cellStyle xfId=\"{xf}\" name=\"{name}\" builtinId=\"0\"/>"),
            Some((name, id)) => format!("<cellStyle xfId=\"{xf}\" name=\"{name}\" builtinId=\"{id}\" customBuiltin=\"1\"/>"),
            // A number would make it one of the format's own.
            None => format!("<cellStyle xfId=\"{xf}\" name=\"{name}\"/>"),
        }
    })
}
