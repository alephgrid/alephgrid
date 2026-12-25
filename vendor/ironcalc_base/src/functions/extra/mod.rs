//! Functions added by Alephgrid (patch set 5).
//!
//! They live behind one variant of [`Function`], `Function::Extra`, so that a new function is
//! one line in the table below, one line in `evaluate_extra` and its code, without touching the
//! language files. Their names are the same in every language.
//!
//! Three kinds of functions are here: functions of the usual spreadsheet set that the engine did
//! not have, functions that other spreadsheets have under these names, and functions that need
//! the network or the desktop application. The last ones are never computed: they give an error
//! that says why.

use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    functions::{math_and_trigonometry::array_size::check_array_size, Function},
    model::Model,
};

mod aggregate;
mod calendar;
mod ets;
mod group;
mod operators;
pub(crate) mod pivot;
mod query;
mod reference;
mod text;
mod xml;

macro_rules! extra_functions {
    ($($variant:ident, $name:literal, $group:literal;)+) => {
        /// A function added by Alephgrid.
        #[derive(PartialEq, Eq, Clone, Copy, Debug)]
        pub enum ExtraFunction {
            /// `(A1,C3)`: several references in one argument. It has no name.
            Union,
            /// `A1:B3 B2:C9`: the cells that two references have in common. It has no name.
            Intersect,
            $($variant),+
        }

        impl ExtraFunction {
            /// Every function here, without `Union` and `Intersect`, which are operators to
            /// their user.
            pub const ALL: &'static [ExtraFunction] = &[$(ExtraFunction::$variant),+];

            pub fn name(self) -> &'static str {
                match self {
                    ExtraFunction::Union | ExtraFunction::Intersect => "",
                    $(ExtraFunction::$variant => $name),+
                }
            }

            /// The heading it is listed under.
            pub fn group(self) -> &'static str {
                match self {
                    ExtraFunction::Union | ExtraFunction::Intersect => "",
                    $(ExtraFunction::$variant => $group),+
                }
            }
        }
    }
}

