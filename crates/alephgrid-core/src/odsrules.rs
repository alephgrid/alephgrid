//! What an `.ods` file says about a sheet beside its cells: groups of lines, frozen panes,
//! borders and colour rules. Colour rules stand in an extension that the format's programs
//! share; what they mean here is in `sheetrules.rs`.

use std::collections::BTreeMap;

use ironcalc::base::types::{BorderItem, BorderStyle, Color};

use crate::sheetrules::{ColorScale, DataBar, ScaleAt, ScalePoint, SheetColorRule};
use crate::sheets::{column_name, is_hex_color, CellArea};
use crate::xlsxparts::{area_of, esc, parse, Node};
use crate::LineGroup;

/// Lines that the groups of one imported sheet hold in all, and how many groups.
const MAX_GROUPED: u32 = 200_000;
const MAX_GROUPS: usize = 500;
const MAX_DEPTH: usize = 7;

// ---------------------------------------------------------------- groups

/// Before each line, how many groups end there, and which begin (folded or not). A group that
/// would cross the end of the one around it is cut there.
pub(crate) fn fences(groups: &[LineGroup]) -> BTreeMap<u32, (usize, Vec<bool>)> {
    let mut sorted: Vec<&LineGroup> = groups.iter().filter(|g| g.count > 0).collect();
    sorted.sort_by_key(|g| (g.start, std::cmp::Reverse(g.count)));
    let mut out: BTreeMap<u32, (usize, Vec<bool>)> = BTreeMap::new();
    let mut open: Vec<u32> = Vec::new();
    for g in sorted {
        while open.last().is_some_and(|end| *end <= g.start) { open.pop(); }
        let end = open.last().map_or(g.start + g.count, |outer| (g.start + g.count).min(*outer));
        out.entry(g.start).or_default().1.push(g.collapsed);
        out.entry(end).or_default().0 += 1;
        open.push(end);
    }
    out
}

