//! Shapes and text boxes in an `.xlsx` file: drawing shapes at one cell, beside the pictures and
//! charts of the same sheet. Icons have no equal in the file, and groups are written apart.

use super::{esc, insert, parse, Node, Package, EMU, REL};
use crate::shapes::{ShapeAlign, ShapeKind, SheetShape};

/// The first number shapes get in a drawing; pictures and charts count from 2.
const FIRST_ID: usize = 5_000;
/// Most shapes read from one sheet of a file.
const MAX_READ: usize = 500;

fn preset(kind: ShapeKind) -> Option<&'static str> {
    Some(match kind {
        ShapeKind::Rectangle | ShapeKind::Text => "rect",
        ShapeKind::Rounded => "roundRect",
        ShapeKind::Ellipse => "ellipse",
        ShapeKind::Line => "line",
        ShapeKind::Arrow => "straightConnector1",
        ShapeKind::Callout => "wedgeRectCallout",
        ShapeKind::Icon => return None,
    })
}

fn solid(color: Option<&str>) -> String {
    match color {
        Some(c) => format!(r#"<a:solidFill><a:srgbClr val="{}"/></a:solidFill>"#, c.trim_start_matches('#').to_uppercase()),
        None => "<a:noFill/>".into(),
    }
}

/// Dark or light text, whichever reads on a fill.
fn text_on(fill: Option<&str>) -> &'static str {
    let part = |c: &str, i: usize| u32::from_str_radix(c.get(i..i + 2).unwrap_or("FF"), 16).unwrap_or(255);
    match fill {
        Some(c) if part(c, 1) * 299 + part(c, 3) * 587 + part(c, 5) * 114 < 140_000 => "#FFFFFF",
        _ => "#1A1D1B",
    }
}