extra_functions! {
    Aggregate, "AGGREGATE", "Mathematical and trigonometry";
    Euroconvert, "EUROCONVERT", "Engineering";
    Imcoth, "IMCOTH", "Engineering";
    Imlog, "IMLOG", "Engineering";
    Imtanh, "IMTANH", "Engineering";
    Groupby, "GROUPBY", "Lookup and reference";
    Pivotby, "PIVOTBY", "Lookup and reference";
    Has, "HAS", "Lookup and reference";
    Hasall, "HASALL", "Lookup and reference";
    Hasany, "HASANY", "Lookup and reference";
    Flatten, "FLATTEN", "Lookup and reference";
    Bahttext, "BAHTTEXT", "Text";
    Dbcs, "DBCS", "Text";
    Jis, "JIS", "Text";
    Phonetic, "PHONETIC", "Text";
    Formatnumber, "FORMATNUMBER", "Text";
    Filterxml, "FILTERXML", "Web";

    Add, "ADD", "Operators as functions";
    Minus, "MINUS", "Operators as functions";
    Multiply, "MULTIPLY", "Operators as functions";
    Divide, "DIVIDE", "Operators as functions";
    Pow, "POW", "Operators as functions";
    Uminus, "UMINUS", "Operators as functions";
    Uplus, "UPLUS", "Operators as functions";
    UnaryPercent, "UNARY_PERCENT", "Operators as functions";
    Eq, "EQ", "Operators as functions";
    Ne, "NE", "Operators as functions";
    Gt, "GT", "Operators as functions";
    Gte, "GTE", "Operators as functions";
    Lt, "LT", "Operators as functions";
    Lte, "LTE", "Operators as functions";

    Isbetween, "ISBETWEEN", "Other spreadsheets";
    Isdate, "ISDATE", "Other spreadsheets";
    Isemail, "ISEMAIL", "Other spreadsheets";
    Isurl, "ISURL", "Other spreadsheets";
    Split, "SPLIT", "Other spreadsheets";
    Join, "JOIN", "Other spreadsheets";
    Regexmatch, "REGEXMATCH", "Other spreadsheets";
    Arrayformula, "ARRAYFORMULA", "Other spreadsheets";
    ArrayConstrain, "ARRAY_CONSTRAIN", "Other spreadsheets";
    Sortn, "SORTN", "Other spreadsheets";
    Query, "QUERY", "Other spreadsheets";
    Countunique, "COUNTUNIQUE", "Other spreadsheets";
    Countuniqueifs, "COUNTUNIQUEIFS", "Other spreadsheets";
    AverageWeighted, "AVERAGE.WEIGHTED", "Other spreadsheets";
    Marginoferror, "MARGINOFERROR", "Other spreadsheets";
    Epochtodate, "EPOCHTODATE", "Other spreadsheets";
    ToDate, "TO_DATE", "Other spreadsheets";
    ToDollars, "TO_DOLLARS", "Other spreadsheets";
    ToPercent, "TO_PERCENT", "Other spreadsheets";
    ToPureNumber, "TO_PURE_NUMBER", "Other spreadsheets";
    ToText, "TO_TEXT", "Other spreadsheets";
    Percentif, "PERCENTIF", "Other spreadsheets";
    Sparkline, "SPARKLINE", "Other spreadsheets";
    Daysinmonth, "DAYSINMONTH", "Other spreadsheets";
    Daysinyear, "DAYSINYEAR", "Other spreadsheets";
    Weeksinyear, "WEEKSINYEAR", "Other spreadsheets";
    Isleapyear, "ISLEAPYEAR", "Other spreadsheets";
    Eastersunday, "EASTERSUNDAY", "Other spreadsheets";
    Weeks, "WEEKS", "Other spreadsheets";
    Months, "MONTHS", "Other spreadsheets";
    Years, "YEARS", "Other spreadsheets";
    Rot13, "ROT13", "Other spreadsheets";

    Getpivotdata, "GETPIVOTDATA", "Lookup and reference";

    Webservice, "WEBSERVICE", "Not available";
    Rtd, "RTD", "Not available";
    Cubekpimember, "CUBEKPIMEMBER", "Not available";
    Cubemember, "CUBEMEMBER", "Not available";
    Cubememberproperty, "CUBEMEMBERPROPERTY", "Not available";
    Cuberankedmember, "CUBERANKEDMEMBER", "Not available";
    Cubeset, "CUBESET", "Not available";
    Cubesetcount, "CUBESETCOUNT", "Not available";
    Cubevalue, "CUBEVALUE", "Not available";
    Image, "IMAGE", "Not available";
    Stockhistory, "STOCKHISTORY", "Not available";
    Translate, "TRANSLATE", "Not available";
    Detectlanguage, "DETECTLANGUAGE", "Not available";
    Call, "CALL", "Not available";
    RegisterId, "REGISTER.ID", "Not available";
    Importtext, "IMPORTTEXT", "Not available";
    Importcsv, "IMPORTCSV", "Not available";
    Fieldvalue, "FIELDVALUE", "Not available";
    Entity, "ENTITY", "Not available";
    Googlefinance, "GOOGLEFINANCE", "Not available";
    Googletranslate, "GOOGLETRANSLATE", "Not available";
    Importdata, "IMPORTDATA", "Not available";
    Importfeed, "IMPORTFEED", "Not available";
    Importhtml, "IMPORTHTML", "Not available";
    Importrange, "IMPORTRANGE", "Not available";
    Importxml, "IMPORTXML", "Not available";
}

/// How many cells the result of a function has, as far as its text tells.
pub(crate) enum Shape {
    /// One value.
    One,
    /// The shape of the arguments from this one on: one value for each of their cells.
    Arguments(usize),
    /// Known only once it is computed.
    Unknown,
}

