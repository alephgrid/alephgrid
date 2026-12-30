//! Names that people and agents give to files, and what the server calls the files on disk.
//!
//! Some names are no file's name on Windows: `con.csv` is the console there, `a.csv:x` a hidden
//! second content of `a.csv`, and `a.csv.` is `a.csv`. The rule is the same on every system, so
//! that a data directory can be moved. What a person sees is always the name they sent.

use std::borrow::Cow;

/// The most bytes of a name on disk that every system can hold.
const MAX_BYTES: usize = 255;
/// Where a name that is changed here is cut: `_` can still stand before it, and a reader can add
/// an ending. (A name that is kept as it was sent can be longer.)
const MAX_STORED: usize = 240;

/// What a person is told about a name for which [`is_too_long`] holds.
pub const TOO_LONG: &str = "the file's name is too long; give it one of at most 255 characters (an emoji counts as two)";

/// The name in what a program sends as a file's name: the last part, if it sends a path. A `\\`
/// parts folders only on Windows. A colon never does: `a:b.csv` can be a file's name on the
/// computer it comes from, and is not a file on a drive `a:` here.
pub fn sent_name(sent: &str, windows: bool) -> Option<&str> {
    sent.rsplit(|c| c == '/' || windows && c == '\\').find(|part| !part.is_empty() && *part != ".").filter(|part| *part != "..")
}

/// Whether `sent` is longer than a file's name can be on any system: Windows and macOS hold 255
/// UTF-16 units.
pub fn is_too_long(sent: &str) -> bool {
    sent.encode_utf16().count() > 255
}

/// Whether Windows reads `name` as a device, in any folder: `CON`, `nul.csv`, `Com1 .txt`.
pub fn is_device(name: &str) -> bool {
    // Windows looks at what stands before the first dot or colon, without the spaces after it.
    let base = name.split(['.', ':']).next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    if ["CON", "NUL", "AUX", "PRN", "CONIN$", "CONOUT$"].contains(&base.as_str()) {
        return true;
    }
    let mut port = base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")).unwrap_or_default().chars();
    matches!((port.next(), port.next()), (Some('1'..='9' | '¹' | '²' | '³'), None))
}

fn is_refused(c: char) -> bool {
    c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// The name on disk for a file that a person calls `sent` (the last part of a path). A name that
/// every system can hold stays as it is. In any other the characters that cannot be are `_`, one
/// `_` stands before a device's name, and a long name is cut; its ending stays, because the
/// reader is chosen by it.
pub fn stored_name(sent: &str) -> Cow<'_, str> {
    if !sent.is_empty() && sent.len() <= MAX_BYTES && !is_device(sent) && !sent.contains(is_refused) && !sent.ends_with(['.', ' ']) {
        return Cow::Borrowed(sent);
    }
    let mut name = sent.trim_end_matches(['.', ' ']).replace(is_refused, "_");
    if name.len() > MAX_STORED {
        let end = ending(&name);
        let mut at = MAX_STORED - end.len();
        while !name.is_char_boundary(at) {
            at -= 1;
        }
        name = format!("{}{end}", name[..at].trim_end_matches(['.', ' ']));
    }
    if name.is_empty() || is_device(&name) {
        name.insert(0, '_');
    }
    Cow::Owned(name)
}

/// The name that a file is offered under when it is downloaded: that of its workbook or Table, and
/// `extension`. `_` stands before a device's name; the extension does not make it another one.
pub fn download_name(called: &str, extension: &str) -> String {
    let mut name = format!("{}.{extension}", called.replace(['"', '/', '\\', '\r', '\n'], ""));
    // A browser can leave out the spaces at the start.
    if is_device(name.trim_start()) {
        name.insert(0, '_');
    }
    name
}

