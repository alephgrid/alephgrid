//! Errors in an `.xlsx` file. The format names seven, and a program may ask to repair a file that
//! has another word in an error cell. The sheet engine knows more, and writes them as they are.

/// The errors every program knows.
const KNOWN: [&str; 7] = ["#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A"];
/// What takes the place of any other.
const NEAREST: &str = "#VALUE!";
/// What the engine shows for a formula it cannot read. Another program could not read it either.
const UNREAD: &str = "#ERROR!";

/// What was written in another form.
#[derive(Default)]
pub(crate) struct Errors {
    /// The errors written as [`NEAREST`], each once.
    names: Vec<String>,
    replaced: u64,
    /// Formulas nobody can read, written as text.
    texts: u64,
}

impl Errors {
    /// The part of a sheet with errors that other programs know, or `None` when it needs no change.
    pub(crate) fn mend(&mut self, xml: &str) -> Option<String> {
        const VALUE: &str = "<v>#";
        let mut out = String::new();
        let mut done = 0;
        let mut from = 0;
        while let Some(at) = xml[from..].find(VALUE).map(|i| from + i) {
            from = at + VALUE.len();
            let name = xml[at + 3..].split('<').next().unwrap_or("");
            if KNOWN.contains(&name) {
                continue;
            }
            // Only the cells that are errors: a formula may give this text as a text.
            let Some(cell) = xml[done..at].rfind("<c r=").map(|i| done + i) else { continue };
            let Some(head) = xml[cell..at].find('>').map(|i| cell + i + 1) else { continue };
            let Some(end) = xml[at..].find("</c>").map(|i| at + i) else { continue };
            if !xml[cell..head].contains(" t=\"e\"") {
                continue;
            }
            // `<f>` or `<f t="array" ref="A1:B2">`
            let formula = xml[head..at].strip_suffix("</f>").and_then(|f| f.split_once('>')).map(|(_, f)| f);
            out.push_str(&xml[done..cell]);
            match formula.filter(|_| name == UNREAD) {
                Some(f) => {
                    self.texts += 1;
                    out.push_str(&xml[cell..head].replacen(" t=\"e\"", " t=\"inlineStr\"", 1).replacen(" cm=\"1\"", "", 1));
                    out.push_str(&format!("<is><t xml:space=\"preserve\">={f}</t></is>"));
                }
                None => {
                    self.replaced += 1;
                    if !self.names.iter().any(|n| n == name) {
                        self.names.push(name.to_string());
                    }
                    out.push_str(&xml[cell..at]);
                    out.push_str(&format!("<v>{NEAREST}</v>"));
                }
            }
            (done, from) = (end, end);
        }
        (done > 0).then(|| out + &xml[done..])
    }

    pub(crate) fn notes(&self) -> Vec<String> {
        use crate::words::{counted, either};
        let mut out = Vec::new();
        if self.replaced > 0 {
            out.push(format!("{} {} {}, which other programs do not know: written as {NEAREST}", counted(self.replaced, "cell"), either(self.replaced, "shows", "show"), self.names.join(" or ")));
        }
        if self.texts > 0 {
            out.push(format!("{} that cannot be read ({UNREAD}): written as text", counted(self.texts, "formula")));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_error_cells_with_other_names_change() {
        let xml = concat!(
            r##"<row r="1"><c r="A1" t="e" s="2"><f>A1+1</f><v>#CIRC!</v></c><c r="B1" t="e"><f>1/0</f><v>#DIV/0!</v></c>"##,
            r##"<c r="C1" t="str"><f>"#CIRC!"</f><v>#CIRC!</v></c><c r="D1" t="e" s="3"><f>SUM(&lt;</f><v>#ERROR!</v></c>"##,
            r##"<c r="E1" t="e"><v>#ERROR!</v></c><c r="F1"><v>5</v></c></row>"##
        );
        let mut e = Errors::default();
        assert_eq!(e.mend(xml).unwrap(), concat!(
            r##"<row r="1"><c r="A1" t="e" s="2"><f>A1+1</f><v>#VALUE!</v></c><c r="B1" t="e"><f>1/0</f><v>#DIV/0!</v></c>"##,
            r##"<c r="C1" t="str"><f>"#CIRC!"</f><v>#CIRC!</v></c><c r="D1" t="inlineStr" s="3"><is><t xml:space="preserve">=SUM(&lt;</t></is></c>"##,
            r##"<c r="E1" t="e"><v>#VALUE!</v></c><c r="F1"><v>5</v></c></row>"##
        ));
        assert_eq!(e.notes(), ["2 cells show #CIRC! or #ERROR!, which other programs do not know: written as #VALUE!", "1 formula that cannot be read (#ERROR!): written as text"]);
        assert!(Errors::default().mend("<c r=\"A1\" t=\"e\"><v>#REF!</v></c>").is_none());
    }
}