impl ExtraFunction {
    /// The function with this name, in upper case.
    pub fn lookup(name: &str) -> Option<ExtraFunction> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }

    /// What is written to an XLSX file. The functions that came after the file format was fixed
    /// have a prefix there.
    pub(crate) fn xlsx_name(self) -> String {
        use ExtraFunction::*;
        match self {
            Aggregate | Groupby | Pivotby | Has | Hasall | Hasany | Formatnumber | Filterxml
            | Webservice | Image | Stockhistory | Translate | Detectlanguage | Importtext
            | Importcsv | Fieldvalue | Entity => format!("_xlfn.{}", self.name()),
            _ => self.name().to_string(),
        }
    }

    /// For a function that is never computed here: the error it gives, and why.
    pub fn refusal(self) -> Option<(Error, &'static str)> {
        use ExtraFunction::*;
        Some(match self {
            Webservice => (Error::VALUE, "WEBSERVICE is not available: formulas never reach the network"),
            Importdata | Importfeed | Importhtml | Importxml | Googlefinance | Googletranslate
            | Stockhistory | Translate | Detectlanguage => {
                (Error::NA, "Not available: formulas never reach the network")
            }
            Image => (Error::NA, "IMAGE is not available: formulas never reach the network. Use Insert, Picture in the cell"),
            Importrange => (Error::REF, "IMPORTRANGE is not available: a formula reads only its own workbook"),
            Importtext | Importcsv => {
                (Error::NA, "Not available: formulas never read files. Import the file as a table instead")
            }
            Rtd => (Error::NA, "RTD is not available: there is no real-time data server"),
            Cubekpimember | Cubemember | Cubememberproperty | Cuberankedmember | Cubeset
            | Cubesetcount | Cubevalue => {
                (Error::NAME, "Not available: there is no connection to a data cube")
            }
            Call | RegisterId => (Error::NA, "Not available: formulas never run code of other programs"),
            Fieldvalue | Entity => (Error::VALUE, "Not available: cells hold plain values, not records"),
            _ => return None,
        })
    }

    /// Whether the argument at this position is one value (a range there is met with the
    /// formula's own row or column when an old file is read).
    pub(crate) fn is_scalar_argument(self, index: usize) -> bool {
        use ExtraFunction::*;
        match self {
            Aggregate => index < 2,
            Bahttext | Dbcs | Jis | Euroconvert | Epochtodate => true,
            Filterxml | Split | Isemail | Isurl | Isdate => true,
            Imcoth | Imlog | Imtanh | Rot13 | Daysinmonth | Daysinyear | Weeksinyear
            | Isleapyear | Eastersunday | Weeks | Months | Years => true,
            Percentif => index == 1,
            Marginoferror => index == 1,
            Getpivotdata => index != 1,
            Join => index == 0,
            _ => false,
        }
    }

    pub(crate) fn shape(self) -> Shape {
        use ExtraFunction::*;
        if self.refusal().is_some() {
            return Shape::One;
        }
        match self {
            Groupby | Pivotby | Filterxml | Flatten | Split | ArrayConstrain | Sortn | Query
            | Arrayformula => Shape::Unknown,
            Has => Shape::Arguments(1),
            Dbcs | Jis | Bahttext | Formatnumber | Add | Minus | Multiply | Divide | Pow
            | Uminus | Uplus | UnaryPercent | Eq | Ne | Gt | Gte | Lt | Lte | Isbetween
            | Isdate | Isemail | Isurl | Regexmatch | Epochtodate | ToDate | ToDollars
            | ToPercent | ToPureNumber | ToText | Euroconvert | Imcoth | Imlog | Imtanh | Rot13
            | Daysinmonth | Daysinyear | Weeksinyear | Isleapyear | Eastersunday | Weeks
            | Months | Years => Shape::Arguments(0),
            _ => Shape::One,
        }
    }
}

impl Function {
    /// Whether the function takes any number of ranges and treats them as one list, so that a
    /// union of references is the same as its parts.
    pub(crate) fn takes_a_list(&self) -> bool {
        use Function::*;
        matches!(
            self,
            Sum | Average
                | Averagea
                | Count
                | Counta
                | Max
                | Min
                | MaxA
                | MinA
                | Product
                | Median
                | Sumsq
                | Devsq
                | Geomean
                | Harmean
                | Kurt
                | Skew
                | SkewP
                | Stdeva
                | Stdevpa
                | VarA
                | VarpA
                | VarS
                | VarP
                | VarCompat
                | VarPCompat
                | And
                | Or
                | Xor
                | Subtotal
                | Extra(ExtraFunction::Aggregate)
                | Extra(ExtraFunction::Flatten)
                | Extra(ExtraFunction::Countunique)
        ) || matches!(self.english_name().as_str(), "STDEV" | "STDEV.S" | "STDEV.P" | "STDEVP")
    }