/// The last two extensions of `name`, as in `.csv.gz`; a long one is not an extension.
fn ending(name: &str) -> &str {
    let mut at = name.len();
    for _ in 0..2 {
        match name[..at].rfind('.') {
            Some(dot) if at - dot <= 16 => at = dot,
            _ => break,
        }
    }
    &name[at..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_335_devices_in_any_spelling() {
        let mut devices: Vec<String> = ["CON", "NUL", "AUX", "PRN", "CONIN$", "CONOUT$"].map(String::from).to_vec();
        for port in ["COM", "LPT"] {
            devices.extend("123456789¹²³".chars().map(|n| format!("{port}{n}")));
        }
        for d in devices {
            for name in [d.clone(), d.to_lowercase(), format!("{d}.csv"), format!("{d}.tar.gz"), format!("{d} .csv"), format!("{d}."), format!("{d} . "), format!("{d}:"), format!("{d}:x.csv")] {
                assert!(is_device(&name), "{name:?}");
                let stored = stored_name(&name);
                assert!(!is_device(&stored), "{name:?} is stored as {stored:?}");
            }
        }
        for name in ["", ".", ".con", "CONFIG", "console.csv", "COM", "COM0", "COM10", "COM¹0", "com⁴", "LPT", "LPT0", "lpt12.csv", "_con", "con-1", "my con", "report.con", "conin", "日本語"] {
            assert!(!is_device(name), "{name:?}");
        }
    }

    #[test]
    fn issue_335_the_name_on_disk() {
        for (sent, stored) in [
            ("con", "_con"),
            ("Con.Csv", "_Con.Csv"),
            ("com1.tar.gz", "_com1.tar.gz"),
            ("nul.csv.gz", "_nul.csv.gz"),
            ("lpt1.arrow", "_lpt1.arrow"),
            ("con .csv", "_con .csv"),
            ("PRN. .", "_PRN"),
            ("con:x.csv", "con_x.csv"),
            ("a.csv:x", "a.csv_x"),
            (r"a\con.csv", "a_con.csv"),
            ("a/b.csv", "a_b.csv"),
            ("q<>:\"|?*4.csv", "q_______4.csv"),
            ("q\0\t\n\u{7f}4.csv", "q____4.csv"),
            ("sales.parquet. .", "sales.parquet"),
            ("*", "_"),
            ("...", "_"),
            ("", "_"),
        ] {
            assert_eq!(stored_name(sent), stored, "{sent:?}");
        }
        let longest = format!("{}.csv", "x".repeat(251));
        for same in ["sales.csv", "COM10.csv", "Q3 (final) [2].csv", "São Paulo.csv", ".con", "no extension", &longest] {
            assert_eq!(stored_name(same), same);
        }
    }

    #[test]
    fn issue_357_the_name_in_what_was_sent() {
        for (sent, on_windows, elsewhere) in [
            ("sales.csv", "sales.csv", "sales.csv"),
            ("a:b 'x'.csv.gz", "a:b 'x'.csv.gz", "a:b 'x'.csv.gz"),
            ("C:/data/sales.csv", "sales.csv", "sales.csv"),
            (r"C:\data\a:b.csv", "a:b.csv", r"C:\data\a:b.csv"),
            (r"a\con.csv", "con.csv", r"a\con.csv"),
            ("dir/sales.csv/", "sales.csv", "sales.csv"),
        ] {
            assert_eq!((sent_name(sent, true), sent_name(sent, false)), (Some(on_windows), Some(elsewhere)), "{sent:?}");
            assert!(!stored_name(on_windows).contains([':', '/', '\\']));
        }
        for none in ["", "/", "a/.."] {
            assert_eq!((sent_name(none, true), sent_name(none, false)), (None, None), "{none:?}");
        }
    }

    #[test]
    fn issue_354_the_name_of_a_download() {
        for (called, offered) in [
            ("CON", "_CON.xlsx"),
            ("CON.backup", "_CON.backup.xlsx"),
            ("nul ", "_nul .xlsx"),
            (" prn", "_ prn.xlsx"),
            ("com¹", "_com¹.xlsx"),
            ("aux:x", "_aux:x.xlsx"),
            ("C\"O/N", "_CON.xlsx"),
            ("CONFIG", "CONFIG.xlsx"),
            ("Q3 / Q4", "Q3  Q4.xlsx"),
            ("日本語", "日本語.xlsx"),
        ] {
            assert_eq!(download_name(called, "xlsx"), offered);
        }
    }

    #[test]
    fn issue_335_the_limit_counts_units_and_the_disk_bytes() {
        for (letter, most) in [("x", 251), ("д", 251), ("语", 251), ("📈", 125)] {
            let (fits, not) = (format!("{}.csv", letter.repeat(most)), format!("{}.csv", letter.repeat(most + 1)));
            assert!(!is_too_long(&fits) && is_too_long(&not), "{letter}");
            let stored = stored_name(&fits);
            assert!(stored.len() <= MAX_BYTES && stored.ends_with(".csv") && fits.starts_with(stored.trim_end_matches(".csv")), "{stored:?}");
            assert_eq!(stored == fits, letter == "x", "only a name of more than 255 bytes is cut");
        }
    }

    #[test]
    fn issue_335_a_long_name_keeps_its_ending() {
        let x = "x".repeat(300);
        let spaces = " ".repeat(300);
        for (sent, end) in [
            (format!("con.{x}.csv"), ".csv"),
            (format!("q?{x}.csv.gz"), ".csv.gz"),
            (format!("q?{}.arrow", "語".repeat(100)), ".arrow"),
            (format!("nul.{x}"), "x"),
            (format!("con{spaces}?.csv"), ".csv"),
            (format!("a{spaces}?"), "a"),
        ] {
            let stored = stored_name(&sent);
            assert!(stored.len() <= MAX_STORED + 1 && stored.len() + ".parquet.part".len() <= 255, "{}", stored.len());
            assert!(stored.ends_with(end), "{stored:?}");
            assert_eq!(stored_name(&stored), stored, "a name made here is one that can be kept");
        }
    }
}