/// The tags that stand before a line; `of` is `row` or `column`.
pub(crate) fn fence_xml(fence: &(usize, Vec<bool>), of: &str) -> String {
    let mut out = format!("</table:table-{of}-group>").repeat(fence.0);
    for folded in &fence.1 {
        out += &format!("<table:table-{of}-group{}>", if *folded { r#" table:display="false""# } else { "" });
    }
    out
}

/// The groups of a file that are kept: a file can name more lines than are worth a look.
pub(crate) fn kept_groups(mut groups: Vec<(LineGroup, usize)>) -> Vec<LineGroup> {
    groups.retain(|(g, depth)| *depth < MAX_DEPTH && g.count > 0);
    groups.sort_by_key(|(g, _)| (g.start, std::cmp::Reverse(g.count)));
    let mut total = 0u32;
    groups.into_iter().map(|(g, _)| g).take(MAX_GROUPS).filter(|g| {
        let fits = total.saturating_add(g.count) <= MAX_GROUPED;
        if fits { total += g.count; }
        fits
    }).collect()
}

// ---------------------------------------------------------------- frozen panes

const CONFIG: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" xmlns:ooo="http://openoffice.org/2004/office" office:version="1.3""#;

/// The settings part, with the frozen rows and columns of each sheet.
pub(crate) fn settings_xml(sheets: &[(String, i32, i32)]) -> String {
    let each: String = sheets.iter().filter(|(_, r, c)| *r > 0 || *c > 0).map(|(name, rows, columns)| {
        let item = |name: &str, kind: &str, v: i32| format!(r#"<config:config-item config:name="{name}" config:type="{kind}">{v}</config:config-item>"#);
        let mode = |n: i32| if n > 0 { 2 } else { 0 };
        format!(r#"<config:config-item-map-entry config:name="{}">{}{}{}{}{}{}{}{}{}</config:config-item-map-entry>"#, esc(name),
            item("HorizontalSplitMode", "short", mode(*columns)), item("VerticalSplitMode", "short", mode(*rows)),
            item("HorizontalSplitPosition", "int", *columns), item("VerticalSplitPosition", "int", *rows),
            item("ActiveSplitRange", "short", if *columns > 0 && *rows > 0 { 3 } else if *columns > 0 { 1 } else { 2 }),
            item("PositionLeft", "int", 0), item("PositionRight", "int", *columns), item("PositionTop", "int", 0), item("PositionBottom", "int", *rows))
    }).collect();
    let tables = if each.is_empty() { each } else { format!(r#"<config:config-item-map-named config:name="Tables">{each}</config:config-item-map-named>"#) };
    format!(r#"<office:document-settings {CONFIG}><office:settings><config:config-item-set config:name="ooo:view-settings"><config:config-item-map-indexed config:name="Views"><config:config-item-map-entry><config:config-item config:name="ViewId" config:type="string">view1</config:config-item>{tables}</config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set></office:settings></office:document-settings>"#)
}

/// Sheet, frozen rows and frozen columns, as the settings say them.
pub(crate) fn frozen(settings: &[u8]) -> Vec<(String, i32, i32)> {
    let Ok(tree) = parse(settings, &[]) else { return vec![] };
    let named = tree.find("config-item-map-named");
    named.iter().filter(|n| n.attr("name") == Some("Tables")).flat_map(|n| n.all("config-item-map-entry")).filter_map(|e| {
        let item = |name: &str| e.all("config-item").find(|i| i.attr("name") == Some(name)).and_then(|i| i.words().trim().parse::<i32>().ok()).unwrap_or(0);
        // Mode 1 is a split that moves.
        let at = |way: &str| if item(&format!("{way}SplitMode")) == 2 { item(&format!("{way}SplitPosition")).clamp(0, 1_000) } else { 0 };
        let (rows, columns) = (at("Vertical"), at("Horizontal"));
        (rows > 0 || columns > 0).then(|| (e.attr("name").unwrap_or("").to_string(), rows, columns))
    }).collect()
}

// ---------------------------------------------------------------- borders

/// `0.74pt solid #000000`
pub(crate) fn border_out(b: &BorderItem, color: &str) -> String {
    use BorderStyle::*;
    let (width, line) = match b.style {
        Hair => ("0.06pt", "solid"),
        Thin => ("0.74pt", "solid"),
        Medium => ("1.76pt", "solid"),
        Thick => ("2.49pt", "solid"),
        Double => ("2.6pt", "double"),
        Dotted => ("0.74pt", "dotted"),
        Dashed => ("0.74pt", "dashed"),
        DashDot => ("0.74pt", "dash-dot"),
        DashDotDot => ("0.74pt", "dash-dot-dot"),
        MediumDashed => ("1.76pt", "dashed"),
        MediumDashDot | SlantDashDot => ("1.76pt", "dash-dot"),
        MediumDashDotDot => ("1.76pt", "dash-dot-dot"),
    };
    format!("{width} {line} {color}")
}

pub(crate) fn border_in(text: &str) -> Option<BorderItem> {
    use BorderStyle::*;
    let (mut width, mut style, mut color) = (0.75, "solid", Color::None);
    for word in text.split_whitespace() {
        match word {
            "none" | "hidden" => return None,
            "thin" => width = 0.75,
            "medium" => width = 1.75,
            "thick" => width = 2.5,
            w if w.starts_with('#') => if is_hex_color(w) { color = Color::Rgb(w.to_uppercase()) },
            w if w.starts_with(|c: char| c.is_ascii_digit() || c == '.') => width = super::ods::pixels(w)? * 0.75,
            w => style = w,
        }
    }
    if width <= 0.0 { return None; }
    let heavy = width > 1.25;
    let style = match style {
        "double" | "double-thin" => Double,
        "dotted" => Dotted,
        "dashed" | "fine-dashed" => if heavy { MediumDashed } else { Dashed },
        "dash-dot" => if heavy { MediumDashDot } else { DashDot },
        "dash-dot-dot" => if heavy { MediumDashDotDot } else { DashDotDot },
        _ if width < 0.3 => Hair,
        _ if !heavy => Thin,
        _ if width <= 2.1 => Medium,
        _ => Thick,
    };
    Some(BorderItem { style, color })
}

// ---------------------------------------------------------------- colour rules

/// A rule as the file has it, with the cells it is for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileRule {
    pub areas: Vec<CellArea>,
    pub says: Says,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Says {
    /// The condition, and the style of the cells it is true for.
    When(String, String),
    /// Kind, value and colour of each point.
    Scale(Vec<(String, String, String)>),
    /// The colour of the bar, and kind and value of its ends.
    Bar(String, Vec<(String, String)>),
}

/// `Sheet1.A1:Sheet1.B2 Sheet1.D4`; names with spaces are in quotes.
pub(crate) fn areas_in(text: &str) -> Vec<CellArea> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '\'' => quoted = !quoted,
            ' ' if !quoted => parts.push(String::new()),
            // The name of a sheet says nothing here: a rule is for its own.
            '.' if !quoted => { let p = parts.last_mut().expect("never empty"); let keep = p.rfind(':').map_or(0, |i| i + 1); p.truncate(keep); }
            _ if quoted => {}
            c => parts.last_mut().expect("never empty").push(c),
        }
    }
    parts.iter().filter(|p| !p.is_empty()).filter_map(|p| area_of(p)).take(100).collect()
}

fn areas_out(sheet: &str, a: &CellArea) -> String {
    let name = format!("'{}'", sheet.replace('\'', "''"));
    format!("{name}.{}{}:{name}.{}{}", column_name(a.column), a.row + 1, column_name(a.column + a.columns - 1), a.row + a.rows)
}

fn text_out(t: &str) -> String {
    if t.trim().parse::<f64>().is_ok_and(f64::is_finite) { t.trim().to_string() } else { format!("\"{}\"", t.replace('"', "\"\"")) }
}

fn text_in(t: &str) -> String {
    let t = t.trim();
    t.strip_prefix('"').and_then(|t| t.strip_suffix('"')).map(|t| t.replace("\"\"", "\"")).unwrap_or_else(|| t.to_string())
}

/// The rules of a sheet, and for each the name and the fill of the style it needs. `styles`
/// gathers those of all sheets.
pub(crate) fn rules_out(sheet: &str, rules: &[SheetColorRule], styles: &mut Vec<String>) -> String {
    let each: String = rules.iter().filter_map(|r| {
        let entry = |p: &ScalePoint| {
            let kind = match p.at { ScaleAt::Lowest => "minimum", ScaleAt::Highest => "maximum", ScaleAt::Number => "number", ScaleAt::Percent => "percent", ScaleAt::Percentile => "percentile" };
            format!(r#"<calcext:color-scale-entry calcext:value="{}" calcext:type="{kind}" calcext:color="{}"/>"#, p.value.unwrap_or(0.0), esc(&p.color))
        };
        let inside = if let Some(b) = &r.bar {
            let end = |v: Option<f64>, auto: &str| v.map_or(format!(r#"<calcext:formatting-entry calcext:value="0" calcext:type="{auto}"/>"#), |v| format!(r#"<calcext:formatting-entry calcext:value="{v}" calcext:type="number"/>"#));
            format!(r##"<calcext:data-bar calcext:max-length="100" calcext:positive-color="{}" calcext:axis-color="#000000">{}{}</calcext:data-bar>"##, esc(&r.color), end(b.low, "auto-minimum"), end(b.high, "auto-maximum"))
        } else if let Some(s) = crate::xlsxparts::scale_of(r) {
            format!("<calcext:color-scale>{}</calcext:color-scale>", [Some(&s.low), s.mid.as_ref(), Some(&s.high)].into_iter().flatten().map(entry).collect::<String>())
        } else {
            let first = format!("[.{}{}]", column_name(r.area.column), r.area.row + 1);
            let value = match r.condition.as_str() {
                "greater" => format!(">{}", text_out(&r.value)),
                "less" => format!("<{}", text_out(&r.value)),
                "equal" => format!("={}", text_out(&r.value)),
                "contains" => format!("contains-text(\"{}\")", r.value.replace('"', "\"\"")),
                "empty" => format!("formula-is(LEN(TRIM({first}))=0)"),
                "not_empty" => format!("formula-is(LEN(TRIM({first}))>0)"),
                _ => return None,
            };
            let style = styles.iter().position(|c| *c == r.color).unwrap_or_else(|| { styles.push(r.color.clone()); styles.len() - 1 });
            let base = format!("'{}'.{}{}", sheet.replace('\'', "''"), column_name(r.area.column), r.area.row + 1);
            format!(r#"<calcext:condition calcext:apply-style-name="ColorRule{}" calcext:value="{}" calcext:base-cell-address="{}"/>"#, style + 1, esc(&value), esc(&base))
        };
        Some(format!(r#"<calcext:conditional-format calcext:target-range-address="{}">{inside}</calcext:conditional-format>"#, esc(&areas_out(sheet, &r.area))))
    }).collect();
    if each.is_empty() { each } else { format!("<calcext:conditional-formats>{each}</calcext:conditional-formats>") }
}

/// The styles those rules name.
pub(crate) fn styles_out(styles: &[String]) -> String {
    styles.iter().enumerate().map(|(i, c)| format!(r#"<style:style style:name="ColorRule{}" style:family="table-cell" style:parent-style-name="Default"><style:table-cell-properties fo:background-color="{}"/></style:style>"#, i + 1, esc(c))).collect()
}

/// Rules of a file as they are here, and how many have no equal. `fill` gives the fill of a style.
pub(crate) fn rules_in(rules: Vec<FileRule>, fill: impl Fn(&str) -> Option<String>) -> (Vec<SheetColorRule>, usize) {
    let (mut out, mut left) = (Vec::new(), 0);
    for r in rules {
        let made = one_in(&r.says, &fill);
        left += made.is_none() as usize;
        if let Some(rule) = made { out.extend(r.areas.into_iter().map(|area| SheetColorRule { area, ..rule.clone() })); }
    }
    left += out.len().saturating_sub(100);
    out.truncate(100);
    (out, left)
}

fn one_in(says: &Says, fill: &impl Fn(&str) -> Option<String>) -> Option<SheetColorRule> {
    let hex = |c: &str| is_hex_color(c).then(|| c.to_uppercase());
    let number = |v: &str| v.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    let mut rule = SheetColorRule { area: CellArea { row: 0, column: 0, rows: 1, columns: 1 }, condition: String::new(), value: String::new(), color: String::new(), scale: None, bar: None };
    match says {
        Says::When(value, style) => {
            rule.color = fill(style)?;
            let v = value.trim();
            let flat: String = v.chars().filter(|c| !c.is_whitespace()).collect();
            let (condition, text) = if let Some(t) = v.strip_prefix("contains-text(").and_then(|t| t.strip_suffix(')')) { ("contains", text_in(t)) }
                else if flat.starts_with("formula-is(LEN(TRIM(") && flat.ends_with("))=0)") { ("empty", String::new()) }
                else if flat.starts_with("formula-is(LEN(TRIM(") && flat.ends_with("))>0)") { ("not_empty", String::new()) }
                else {
                    let (condition, rest) = match v.split_at_checked(1)? { (">", r) => ("greater", r), ("<", r) => ("less", r), ("=", r) => ("equal", r), _ => return None };
                    // Not "at least", not "other than", and no formula.
                    let rest = rest.trim();
                    if !(number(rest).is_some() || rest.len() > 1 && rest.starts_with('"') && rest.ends_with('"')) { return None; }
                    (condition, text_in(rest))
                };
            (rule.condition, rule.value) = (condition.into(), text);
        }
        Says::Scale(points) => {
            let point = |(kind, value, color): &(String, String, String)| {
                let at = match kind.as_str() { "minimum" | "auto-minimum" => ScaleAt::Lowest, "maximum" | "auto-maximum" => ScaleAt::Highest, "number" => ScaleAt::Number, "percent" => ScaleAt::Percent, "percentile" => ScaleAt::Percentile, _ => return None };
                Some(ScalePoint { at, value: if matches!(at, ScaleAt::Lowest | ScaleAt::Highest) { None } else { Some(number(value)?) }, color: hex(color)? })
            };
            let points: Vec<ScalePoint> = points.iter().map(point).collect::<Option<_>>()?;
            let scale = match points.as_slice() {
                [low, high] => ColorScale { low: low.clone(), mid: None, high: high.clone() },
                [low, mid, high] => ColorScale { low: low.clone(), mid: Some(mid.clone()), high: high.clone() },
                _ => return None,
            };
            (rule.condition, rule.color, rule.scale) = ("scale".into(), scale.high.color.clone(), Some(scale));
        }
        Says::Bar(color, ends) => {
            let end = |i: usize| ends.get(i).filter(|(kind, _)| kind == "number").and_then(|(_, v)| number(v));
            (rule.condition, rule.color, rule.bar) = ("bar".into(), hex(color)?, Some(DataBar { low: end(0), high: end(1) }));
        }
    }
    Some(rule)
}

/// The fill of a style of the file.
pub(crate) fn fill_of(style: &Node) -> Option<String> {
    style.child("table-cell-properties")?.attr("background-color").filter(|c| is_hex_color(c)).map(str::to_uppercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_are_written_inside_one_another() {
        let g = |start, count, collapsed| LineGroup { start, count, collapsed };
        let f = fences(&[g(1, 5, false), g(2, 2, true), g(4, 9, false)]);
        let all: String = f.values().map(|f| fence_xml(f, "row")).collect();
        assert_eq!(all.matches("<table:table-row-group").count(), 3);
        assert_eq!(all.matches("</table:table-row-group>").count(), 3);
        // The third is cut where the first one ends.
        assert_eq!(f.keys().copied().collect::<Vec<_>>(), [1, 2, 4, 6]);
        assert_eq!(f[&6].0, 2);
    }

    #[test]
    fn borders_go_both_ways() {
        use BorderStyle::*;
        for style in [Hair, Thin, Medium, Thick, Double, Dotted, Dashed, DashDot, DashDotDot, MediumDashed, MediumDashDot, MediumDashDotDot] {
            let b = BorderItem { style, color: Color::Rgb("#FF0000".into()) };
            assert_eq!(border_in(&border_out(&b, "#FF0000")), Some(b));
        }
        assert_eq!(border_in("none"), None);
        assert_eq!(border_in("0.05cm solid #000000").map(|b| b.style), Some(Medium));
    }

    #[test]
    fn places_of_rules_are_read() {
        let a = areas_in("'My Sheet.1'.A1:'My Sheet.1'.B2 S.D4");
        assert_eq!(a, [CellArea { row: 0, column: 0, rows: 2, columns: 2 }, CellArea { row: 3, column: 3, rows: 1, columns: 1 }]);
    }

    #[test]
    fn conditions_without_an_equal_are_left_out() {
        let says = |v: &str| one_in(&Says::When(v.into(), "x".into()), &|_| Some("#FF0000".into())).map(|r| (r.condition, r.value));
        assert_eq!(says(">5"), Some(("greater".into(), "5".into())));
        assert_eq!(says("=\"a \"\"b\"\"\""), Some(("equal".into(), "a \"b\"".into())));
        for odd in [">=5", "!=5", ">[.A1]", "between(1,2)", "", "duplicate"] { assert_eq!(says(odd), None, "{odd}"); }
    }
}