    pub(crate) fn english_name(&self) -> String {
        self.to_localized_name(crate::language::get_default_language())
    }
}

pub(crate) fn is_union(node: &Node) -> bool {
    matches!(node, Node::FunctionKind { kind: Function::Extra(ExtraFunction::Union), .. })
}

/// Whether a node is the cells that two references have in common.
pub(crate) fn is_intersection(node: &Node) -> bool {
    matches!(node, Node::FunctionKind { kind: Function::Extra(ExtraFunction::Intersect), .. })
}

/// Whether a node can be one of the references of a union or an intersection.
pub(crate) fn can_be_a_reference(node: &Node) -> bool {
    match node {
        Node::ReferenceKind { .. }
        | Node::RangeKind { .. }
        | Node::WrongReferenceKind { .. }
        | Node::WrongRangeKind { .. }
        | Node::OpRangeKind { .. }
        | Node::DefinedNameKind(_)
        | Node::SpillRangeOperator { .. } => true,
        Node::FunctionKind { kind, .. } => {
            matches!(
                kind,
                Function::Offset | Function::Indirect | Function::Index | Function::Choose
            ) || is_union(node)
                || is_intersection(node)
        }
        _ => false,
    }
}

/// The arguments with every union replaced by its parts.
pub(crate) fn without_unions(args: &[Node]) -> Vec<Node> {
    let mut flat = Vec::with_capacity(args.len());
    for arg in args {
        match arg {
            Node::FunctionKind {
                kind: Function::Extra(ExtraFunction::Union),
                args,
            } => flat.extend(without_unions(args)),
            other => flat.push(other.clone()),
        }
    }
    flat
}

pub(crate) type Table = Vec<Vec<ArrayNode>>;

/// The argument at this position; none if it was left out or left empty.
pub(crate) fn given(args: &[Node], index: usize) -> Option<&Node> {
    args.get(index).filter(|a| !matches!(a, Node::EmptyArgKind))
}

pub(super) fn fail(error: Error, cell: CellReferenceIndex, message: &str) -> CalcResult {
    CalcResult::new_error(error, cell, message.to_string())
}

/// One value of an array as the value of a formula. Nothing becomes empty text, which is what a
/// blank place in a result shows.
pub(super) fn node_to_result(node: ArrayNode, cell: CellReferenceIndex) -> CalcResult {
    match node {
        ArrayNode::Number(n) => CalcResult::Number(n),
        ArrayNode::Boolean(b) => CalcResult::Boolean(b),
        ArrayNode::String(s) => CalcResult::String(s),
        ArrayNode::Error(e) => CalcResult::new_error(e, cell, String::new()),
        ArrayNode::Empty => CalcResult::EmptyCell,
    }
}

