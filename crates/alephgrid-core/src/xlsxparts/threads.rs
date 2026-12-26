//! Comments in an `.xlsx` file. The format has threads in a part of their own, with the people
//! in another; beside each thread stands an old comment with the same words, so that a program
//! that does not know threads shows it as a note. Notes are such old comments alone.

use std::collections::HashMap;

use super::{area_of, column_name, esc, insert, parse, Package, REL};
use crate::comments::{CellComment, FiledThread};
use crate::notes::CellNote;

const PEOPLE: &str = "xl/persons/person.xml";
const THREADS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments";
/// How the old comment of a thread begins, and what its author's name begins with.
const MARK: &str = "[Threaded comment]";
const AUTHOR: &str = "tc=";
/// Most comments read from one sheet of a file.
const MAX_READ: usize = 5_000;

/// The people who wrote comments, one entry each.
#[derive(Default)]
pub(super) struct People(Vec<String>);

impl People {
    fn id(&mut self, name: &str) -> String {
        let at = self.0.iter().position(|p| p == name).unwrap_or_else(|| { self.0.push(name.to_string()); self.0.len() - 1 });
        format!("{{A1EF0000-0000-4000-8000-{:012X}}}", at + 1)
    }

    pub fn write(self, package: &mut Package) {
        if self.0.is_empty() {
            return;
        }
        let each: String = self.0.iter().enumerate().map(|(i, name)| format!(r#"<person displayName="{0}" id="{{A1EF0000-0000-4000-8000-{1:012X}}}" userId="{0}" providerId="None"/>"#, esc(name), i + 1)).collect();
        package.put(PEOPLE, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><personList xmlns="{THREADS}" xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{each}</personList>"#).into_bytes());
        package.content_type(PEOPLE, "application/vnd.ms-excel.person+xml");
        package.relate("xl/workbook.xml", "http://schemas.microsoft.com/office/2017/10/relationships/person", PEOPLE);
    }
}

/// The id of a comment as the format writes ids.
fn guid(id: &str) -> String {
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).take(16).collect::<String>().to_uppercase();
    let hex = format!("{hex:0>16}");
    format!("{{{}-{}-4000-8000-{}{}}}", &hex[..8], &hex[8..12], "0".repeat(8), &hex[12..])
}

/// `2026-12-24T09:30:00.00`
fn time(ms: u64) -> String {
    let (days, ms) = ((ms / 86_400_000) as i64, ms % 86_400_000);
    // The civil date of a count of days (the era algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:02}", ms / 3_600_000, ms / 60_000 % 60, ms / 1_000 % 60, ms % 1_000 / 10)
}

/// Write the comments and the notes of a sheet. The format has one thread for a cell, and no
/// note beside it: what does not fit is joined to the thread, and said in `told`.
#[allow(clippy::too_many_arguments)]
pub(super) fn write(package: &mut Package, part: &str, xml: &mut String, on: &str, notes: &[CellNote], comments: &[CellComment], people: &mut People, told: &mut Vec<String>) {
    if notes.is_empty() && comments.is_empty() || package.relations(part).values().any(|t| t.contains("comments")) {
        return;
    }
    // By cell: the threads there, oldest first, each comment followed by its replies.
    let mut cells: Vec<((u32, u32), Vec<&CellComment>)> = Vec::new();
    let mut joined = 0;
    for root in comments.iter().filter(|c| c.parent.is_none()) {
        let thread = std::iter::once(root).chain(comments.iter().filter(|c| c.parent.as_deref() == Some(root.id.as_str())));
        match cells.iter_mut().find(|(at, _)| *at == (root.row, root.column)) {
            Some((_, all)) => { all.extend(thread); joined += 1; }
            None => cells.push(((root.row, root.column), thread.collect())),
        }
    }
    if joined > 0 {
        told.push(format!("sheet {on}: a cell has one comment thread in the file; {} joined to the first one of the cell", if joined == 1 { "1 further thread was".to_string() } else { format!("{} were", crate::words::counted(joined as u64, "further thread")) }));
    }
    let mut authors = String::from("<author></author>");
    // Cell, author, id and words of each old comment.
    let mut old: Vec<((u32, u32), usize, String, String)> = Vec::new();
    let mut threads = String::new();
    let mut covered = 0;
    for (n, (at, all)) in cells.iter().enumerate() {
        let cell = format!("{}{}", column_name(at.1), at.0 + 1);
        let root = guid(&all[0].id);
        // It is settled when all that was joined is.
        let done = all.iter().filter(|c| c.parent.is_none()).all(|c| c.resolved);
        let mut words = format!("{MARK}{}\n", if done { " Resolved" } else { "" });
        for (i, c) in all.iter().enumerate() {
            let about = if i == 0 { if done { r#" done="1""#.to_string() } else { String::new() } } else { format!(r#" parentId="{root}""#) };
            threads += &format!(r#"<threadedComment ref="{cell}" dT="{}" personId="{}" id="{}"{about}><text>{}</text></threadedComment>"#, time(c.created_ms), people.id(&c.author), guid(&c.id), esc(&c.text));
            words += &format!("\n{}:\n    {}", c.author, c.text);
        }
        if let Some(note) = notes.iter().find(|n| (n.row, n.column) == *at) {
            covered += 1;
            let last = all.last().map_or(0, |c| c.created_ms);
            // No comment has an id of this form: they have sixteen digits before it.
            threads += &format!(r#"<threadedComment ref="{cell}" dT="{}" personId="{}" id="{{A1EF0000-0000-4000-9000-{:012X}}}" parentId="{root}"><text>{}</text></threadedComment>"#, time(last), people.id("Note"), n + 1, esc(&note.text));
            words += &format!("\nNote:\n    {}", note.text);
        }
        authors += &format!("<author>{AUTHOR}{root}</author>");
        old.push((*at, n + 1, root, words));
    }
    if covered > 0 {
        told.push(format!("sheet {on}: a cell has a note or a comment in the file, not both; {} written as the last reply of the cell's comment", if covered == 1 { "1 note was".to_string() } else { format!("{} were", crate::words::counted(covered as u64, "note")) }));
    }
    old.extend(notes.iter().filter(|n| !cells.iter().any(|(at, _)| *at == (n.row, n.column))).map(|n| ((n.row, n.column), 0, String::new(), n.text.clone())));
    old.sort_by_key(|(at, ..)| *at);

    let texts: String = old.iter().map(|((r, c), author, id, words)| {
        let id = if id.is_empty() { String::new() } else { format!(r#" xr:uid="{id}""#) };
        format!(r#"<comment ref="{}{}" authorId="{author}" shapeId="0"{id}><text><r><t xml:space="preserve">{}</t></r></text></comment>"#, column_name(*c), r + 1, esc(words))
    }).collect();
    let file = package.free("xl/comments", "xml");
    package.put(&file, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" mc:Ignorable="xr" xmlns:xr="http://schemas.microsoft.com/office/spreadsheetml/2014/revision"><authors>{authors}</authors><commentList>{texts}</commentList></comments>"#).into_bytes());
    package.content_type(&file, "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml");
    package.relate(part, "comments", &file);
    if !threads.is_empty() {
        let file = package.free("xl/threadedComments/threadedComment", "xml");
        package.put(&file, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><ThreadedComments xmlns="{THREADS}" xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{threads}</ThreadedComments>"#).into_bytes());
        package.content_type(&file, "application/vnd.ms-excel.threadedcomments+xml");
        package.relate(part, "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment", &file);
    }
    // The hidden boxes that notes are shown in.
    let boxes: String = old.iter().enumerate().map(|(i, ((row, column), ..))| format!(
        r##"<v:shape id="_x0000_s{}" type="#_x0000_t202" style="position:absolute;margin-left:60pt;margin-top:2pt;width:160pt;height:70pt;z-index:{};visibility:hidden" fillcolor="#ffffe1" o:insetmode="auto"><v:fill color2="#ffffe1"/><v:path o:connecttype="none"/><v:textbox/><x:ClientData ObjectType="Note"><x:MoveWithCells/><x:SizeWithCells/><x:AutoFill>False</x:AutoFill><x:Row>{row}</x:Row><x:Column>{column}</x:Column></x:ClientData></v:shape>"##,
        1025 + i, i + 1)).collect();
    let drawing = package.free("xl/drawings/vmlDrawing", "vml");
    package.put(&drawing, format!(r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><o:shapelayout v:ext="edit"><o:idmap v:ext="edit" data="1"/></o:shapelayout><v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/><v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>{boxes}</xml>"##).into_bytes());
    package.content_type(".vml", "application/vnd.openxmlformats-officedocument.vmlDrawing");
    let id = package.relate(part, "vmlDrawing", &drawing);
    insert(xml, "legacyDrawing", &format!(r#"<legacyDrawing {REL} r:id="{id}"/>"#));
}

/// The names of the people in the file, by id.
pub(super) fn people(package: &Package) -> HashMap<String, String> {
    package.relations("xl/workbook.xml").into_values().filter(|t| t.contains("persons/")).filter_map(|t| parse(package.get(&t)?, &[]).ok())
        .flat_map(|tree| tree.find("person").into_iter().filter_map(|p| Some((p.attr("id")?.to_uppercase(), p.attr("displayName")?.to_string()))).collect::<Vec<_>>()).collect()
}

/// The threads of a sheet, and whether there were more than are read.
pub(super) fn read(package: &Package, part: &str, people: &HashMap<String, String>) -> (Vec<FiledThread>, bool) {
    let mut out: Vec<FiledThread> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut read = 0;
    for tree in package.relations(part).into_values().filter(|t| t.contains("threadedComment")).filter_map(|t| parse(package.get(&t)?, &[]).ok()) {
        for c in tree.find("threadedComment") {
            let text = c.child("text").map(|t| t.words()).unwrap_or_default();
            let Some(at) = c.attr("ref").and_then(area_of).filter(|_| !text.trim().is_empty()) else { continue };
            if read == MAX_READ {
                return (out, true);
            }
            read += 1;
            let author = c.attr("personId").and_then(|p| people.get(&p.to_uppercase())).cloned().unwrap_or_default();
            // A reply whose first comment is gone begins a thread of its own.
            let thread = c.attr("parentId").and_then(|p| by_id.get(&p.to_uppercase())).copied().unwrap_or_else(|| {
                out.push(FiledThread { row: at.row, column: at.column, resolved: c.on("done") == Some(true), comments: vec![] });
                out.len() - 1
            });
            if let Some(id) = c.attr("id") { by_id.insert(id.to_uppercase(), thread); }
            out[thread].comments.push((author, text));
        }
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_times_are_written_as_the_format_wants_them() {
        assert_eq!(guid("0123456789abcdef"), "{01234567-89AB-4000-8000-00000000CDEF}");
        assert_eq!(time(1_709_210_096_120), "2024-02-29T12:34:56.12");
        assert_eq!(time(0), "1970-01-01T00:00:00.00");
    }
}