fn anchor(s: &SheetShape, id: usize) -> Option<String> {
    let prst = preset(s.kind)?;
    let line = matches!(s.kind, ShapeKind::Line | ShapeKind::Arrow);
    let (w, h) = (s.width as u64 * EMU, s.height as u64 * EMU);
    let turn = if s.turn == 0.0 { String::new() } else { format!(r#" rot="{}""#, (s.turn * 60_000.0).round() as i64) };
    let flips = format!("{}{}", if s.flip_x { r#" flipH="1""# } else { "" }, if s.flip_y { r#" flipV="1""# } else { "" });
    let ln = match (&s.outline, s.thick > 0.0) {
        (Some(c), true) => format!(r#"<a:ln w="{}">{}{}</a:ln>"#, (s.thick * EMU as f64).round() as u64, solid(Some(c)), if s.kind == ShapeKind::Arrow { r#"<a:tailEnd type="triangle"/>"# } else { "" }),
        _ => "<a:ln><a:noFill/></a:ln>".into(),
    };
    let fill = if line { String::new() } else { solid(s.fill.as_deref()) };
    let look = format!(r#"<xdr:spPr><a:xfrm{turn}{flips}><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="{prst}"><a:avLst/></a:prstGeom>{fill}{ln}</xdr:spPr>"#);
    let name = format!(r#"<xdr:cNvPr id="{id}" name="Shape {}" descr="{}"/>"#, id - FIRST_ID + 1, esc(&s.alt));
    let body = if line {
        format!(r#"<xdr:cxnSp macro=""><xdr:nvCxnSpPr>{name}<xdr:cNvCxnSpPr/></xdr:nvCxnSpPr>{look}</xdr:cxnSp>"#)
    } else {
        let align = match s.align { ShapeAlign::Left => "l", ShapeAlign::Center => "ctr", ShapeAlign::Right => "r" };
        let color = solid(Some(s.text_color.as_deref().unwrap_or_else(|| text_on(s.fill.as_deref()))));
        let size = if s.text_size == 0 { 13 } else { s.text_size };
        let (b, i) = (if s.bold { r#" b="1""# } else { "" }, if s.italic { r#" i="1""# } else { "" });
        let lines: String = s.text.split('\n').map(|t| if t.is_empty() {
            format!(r#"<a:p><a:pPr algn="{align}"/></a:p>"#)
        } else {
            format!(r#"<a:p><a:pPr algn="{align}"/><a:r><a:rPr lang="en-US" sz="{}"{b}{i}>{color}</a:rPr><a:t>{}</a:t></a:r></a:p>"#, size * 75, esc(t))
        }).collect();
        let (is_text, place) = if s.kind == ShapeKind::Text { (r#" txBox="1""#, "t") } else { ("", "ctr") };
        format!(r#"<xdr:sp macro="" textlink=""><xdr:nvSpPr>{name}<xdr:cNvSpPr{is_text}/></xdr:nvSpPr>{look}<xdr:txBody><a:bodyPr wrap="square" anchor="{place}"/><a:lstStyle/>{lines}</xdr:txBody></xdr:sp>"#)
    };
    Some(format!(
        r#"<xdr:oneCellAnchor><xdr:from><xdr:col>{}</xdr:col><xdr:colOff>{}</xdr:colOff><xdr:row>{}</xdr:row><xdr:rowOff>{}</xdr:rowOff></xdr:from><xdr:ext cx="{w}" cy="{h}"/>{body}<xdr:clientData/></xdr:oneCellAnchor>"#,
        s.column, s.dx as u64 * EMU, s.row, s.dy as u64 * EMU))
}

/// Put the shapes of a sheet on top of what its drawing holds, or in a drawing of their own.
pub(super) fn write(package: &mut Package, part: &str, xml: &mut String, shapes: &[SheetShape]) {
    let each: String = shapes.iter().enumerate().filter_map(|(i, s)| anchor(s, FIRST_ID + i)).collect();
    if each.is_empty() {
        return;
    }
    if xml.contains("<drawing ") {
        let held = package.relations(part).into_values().find(|t| t.starts_with("xl/drawings/") && t.ends_with(".xml"));
        let Some((name, mut text)) = held.and_then(|n| Some((n.clone(), String::from_utf8(package.get(&n)?.to_vec()).ok()?))) else { return };
        if let Some(at) = text.rfind("</xdr:wsDr>") {
            text.insert_str(at, &each);
            package.put(&name, text.into_bytes());
        }
        return;
    }
    let drawing = package.free("xl/drawings/drawing", "xml");
    package.put(&drawing, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" {REL}>{each}</xdr:wsDr>"#).into_bytes());
    package.content_type(&drawing, "application/vnd.openxmlformats-officedocument.drawing+xml");
    let id = package.relate(part, "drawing", &drawing);
    insert(xml, "drawing", &format!(r#"<drawing {REL} r:id="{id}"/>"#));
}

/// The colour in a fill; colours of the file's theme are read as the usual ones.
fn color(n: &Node) -> Option<String> {
    let fill = n.child("solidFill")?;
    if let Some(c) = fill.child("srgbClr").and_then(|c| c.attr("val")) {
        return (c.len() == 6 && c.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", c.to_uppercase()));
    }
    let named = fill.child("schemeClr").and_then(|c| c.attr("val")).unwrap_or("");
    Some(match named {
        "bg1" | "lt1" => "#FFFFFF",
        "tx2" | "dk2" => "#44546A",
        "bg2" | "lt2" => "#E7E6E6",
        "accent1" => "#4472C4",
        "accent2" => "#ED7D31",
        "accent3" => "#A5A5A5",
        "accent4" => "#FFC000",
        "accent5" => "#5B9BD5",
        "accent6" => "#70AD47",
        _ => "#000000",
    }.to_string())
}

fn shape_of(anchor: &Node, sp: &Node, n: usize) -> Option<SheetShape> {
    let line = sp.name == "cxnSp";
    let look = sp.child("spPr")?;
    let (geometry, ln) = (look.child("prstGeom")?.attr("prst")?, look.child("ln"));
    let ended = ln.is_some_and(|l| ["headEnd", "tailEnd"].iter().any(|e| l.child(e).and_then(|e| e.attr("type")).is_some_and(|t| t != "none")));
    let kind = match geometry {
        "line" | "straightConnector1" => if ended { ShapeKind::Arrow } else { ShapeKind::Line },
        "rect" if sp.find("cNvSpPr").first().is_some_and(|c| c.on("txBox") == Some(true)) => ShapeKind::Text,
        "rect" => ShapeKind::Rectangle,
        "roundRect" => ShapeKind::Rounded,
        "ellipse" => ShapeKind::Ellipse,
        "wedgeRectCallout" | "wedgeRoundRectCallout" => ShapeKind::Callout,
        _ => return None,
    };
    let from = |name: &str| anchor.child("from").and_then(|f| f.child(name)).and_then(|n| n.words().trim().parse::<i64>().ok());
    let pixels = |v: i64| (v.max(0) as u64 / EMU).min(4_000) as u32;
    let frame = look.child("xfrm");
    let size = frame.and_then(|x| x.child("ext")).or_else(|| anchor.child("ext"));
    let side = |name: &str| size.and_then(|e| e.attr(name)).and_then(|v| v.parse::<i64>().ok()).map_or(120, pixels);
    let flag = |name: &str| frame.and_then(|x| x.on(name)).unwrap_or(false);
    let (mut width, mut height) = (side("cx"), side("cy"));
    if !line {
        (width, height) = (width.max(8), height.max(8));
    } else if width.max(height) < 8 {
        return None;
    }
    // A shape that says nothing about its colours takes them from its style.
    let styled = sp.child("style").is_some();
    let fill = if look.child("noFill").is_some() || line { None } else { color(look).or(styled.then(|| "#4472C4".into())) };
    let outline = match ln {
        Some(l) if l.child("noFill").is_some() => None,
        l => l.and_then(color).or((styled || line).then(|| "#2F528F".into())),
    };
    let thick = ln.and_then(|l| l.attr("w")).and_then(|w| w.parse::<f64>().ok()).map_or(1.0, |w| (w / EMU as f64).clamp(0.25, 20.0));
    let words = sp.child("txBody");
    let text = words.map(|b| b.all("p").map(|p| p.find("t").iter().map(|t| t.words()).collect::<String>()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let run = words.and_then(|b| b.find("rPr").first().copied().cloned());
    let align = words.and_then(|b| b.find("pPr").first().and_then(|p| p.attr("algn").map(str::to_string)));
    let on = |name: &str| run.as_ref().and_then(|r| r.on(name)).unwrap_or(false);
    Some(SheetShape {
        shape: format!("f{}", n + 1), kind,
        row: u32::try_from(from("row")?).ok()?, column: u32::try_from(from("col")?).ok()?,
        dx: from("colOff").map_or(0, pixels), dy: from("rowOff").map_or(0, pixels),
        width, height,
        turn: frame.and_then(|x| x.attr("rot")).and_then(|r| r.parse::<f64>().ok()).map_or(0.0, |r| (r / 60_000.0).rem_euclid(360.0)),
        flip_x: flag("flipH"), flip_y: flag("flipV"),
        thick: if outline.is_some() { thick } else { 0.0 }, fill, outline,
        text: text.trim_end().chars().take(2_000).collect(),
        text_color: run.as_ref().and_then(color),
        text_size: run.as_ref().and_then(|r| r.attr("sz")).and_then(|s| s.parse::<f64>().ok()).map_or(0, |s| (s / 75.0).round().clamp(6.0, 200.0) as u32),
        bold: on("b"), italic: on("i"),
        align: match align.as_deref() { Some("ctr") => ShapeAlign::Center, Some("r") => ShapeAlign::Right, _ => ShapeAlign::Left },
        icon: None, group: None,
        alt: sp.find("cNvPr").first().and_then(|n| n.attr("descr")).unwrap_or("").chars().take(500).collect(),
    })
}

/// The shapes of a sheet that Alephgrid has too, and how many others there are.
pub(super) fn read(package: &Package, part: &str) -> (Vec<SheetShape>, usize) {
    let (mut out, mut others) = (Vec::new(), 0);
    for at in package.relations(part).into_values().filter(|t| t.starts_with("xl/drawings/") && t.ends_with(".xml")) {
        let Some(tree) = package.get(&at).and_then(|b| parse(b, &[]).ok()) else { continue };
        for anchor in tree.children.iter().filter(|a| a.name.ends_with("CellAnchor")) {
            for sp in anchor.children.iter().filter(|c| ["sp", "cxnSp", "grpSp"].contains(&c.name.as_str())) {
                match shape_of(anchor, sp, out.len()).filter(|_| out.len() < MAX_READ) {
                    Some(s) => out.push(s),
                    None => others += 1,
                }
            }
        }
    }
    (out, others)
}