impl<'a> Model<'a> {
    pub(crate) fn evaluate_extra(
        &mut self,
        kind: ExtraFunction,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        // A function of the workbook with the same name was there first.
        if let Some(hook) = self.external.clone() {
            if hook.has(kind.name()) {
                return self.call_external(&hook, kind.name(), args, cell);
            }
        }
        if let Some((error, why)) = kind.refusal() {
            return fail(error, cell, why);
        }
        use ExtraFunction::*;
        match kind {
            // Brackets around the cells in common
            Union if args.len() == 1 => self.evaluate_node_with_reference(&args[0], cell),
            Union => fail(Error::VALUE, cell, "Several references cannot be used as one value"),
            Intersect => self.cells_in_common(args, cell),
            Aggregate => self.fn_aggregate(args, cell),
            Groupby => self.fn_groupby(args, cell),
            Pivotby => self.fn_pivotby(args, cell),
            Has => self.fn_has(args, cell),
            Hasall => self.fn_has_many(args, cell, true),
            Hasany => self.fn_has_many(args, cell, false),
            Flatten => self.fn_flatten(args, cell),
            Euroconvert => self.fn_euroconvert(args, cell),
            Bahttext => self.fn_bahttext(args, cell),
            Dbcs | Jis => self.fn_dbcs(args, cell),
            Phonetic => self.fn_phonetic(args, cell),
            Formatnumber => match args.len() {
                1 | 2 => self.pass_through(&args[0], cell),
                _ => CalcResult::new_args_number_error(cell),
            },
            Filterxml => self.fn_filterxml(args, cell),
            Add | Minus | Multiply | Divide | Pow | Uminus | Uplus | UnaryPercent | Eq | Ne | Gt
            | Gte | Lt | Lte => self.fn_operator(kind, args, cell),
            Isbetween => self.fn_isbetween(args, cell),
            Isdate => self.fn_isdate(args, cell),
            Isemail => self.fn_isemail(args, cell),
            Isurl => self.fn_isurl(args, cell),
            Split => self.fn_split(args, cell),
            Join => self.fn_join(args, cell),
            Regexmatch => self.fn_regexmatch(args, cell),
            Arrayformula => match args {
                [arg] => self.evaluate_node_in_context(arg, cell),
                _ => CalcResult::new_args_number_error(cell),
            },
            ArrayConstrain => self.fn_array_constrain(args, cell),
            Sortn => self.fn_sortn(args, cell),
            Query => self.fn_query(args, cell),
            Countunique => self.fn_countunique(args, cell),
            Countuniqueifs => self.fn_countuniqueifs(args, cell),
            AverageWeighted => self.fn_average_weighted(args, cell),
            Marginoferror => self.fn_marginoferror(args, cell),
            Epochtodate => self.fn_epochtodate(args, cell),
            ToDate | ToDollars | ToPercent | ToPureNumber => match args {
                [arg] => self.pass_through(arg, cell),
                _ => CalcResult::new_args_number_error(cell),
            },
            ToText => self.fn_to_text(args, cell),
            Percentif => self.fn_percentif(args, cell),
            Sparkline => self.fn_sparkline(args, cell),
            Imcoth => self.fn_imcoth(args, cell),
            Imlog => self.fn_imlog(args, cell),
            Imtanh => self.fn_imtanh(args, cell),
            Daysinmonth | Daysinyear | Weeksinyear | Isleapyear => {
                self.fn_about_a_date(kind, args, cell)
            }
            Eastersunday => self.fn_eastersunday(args, cell),
            Weeks | Months | Years => self.fn_between_dates(kind, args, cell),
            Rot13 => self.fn_rot13(args, cell),
            Getpivotdata => self.fn_getpivotdata(args, cell),
            // The functions that `refusal` answers for
            _ => fail(Error::NA, cell, "Not available"),
        }
    }

    /// The value itself. An empty cell is 0, as in `=A1`.
    fn pass_through(&mut self, arg: &Node, cell: CellReferenceIndex) -> CalcResult {
        self.evaluate_node_in_context(arg, cell)
    }

    /// Calls `f` with one value of every argument, for every place of the arguments that are
    /// ranges or arrays. A single value goes with every place. An error in an argument is the
    /// result at its place.
    pub(super) fn for_each_place(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
        f: &dyn Fn(&Self, &[ArrayNode]) -> Result<ArrayNode, Error>,
    ) -> CalcResult {
        let mut tables: Vec<Table> = Vec::with_capacity(args.len());
        let mut all_single = true;
        for arg in args {
            match self.evaluate_node_in_context(arg, cell) {
                error @ CalcResult::Error { .. } => return error,
                CalcResult::EmptyCell | CalcResult::EmptyArg => {
                    tables.push(vec![vec![ArrayNode::Empty]])
                }
                other => {
                    if matches!(other, CalcResult::Range { .. } | CalcResult::Array(_)) {
                        all_single = false;
                    }
                    match self.result_to_array(other, cell) {
                        Ok(t) => tables.push(t),
                        Err(e) => return e,
                    }
                }
            }
        }
        let this: &Self = self;
        let place = |values: &[ArrayNode]| -> ArrayNode {
            for v in values {
                if let ArrayNode::Error(e) = v {
                    return ArrayNode::Error(e.clone());
                }
            }
            f(this, values).unwrap_or_else(ArrayNode::Error)
        };
        if all_single {
            let values: Vec<ArrayNode> = tables.into_iter().map(|mut t| t.remove(0).remove(0)).collect();
            return node_to_result(place(&values), cell);
        }
        let rows = tables.iter().map(|t| t.len()).max().unwrap_or(1);
        let columns = tables.iter().map(|t| t.first().map_or(0, |r| r.len())).max().unwrap_or(1);
        if let Some((error, message)) = check_array_size(rows, columns) {
            return CalcResult::new_error(error, cell, message);
        }
        let mut result = Vec::with_capacity(rows);
        for i in 0..rows {
            let mut row = Vec::with_capacity(columns);
            for j in 0..columns {
                let mut values = Vec::with_capacity(tables.len());
                let mut missing = false;
                for t in &tables {
                    let r = if t.len() == 1 { 0 } else { i };
                    let value = t.get(r).and_then(|r| r.get(if r.len() == 1 { 0 } else { j }));
                    match value {
                        Some(v) => values.push(v.clone()),
                        None => missing = true,
                    }
                }
                row.push(if missing { ArrayNode::Error(Error::NA) } else { place(&values) });
            }
            result.push(row);
        }
        CalcResult::Array(result)
    }

    /// The number a value stands for, as in arithmetic.
    pub(super) fn node_number(&self, node: &ArrayNode) -> Result<f64, Error> {
        match node {
            ArrayNode::Number(n) => Ok(*n),
            ArrayNode::Boolean(b) => Ok(if *b { 1.0 } else { 0.0 }),
            ArrayNode::Empty => Ok(0.0),
            ArrayNode::String(s) => self.cast_number(s).ok_or(Error::VALUE),
            ArrayNode::Error(e) => Err(e.clone()),
        }
    }

    /// The array of an argument, with blank cells as blanks. An error of the argument itself is
    /// the `Err`; errors inside a range stay where they are.
    pub(super) fn table_of(&mut self, arg: &Node, cell: CellReferenceIndex) -> Result<Table, CalcResult> {
        match self.evaluate_node_in_context(arg, cell) {
            CalcResult::EmptyCell | CalcResult::EmptyArg => Ok(vec![vec![ArrayNode::Empty]]),
            other => self.result_to_array(other, cell),
        }
    }

    /// A whole number argument with a default.
    pub(super) fn whole(
        &mut self,
        args: &[Node],
        index: usize,
        default: i64,
        cell: CellReferenceIndex,
    ) -> Result<i64, CalcResult> {
        match given(args, index) {
            Some(arg) => {
                let n = self.get_number(arg, cell)?;
                if !n.is_finite() {
                    return Err(fail(Error::NUM, cell, "A number is out of range"));
                }
                Ok(n.trunc() as i64)
            }
            None => Ok(default),
        }
    }

    /// A TRUE or FALSE argument with a default.
    pub(super) fn flag(
        &mut self,
        args: &[Node],
        index: usize,
        default: bool,
        cell: CellReferenceIndex,
    ) -> Result<bool, CalcResult> {
        match given(args, index) {
            Some(arg) => self.get_boolean(arg, cell),
            None => Ok(default),
        }
    }

    /// An array as the result, if it is not too large and not empty.
    pub(super) fn array_result(&self, table: Table, cell: CellReferenceIndex) -> CalcResult {
        let columns = table.first().map_or(0, |r| r.len());
        if table.is_empty() || columns == 0 {
            return fail(Error::CALC, cell, "The result has no rows");
        }
        if let Some((error, message)) = check_array_size(table.len(), columns) {
            return CalcResult::new_error(error, cell, message);
        }
        CalcResult::Array(table)
    }
}
