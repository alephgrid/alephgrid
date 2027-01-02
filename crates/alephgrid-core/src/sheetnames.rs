//! Which sheet a formula means that comes back with undo or redo, and what goes along when they give a
//! sheet another name.
//!
//! **What comes back.** A formula says the name of the sheet that it reads. While it waits for undo, sheets
//! get other names, go and come back, and a name can pass from one sheet to another. So the log is played
//! back ([`Past`]): which sheets were there when the text was right, and which of them can have made it say
//! what it says now ([`Past::means`])? The step is refused when another sheet has that name now, when the
//! sheet is gone, or when nothing tells which of two it was ([`Past::reads`]). A new name rewrites nothing
//! that waits outside the sheets. Such a text gets the name of now when it comes back
//! ([`crate::comesback::Found`]), and it does not matter how often the name changed until then.
//!
//! **What goes along.** A formula that reads a sheet says its new name from then on. One that names a sheet
//! that is not there, mostly a deleted one, waits with `#REF!`, and reads the next sheet that gets this name.
//! After that nothing tells the two apart. So the sheet engine says for each name that it gives a sheet what
//! said that name before ([`NameGiven`]), and the step keeps it ([`Footprint::called`]). The way back leaves
//! that alone: it waits again, for the sheet that it read before ([`Workbook::goes_along`]).
//!
//! The steps of earlier versions do not say it. When no other sheet had the name, all goes along. When one
//! had it, and something says the name, nobody can tell which of the two it reads, and the step is refused.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Result};
use ironcalc::base::new_empty::copy_name;
use ironcalc::base::{Along, NameGiven, StepCell, StepDiffs, StepSheet};

use crate::comesback::{ranges_of, sheets_named, slot_in, Flip};
use crate::links::cells_read;
use crate::model::Conflict;
use crate::steps::{sheet_steps, Footprint, SheetStep, StepInfo};
use crate::storage;
use crate::workbook::Workbook;

/// The sheets by stable id, with what they are called. `None`: nothing tells.
pub(crate) type Names = BTreeMap<u32, Option<String>>;

/// When a text was right: at this revision, with the step itself done or not.
pub(crate) type When = (u64, bool);

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The sheet with this name.
fn called(names: &Names, name: &str) -> Option<u32> {
    names.iter().find(|(_, called)| called.as_ref().is_some_and(|called| same(called, name))).map(|(sheet, _)| *sheet)
}

/// Whether a copy can have got this name: `Plan (1)`.
fn like_a_copy(name: &str) -> bool {
    name.ends_with(')') && name.contains(" (")
}

pub(crate) fn changes_of(diffs: &[StepDiffs]) -> Vec<StepSheet> {
    diffs.iter().flat_map(StepDiffs::sheet_changes).collect()
}

// ------------------------------------------------------------------ the sheets in the log

/// The changes of a step in the order in which undo or redo makes them.
fn in_order(changes: &[StepSheet], undo: bool) -> Vec<&StepSheet> {
    if undo { changes.iter().rev().collect() } else { changes.iter().collect() }
}

/// A sheet that undo or redo changes, with its name before and after. `None`: it was not there, or is not.
struct Changed {
    sheet: u32,
    was: Option<Option<String>>,
    is: Option<Option<String>>,
}

/// Do to `names` what undoing or redoing a step does to the sheets, and return it.
fn play(names: &mut Names, changes: &[StepSheet], undo: bool) -> Vec<Changed> {
    let one = |change: &StepSheet| {
        let (sheet, is) = match change {
            StepSheet::Added { sheet, .. } | StepSheet::Copied { sheet, .. } if undo => (*sheet, None),
            StepSheet::Removed { sheet, .. } if !undo => (*sheet, None),
            StepSheet::Added { sheet, name } | StepSheet::Removed { sheet, name } => (*sheet, Some(Some(name.clone()))),
            StepSheet::Copied { sheet, of } => (*sheet, Some(name_of_copy(names, *of))),
            StepSheet::Renamed { sheet, from, to } => (*sheet, Some(Some(if undo { from.clone() } else { to.clone() }))),
        };
        let was = match &is {
            Some(name) => names.insert(sheet, name.clone()),
            None => names.remove(&sheet),
        };
        Changed { sheet, was, is }
    };
    in_order(changes, undo).into_iter().map(one).collect()
}

/// What a copy of a sheet is called that is made when the sheets have these names. The step of a copy does
/// not say it.
fn name_of_copy(names: &Names, sheet: u32) -> Option<String> {
    let taken: Vec<&String> = names.values().map(Option::as_ref).collect::<Option<_>>()?;
    Some(copy_name(names.get(&sheet)?.as_ref()?, |name| taken.iter().any(|other| same(other, name))))
}

/// Forget what the copies are called that a step makes, but for those that it renames.
fn forget_copies(names: &mut Names, changes: &[StepSheet]) {
    for change in changes {
        let StepSheet::Copied { sheet, .. } = change else { continue };
        let renamed = changes.iter().any(|change| matches!(change, StepSheet::Renamed { sheet: id, .. } if id == sheet));
        if let Some(name) = names.get_mut(sheet).filter(|_| !renamed) {
            *name = None;
        }
    }
}

/// A name that undoing or redoing a step gives a sheet.
struct Rename<'a> {
    sheet: u32,
    loses: &'a str,
    gets: &'a str,
    /// The step had added the sheet. So undo takes it away next, and redo has just brought it.
    added: bool,
}

/// The names that undoing or redoing a step gives to sheets, in the order of the step.
fn renames(changes: &[StepSheet], undo: bool) -> Vec<Rename<'_>> {
    let mut added = BTreeSet::new();
    let mut out = Vec::new();
    for change in changes {
        match change {
            StepSheet::Added { sheet, .. } | StepSheet::Copied { sheet, .. } => {
                added.insert(*sheet);
            }
            StepSheet::Removed { .. } => {}
            StepSheet::Renamed { sheet, from, to } => {
                let (loses, gets) = if undo { (to, from) } else { (from, to) };
                out.push(Rename { sheet: *sheet, loses, gets, added: added.contains(sheet) });
            }
        }
    }
    out
}

/// A step that was made, undone or redone, for what that did to the sheets.
struct Turn {
    revision: u64,
    step: u64,
    /// The step was made then, and not redone.
    first: bool,
    undo: bool,
    /// This version did it.
    ours: bool,
    /// What the step does to the sheets.
    changes: Vec<StepSheet>,
    /// The sheets right before it.
    before: Names,
}

impl Turn {
    /// The sheets right after it, and what it did to them.
    fn play(&self) -> (Names, Vec<Changed>) {
        let mut names = self.before.clone();
        let changed = play(&mut names, &self.changes, self.undo);
        (names, changed)
    }
}

/// A step that may have changed sheets, and keeps nothing to tell how.
struct Unsure {
    made: u64,
    last: u64,
    label: String,
    sheets: BTreeSet<u32>,
    /// It only added sheets, and they are there.
    adds: bool,
}

/// The sheets now, and how they came to be that since a revision.
struct Past {
    now: Names,
    /// The first one first.
    turns: Vec<Turn>,
    /// The last one first.
    unsure: Vec<Unsure>,
}

/// The sheets that were gone at a revision.
#[derive(Default)]
struct Gone {
    /// What they were called when they went, the last one first.
    names: Vec<(u32, Option<String>)>,
    /// There may have been others, of which the log does not say what they were called.
    others: bool,
}

/// What a text did while it waited, when a sheet that it names got another name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Follows {
    /// It went on saying the old one.
    No,
    /// It said the new one from then on: the sheet engine keeps it with the formulas of this sheet. Not while
    /// that sheet was away itself.
    With(u32),
    /// The same on a sheet of the engine's own, and it followed the cells that moved too: a range of a
    /// formula over Tables that is to take it from there ([`crate::comesback::Found::follow`]).
    Cells,
    /// Nothing tells: an earlier version let some follow and some not. This one lets them stand.
    Left,
}

/// A sheet that a text names which comes back.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Says {
    /// In lowercase.
    pub(crate) name: String,
    pub(crate) when: When,
    /// The text is a formula over Tables.
    pub(crate) over: bool,
    pub(crate) follows: Follows,
}

impl Says {
    /// Since when it waits. An earlier version can have rewritten it in the same change that took it away.
    fn since(&self) -> u64 {
        if self.follows == Follows::Left { self.when.0.saturating_sub(1) } else { self.when.0 }
    }
}

/// Which sheet a text means, with its name when the text was right.
#[derive(Debug, Clone, PartialEq)]
enum Means {
    Sheet(u32, String),
    /// None of them: it waited for one with the name that it says.
    Nothing,
    /// One of these two or more.
    Either(String, String),
    /// There is one that the log does not say enough of.
    Unknown,
}

/// The sheet that a text reads when it is back, with its name then. For one that is gone, its last name.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Read {
    pub(crate) sheet: u32,
    pub(crate) called: String,
}

impl Past {
    /// Since `revision`, from the steps that changed sheets, with what each of them does to these. `None`: it
    /// keeps nothing to tell.
    fn new(now: Names, revision: u64, steps: Vec<(&SheetStep, Option<Vec<StepSheet>>)>) -> Past {
        let (mut turns, mut unsure) = (Vec::new(), Vec::new());
        for (step, changes) in steps {
            let Some(changes) = changes else {
                let (tabs, settings) = (&step.foot.tabs, &step.foot.settings);
                unsure.push(Unsure {
                    made: step.step,
                    last: step.flips.last().copied().unwrap_or(step.step),
                    label: step.label.clone(),
                    sheets: tabs.union(settings).copied().collect(),
                    adds: settings.is_subset(tabs) && tabs.iter().all(|sheet| now.contains_key(sheet)),
                });
                continue;
            };
            if changes.is_empty() {
                continue;
            }
            // The first of its revisions made a step, the next one undid it, and so on.
            let flips = step.flips.iter().enumerate().filter(|(_, at)| **at > revision);
            turns.extend(flips.map(|(n, at)| Turn {
                revision: *at,
                step: step.step,
                first: n == 0,
                undo: n % 2 == 1,
                ours: step.foot.ours(*at),
                changes: changes.clone(),
                before: Names::new(),
            }));
        }
        turns.sort_by_key(|turn| turn.revision);
        unsure.sort_by_key(|step| std::cmp::Reverse(step.last));
        // Back from now. What a copy was called that undo took away, nothing tells on this way.
        let mut names = now.clone();
        for turn in turns.iter_mut().rev() {
            play(&mut names, &turn.changes, !turn.undo);
            if turn.undo {
                forget_copies(&mut names, &turn.changes);
            }
            turn.before.clone_from(&names);
        }
        // And forward again, where the name of a copy follows from those of the others. Not when a step that
        // keeps nothing can have given or taken a name like that since.
        for turn in &mut turns {
            for (sheet, name) in turn.before.iter_mut().filter(|(_, name)| name.is_none()) {
                *name = names.get(sheet).cloned().flatten();
            }
            names.clone_from(&turn.before);
            play(&mut names, &turn.changes, turn.undo);
            let plain = |sheet: &u32| matches!(names.get(sheet), Some(Some(name)) if !like_a_copy(name));
            let sure = unsure.iter().filter(|step| step.last > turn.revision).all(|step| step.adds && step.sheets.iter().all(plain));
            if !turn.undo && !sure {
                forget_copies(&mut names, &turn.changes);
            }
        }
        Past { now, turns, unsure }
    }

    fn since(&self, revision: u64) -> impl Iterator<Item = &Turn> + '_ {
        self.turns.iter().filter(move |turn| turn.revision > revision)
    }

    /// The sheets right after `revision`.
    fn at(&self, revision: u64) -> &Names {
        self.since(revision).next().map_or(&self.now, |turn| &turn.before)
    }

    /// The sheets that were gone at `revision`, when this goes back to the first step of the log.
    fn gone(&self, revision: u64) -> Gone {
        let mut names: Vec<(u32, Option<String>)> = Vec::new();
        for turn in self.turns.iter().take_while(|turn| turn.revision <= revision) {
            let (after, changed) = turn.play();
            let went: Vec<Changed> = changed.into_iter().filter(|c| c.is.is_none()).collect();
            names.retain(|(sheet, _)| !after.contains_key(sheet) && !went.iter().any(|c| c.sheet == *sheet));
            names.extend(went.into_iter().map(|c| (c.sheet, c.was.flatten())));
        }
        names.reverse();
        let there = self.at(revision);
        let known = |sheet: &u32| there.contains_key(sheet) || names.iter().any(|(gone, _)| gone == sheet);
        let others = self.unsure.iter().any(|step| step.made <= revision && !step.sheets.iter().all(known));
        Gone { names, others }
    }

    /// The names that sheets lost and got after `at`, in order, as far as a text that `follows` in this way may
    /// have gone along, and whether it did in any case. `own`: the step that brings it back.
    fn renamed(&self, follows: Follows, at: u64, own: u64) -> Vec<(String, String, bool)> {
        let went = |sheet: u32| self.since(at).any(|turn| turn.step != own && turn.play().1.iter().any(|c| c.sheet == sheet && c.is.is_none()));
        let always = match follows {
            Follows::With(sheet) => !went(sheet),
            Follows::Cells => true,
            Follows::No | Follows::Left => false,
        };
        // When this version gives a sheet another name and takes that back, every text says again what it said
        // before. An earlier one takes along what had said the new name already. And what says the first name of
        // a sheet that the step itself adds says the next one when the step is undone.
        let settled = |step: u64| {
            let turns: Vec<&Turn> = self.since(at).filter(|turn| turn.step == step).collect();
            turns.len().is_multiple_of(2) && turns.iter().all(|turn| turn.ours && !(turn.first && renames(&turn.changes, false).iter().any(|r| r.added)))
        };
        let counts = |turn: &&Turn| match follows {
            Follows::No => false,
            Follows::With(_) | Follows::Cells => turn.step != own && !(always && settled(turn.step)),
            Follows::Left => !turn.ours,
        };
        let mut out = Vec::new();
        for turn in self.since(at).filter(counts) {
            let mut names = renames(&turn.changes, turn.undo);
            if turn.undo {
                names.reverse();
            }
            // Of a sheet that the step adds not all goes along (see `Workbook::goes_with_its_first_name`).
            out.extend(names.into_iter().map(|r| (r.loses.to_string(), r.gets.to_string(), always && !r.added)));
        }
        out
    }

    /// Which sheet a text means that says `name` now. `was`: the sheets when it was right, `own`: the step that
    /// brings it back, `gone`: the sheets that were gone at a revision.
    fn means(&self, says: &Says, name: &str, was: &Names, own: u64, gone: &impl Fn(u64) -> Result<Gone>) -> Result<Means> {
        let at = says.since();
        let renamed = self.renamed(says.follows, at, own);
        // A text says another name than it did only since a sheet got that one.
        if !renamed.iter().any(|(_, got, _)| same(got, name)) {
            let meant = was.iter().find_map(|(sheet, first)| first.as_ref().filter(|first| same(first, name)).map(|first| (*sheet, first.clone())));
            let unknown = like_a_copy(name) && was.values().any(Option::is_none);
            return Ok(match meant {
                Some((sheet, first)) => Means::Sheet(sheet, first),
                None if unknown => Means::Unknown,
                None => Means::Nothing,
            });
        }
        let may_say = |first: &str| {
            let mut says = BTreeSet::from([first.to_lowercase()]);
            for (lost, got, always) in &renamed {
                let lost = lost.to_lowercase();
                if says.contains(&lost) {
                    if *always {
                        says.remove(&lost);
                    }
                    says.insert(got.to_lowercase());
                }
            }
            says.contains(&name.to_lowercase())
        };
        // It can have waited for a sheet that was gone by then, if no other one had that name.
        let gone = gone(at)?;
        let mut meant: Vec<(u32, Option<&String>)> = was.iter().map(|(sheet, first)| (*sheet, first.as_ref())).collect();
        for (sheet, first) in &gone.names {
            let first = first.as_ref();
            let taken = meant.iter().any(|(_, other)| other.zip(first).is_some_and(|(other, first)| same(other, first)));
            if !was.contains_key(sheet) && !taken {
                meant.push((*sheet, first));
            }
        }
        let by_copies = like_a_copy(name) || renamed.iter().any(|(lost, ..)| like_a_copy(lost));
        let unknown = gone.others || by_copies && meant.iter().any(|(_, first)| first.is_none());
        let mut meant = meant.into_iter().filter_map(|(sheet, first)| Some((sheet, first?.clone()))).filter(|(_, first)| may_say(first));
        Ok(match (meant.next(), meant.next()) {
            (Some((_, one)), Some((_, other))) => Means::Either(one, other),
            _ if unknown => Means::Unknown,
            (Some((sheet, first)), None) => Means::Sheet(sheet, first),
            (None, _) => Means::Nothing,
        })
    }

    /// The sheet that a text reads when it is back, which has to be the one that it read when it was right.
    /// `Err` with the reason when it would read another one, or none. It says the name of that sheet then, or
    /// can be made to ([`Follows::Left`]). `None`: it names no sheet, as before. `was`, `is`: the sheets when it
    /// was right, and when it is back. For `own` and `gone` see [`Past::means`]. `reads`: who it is.
    fn reads(&self, says: &Says, name: &str, (was, is): (&Names, &Names), own: u64, gone: impl Fn(u64) -> Result<Gone>, reads: &str) -> Result<Result<Option<Read>, String>> {
        let there = called(is, name);
        let means = self.means(says, name, was, own, &gone)?;
        let meant = if let Means::Sheet(sheet, _) = &means { Some(*sheet) } else { None };
        let about: Vec<u32> = meant.into_iter().chain(there).collect();
        let changes = |step: &&Unsure| if about.is_empty() { !step.adds } else { about.iter().any(|sheet| step.sheets.contains(sheet)) };
        if let Some(step) = self.unsure.iter().filter(|step| step.last > says.when.0).find(changes) {
            return Ok(Err(format!("“{name}” was changed since (“{}”), and {reads} it", step.label)));
        }
        let new = || format!("there is a new sheet called “{name}”, and {reads} the one from before");
        let (sheet, first) = match means {
            Means::Sheet(sheet, first) => (sheet, first),
            Means::Either(one, other) => {
                return Ok(Err(format!("{reads} “{one}” or “{other}”, and nothing tells which: one had the name of the other for a time")));
            }
            // It shows an error, whichever sheet that was.
            Means::Unknown if there.is_none() && !says.over => return Ok(Ok(None)),
            Means::Unknown => return Ok(Err(format!("{reads} “{name}”, and nothing tells which sheet that was"))),
            Means::Nothing => {
                let Some(sheet) = there else { return Ok(Ok(None)) };
                // It waited for the last one that went with this name.
                let last = gone(says.since())?.names.into_iter().find(|(_, called)| called.as_ref().is_some_and(|called| same(called, name)));
                let waited = last.is_some_and(|(last, _)| last == sheet);
                return Ok(if waited { Ok(Some(Read { sheet, called: name.to_string() })) } else { Err(new()) });
            }
        };
        let left = says.follows == Follows::Left;
        Ok(match is.get(&sheet).cloned().flatten() {
            Some(called) if left || there == Some(sheet) => Ok(Some(Read { sheet, called })),
            _ if there.is_some() => Err(new()),
            Some(called) => Err(format!("“{name}” is called “{called}” now, and {reads} it")),
            None => {
                let mut had = std::iter::once(&self.now).chain(self.turns.iter().rev().map(|turn| &turn.before));
                let called = had.find_map(|names| names.get(&sheet)?.clone()).unwrap_or(first);
                // A plain formula goes on naming a deleted sheet, and shows an error.
                if !says.over && (left || same(&called, name)) {
                    Ok(Some(Read { sheet, called }))
                } else {
                    Err(format!("“{name}” was deleted since, and {reads} it"))
                }
            }
        })
    }
}

/// The past of the sheets, for a step that is about to be undone or redone.
pub(crate) struct Log<'l> {
    wb: &'l Workbook,
    flip: &'l Flip<'l>,
    /// What the step does to the sheets.
    own: Vec<StepSheet>,
    /// Since right before the step was made.
    past: Past,
    /// Since the first step of the log. Few need it, and there can be much to read.
    whole: OnceCell<Past>,
}

impl<'l> Log<'l> {
    pub(crate) fn new(wb: &'l Workbook, flip: &'l Flip<'l>) -> Result<Log<'l>> {
        let own = changes_of(flip.diffs);
        let past = Self::past(wb, flip, &own, flip.info.step.saturating_sub(1), flip.since)?;
        Ok(Log { wb, flip, own, past, whole: OnceCell::new() })
    }

    fn past(wb: &Workbook, flip: &Flip, own: &[StepSheet], revision: u64, steps: &[SheetStep]) -> Result<Past> {
        let now: Names = wb.sheets().every_sheet().into_iter().map(|(sheet, name)| (sheet, Some(name))).collect();
        let steps = steps.iter().filter(|s| !s.foot.tabs.is_empty() || !s.foot.settings.is_empty());
        let steps = steps.map(|s| {
            let changes = if s.step == flip.info.step { Some(own.to_vec()) } else { wb.diffs_of(s.step)?.map(|diffs| changes_of(&diffs)) };
            Ok((s, changes))
        });
        Ok(Past::new(now, revision, steps.collect::<Result<_>>()?))
    }

    fn whole(&self) -> Result<&Past> {
        if let Some(whole) = self.whole.get() {
            return Ok(whole);
        }
        let whole = Self::past(self.wb, self.flip, &self.own, 0, &sheet_steps(&self.wb.conn, 0)?)?;
        Ok(self.whole.get_or_init(|| whole))
    }

    /// The sheets as the step leaves them when it is `done`, or not done.
    fn side(&self, names: &Names, is_done: bool, done: bool) -> Names {
        let mut names = names.clone();
        if is_done != done {
            play(&mut names, &self.own, is_done);
        }
        names
    }

    /// The sheets when the step is undone or redone.
    pub(crate) fn after(&self) -> Names {
        self.side(&self.past.now, self.flip.info.done, !self.flip.info.done)
    }

    /// The sheets that come with the step, each with what all are called right then.
    pub(crate) fn comes(&self) -> Vec<(u32, Names)> {
        let (undo, mut names) = (self.flip.undo(), self.past.now.clone());
        let mut out = Vec::new();
        for change in in_order(&self.own, undo) {
            let changed = play(&mut names, std::slice::from_ref(change), undo);
            out.extend(changed.iter().filter(|c| c.was.is_none() && c.is.is_some()).map(|c| (c.sheet, names.clone())));
        }
        out
    }

    /// The sheet that a text reads which comes back (see [`Past::reads`]). `reads`: who it is, as in `formulas
    /// on “Calc” read`.
    pub(crate) fn reads(&self, says: &Says, name: &str, reads: &str) -> Result<Result<Option<Read>, String>> {
        let ((at, done), own) = (says.when, self.flip.info.step);
        // What a copy was called can follow from a time before the step.
        let past = if self.past.at(at).values().all(Option::is_some) { &self.past } else { self.whole()? };
        let was_done = self.flip.since.iter().find(|s| s.step == own).is_none_or(|s| s.done_at(at));
        let (was, is) = (self.side(past.at(at), was_done, done), self.side(&past.now, self.flip.info.done, done));
        past.reads(says, name, (&was, &is), own, |at| Ok(self.whole()?.gone(at)), reads)
    }

    /// The sheets that went with this name since `revision`, and are not there. What reads a sheet that gets
    /// another name goes along with it, or the step says what waits. So one of those left nothing behind.
    fn went_as(&self, name: &str, revision: u64) -> BTreeSet<u32> {
        let had: BTreeSet<u32> = self.past.since(revision).flat_map(|turn| [called(&turn.before, name), called(&turn.play().0, name)]).flatten().collect();
        let gone = self.past.gone(u64::MAX).names.into_iter();
        gone.filter(|(sheet, last)| had.contains(sheet) && last.as_ref().is_none_or(|last| same(last, name))).map(|(sheet, _)| sheet).collect()
    }

    /// Every name that a sheet had since `revision`, in lowercase.
    pub(crate) fn names_of(&self, sheet: u32, revision: u64) -> BTreeSet<String> {
        let had = self.past.since(revision).map(|turn| &turn.before).chain([&self.past.now]);
        had.filter_map(|names| names.get(&sheet)?.as_ref()).map(|name| name.to_lowercase()).collect()
    }
}

// ------------------------------------------------------------------ what goes along with a new name

/// Whether a formula names a sheet, alone or at an end of several.
fn names(formula: &str, sheet: &str) -> bool {
    formula.contains('!') && sheets_named(formula).iter().any(|(first, last)| same(first, sheet) || last.as_ref().is_some_and(|last| same(last, sheet)))
}

/// What the step kept of what said a name before, to look up by cell.
struct Held<'a> {
    sheets: BTreeSet<u32>,
    /// By sheet, column and first row, how many cells there are one below the other.
    cells: BTreeMap<(u32, i32, i32), i32>,
    given: &'a NameGiven,
}

impl<'a> Held<'a> {
    /// The engine writes its `own` sheets anew when it has to, and no step says so.
    fn new(given: &'a NameGiven, own: &BTreeSet<u32>) -> Held<'a> {
        let formulas: Vec<_> = given.formulas.iter().filter(|f| !own.contains(&f.sheet)).collect();
        let cells = formulas.iter().flat_map(|f| f.cells.iter().map(move |(row, column, rows)| ((f.sheet, *column, *row), *rows))).collect();
        Held { sheets: formulas.iter().map(|f| f.sheet).collect(), cells, given }
    }

    fn has(&self, cell: &StepCell) -> bool {
        let above = self.cells.range(..=(cell.sheet, cell.column, cell.row)).next_back();
        above.is_some_and(|((sheet, column, row), rows)| (*sheet, *column) == (cell.sheet, cell.column) && cell.row < row + rows)
    }

    /// Whether `diffs`, those of a step that took effect or was taken back since, may have changed it.
    fn changed_by(&self, step: &SheetStep, diffs: Option<&[StepDiffs]>) -> bool {
        let meets = |sheets: &BTreeSet<u32>| !self.sheets.is_disjoint(sheets);
        if (step.foot.names && !self.given.names.is_empty()) || meets(&step.foot.tabs) || meets(&step.foot.moved) {
            return true;
        }
        if !meets(&step.foot.touched) {
            return false;
        }
        let Some(diffs) = diffs else { return true };
        // A formula that undo put back says the name as well, from the time before.
        let put_back = |d: &StepDiffs| !step.done && d.puts_back().iter().any(|(sheet, number)| self.given.formulas.iter().any(|f| (f.sheet, f.formula) == (*sheet, *number)));
        diffs.iter().any(|d| d.cells().iter().any(|(cell, content)| *content && self.has(cell)) || put_back(d))
    }
}

/// Whether there was another sheet with a name.
#[derive(Clone, Copy, PartialEq)]
enum Was {
    No,
    /// A sheet is gone of which the log does not say what it was called.
    Perhaps,
    Yes,
}

impl Gone {
    fn was(&self, name: &str, but: u32) -> Was {
        let mut names = self.names.iter().filter(|(sheet, _)| *sheet != but).map(|(_, called)| called.as_ref());
        if names.clone().flatten().any(|called| same(called, name)) {
            Was::Yes
        } else if self.others || like_a_copy(name) && names.any(|called| called.is_none()) {
            Was::Perhaps
        } else {
            Was::No
        }
    }
}

impl Workbook {
    /// Refuse when a sheet that comes back, or gets its earlier name back, finds another one with it. For `since`
    /// see [`Flip`].
    pub(crate) fn expect_free_names(&self, diffs: &[StepDiffs], info: &StepInfo, since: &[SheetStep], what: &str) -> Result<()> {
        let (undo, changes) = (info.done, changes_of(diffs));
        if changes.is_empty() {
            return Ok(());
        }
        let tabs = self.sheets().tabs();
        let mut names: Names = tabs.iter().map(|(sheet, name, _)| (*sheet, Some(name.clone()))).collect();
        for change in in_order(&changes, undo) {
            for Changed { sheet, is, .. } in play(&mut names, std::slice::from_ref(change), undo) {
                let Some(Some(is)) = is else { continue };
                let other = names.iter().find(|(id, called)| **id != sheet && called.as_ref().is_some_and(|called| same(called, &is)));
                if let Some((other, Some(called))) = other {
                    let hidden = tabs.iter().any(|(id, _, hidden)| id == other && *hidden);
                    bail!(Conflict::values(format!("{what}: {}", self.how_to_free(*other, called, hidden, info, since)?)));
                }
            }
        }
        Ok(())
    }

    /// The sheet that has the name which another one is to get back, and what to do about it. Renaming it by hand
    /// frees the name too. But then all that says the name goes along, also what waits for the other sheet.
    fn how_to_free(&self, sheet: u32, name: &str, hidden: bool, info: &StepInfo, since: &[SheetStep]) -> Result<String> {
        // It can have come back with a step that was undone since: that one is redone.
        for step in since.iter().rev().filter(|step| step.step != info.step && step.turned_since(info.last)) {
            let changes = self.diffs_of(step.step)?.map(|diffs| changes_of(&diffs)).unwrap_or_default();
            let gives = |change: &StepSheet| match change {
                StepSheet::Removed { sheet: id, name: called } | StepSheet::Renamed { sheet: id, from: called, .. } if !step.done => *id == sheet && same(called, name),
                StepSheet::Added { sheet: id, .. } | StepSheet::Copied { sheet: id, .. } | StepSheet::Renamed { sheet: id, .. } if step.done => *id == sheet,
                _ => false,
            };
            if !changes.iter().any(gives) {
                continue;
            }
            if !step.done {
                let rename = if hidden { "show the sheet and rename it" } else { "rename the sheet" };
                return Ok(format!("there is a sheet called “{name}” again. Redo “{}” first. If you {rename} by hand instead, formulas that read “{name}” now go on reading it.", step.label));
            }
            break;
        }
        let new = format!("there is a new sheet called “{name}”.");
        let mut gave = None;
        for step in sheet_steps(&self.conn, 0)?.into_iter().rev() {
            if !step.done || !(step.foot.tabs.contains(&sheet) || step.foot.settings.contains(&sheet)) {
                continue;
            }
            let changes = self.diffs_of(step.step)?.map(|diffs| changes_of(&diffs)).unwrap_or_default();
            let gives = changes.iter().any(|change| match change {
                StepSheet::Added { sheet: id, name: called } | StepSheet::Renamed { sheet: id, to: called, .. } => *id == sheet && same(called, name),
                // No later step gave it another name, so it has the one that it got then.
                StepSheet::Copied { sheet: id, .. } => *id == sheet,
                StepSheet::Removed { .. } => false,
            });
            if gives {
                gave = Some(step).filter(|step| !step.blocked);
                break;
            }
        }
        Ok(match gave {
            Some(step) => {
                let rename = if hidden { "show the sheet and rename it" } else { "rename the sheet" };
                format!("{new} Undo “{}” first. If you {rename} by hand instead, formulas that read “{name}” now go on reading it.", step.label)
            }
            None => {
                let rename = if hidden { "Show it and rename it" } else { "Rename it" };
                format!("{new} {rename}, and try again. Formulas that read “{name}” now go on reading it.")
            }
        })
    }

    /// What goes along with each name that undoing or redoing a step gives a sheet, in the order of the step.
    /// Refused when nothing tells it.
    pub(crate) fn goes_along<'f>(&self, flip: &Flip, foot: &'f Footprint) -> Result<Vec<Along<'f>>> {
        let changes = changes_of(flip.diffs);
        self.expect_readers_known(flip, &changes)?;
        let renames = renames(&changes, flip.undo());
        if renames.is_empty() {
            return Ok(Vec::new());
        }
        let kept = flip.ours() && (foot.called.is_empty() || foot.called.len() == renames.len());
        let gone = if kept && !renames.iter().any(|r| r.added) { Gone::default() } else { Log::new(self, flip)?.whole()?.gone(flip.info.last) };
        let own: BTreeSet<u32> = self.sheets().every_sheet().into_iter().filter(|(_, name)| name.starts_with("_rf_")).map(|(sheet, _)| sheet).collect();
        let each = renames.iter().enumerate().map(|(n, rename)| match rename.added {
            true if flip.undo() => self.goes_with_its_first_name(flip, rename, &gone),
            true => self.goes_with_a_new_sheet(flip, rename, &gone, kept),
            false if kept => foot.called.get(n).map_or(Ok(Along::References), |given| self.goes_but(flip, rename, given, &own)),
            false => self.goes_as_before(flip, rename, &gone),
        });
        each.collect()
    }

    /// What reads a sheet waits for it when it is deleted. Another sheet that has the name for a time is read
    /// instead, and what reads it follows its cells. When that one goes too, all of this waits on, and so does
    /// what read only the second sheet, under the same name. The first sheet cannot come back then.
    fn expect_readers_known(&self, flip: &Flip, changes: &[StepSheet]) -> Result<()> {
        let brings = |change: &StepSheet| match change {
            StepSheet::Removed { .. } => flip.undo(),
            StepSheet::Added { .. } | StepSheet::Copied { .. } => !flip.undo(),
            StepSheet::Renamed { .. } => false,
        };
        if !changes.iter().any(brings) {
            return Ok(());
        }
        let log = Log::new(self, flip)?;
        for (sheet, then) in log.comes() {
            let Some(Some(name)) = then.get(&sheet) else { continue };
            let mut others = log.went_as(name, flip.info.last);
            others.remove(&sheet);
            if others.is_empty() || !self.says(name)? {
                continue;
            }
            for other in flip.others().filter(|o| o.turned_since(flip.info.last)) {
                let went_along = !other.foot.moved.is_disjoint(&others) || {
                    let changes = self.diffs_of(other.step)?.map(|diffs| changes_of(&diffs)).unwrap_or_default();
                    renames(&changes, !other.done).iter().any(|r| !r.added && others.contains(&r.sheet) && same(r.gets, name))
                };
                if went_along {
                    bail!(Conflict::values(format!("{}: another sheet was called “{name}” since (“{}”), and formulas that read “{name}” may mean that one; nothing was changed", flip.what, other.label)));
                }
                // What was written while it had the name reads that one too.
                let then = log.past.at(other.flips.last().copied().unwrap_or(other.step));
                if called(then, name).is_some_and(|sheet| others.contains(&sheet)) && self.wrote(other, name)? {
                    bail!(Conflict::values(format!("{}: formulas that read “{name}” were written since (“{}”), when another sheet was called that; nothing was changed", flip.what, other.label)));
                }
            }
        }
        Ok(())
    }

    /// All but what the step kept. Refused when that was changed since.
    fn goes_but<'f>(&self, flip: &Flip, rename: &Rename, given: &'f NameGiven, own: &BTreeSet<u32>) -> Result<Along<'f>> {
        if given.is_empty() {
            return Ok(Along::References);
        }
        let held = Held::new(given, own);
        for other in flip.others().filter(|o| o.turned_since(flip.info.last)) {
            if held.changed_by(other, self.diffs_of(other.step)?.as_deref()) {
                let (what, loses) = (flip.what, rename.loses);
                bail!(Conflict::values(format!("{what}: formulas that read “{loses}” were changed since (“{}”); nothing was changed", other.label)));
            }
        }
        Ok(Along::But(given))
    }

    /// For a step that an earlier version made or turned last. It kept nothing, and let all go along.
    fn goes_as_before(&self, flip: &Flip, rename: &Rename, gone: &Gone) -> Result<Along<'static>> {
        let was = gone.was(rename.loses, rename.sheet);
        if was != Was::No && (self.brings(flip, rename.loses) || self.says(rename.loses)?) {
            return self.cannot_tell(flip, rename, was, rename.loses);
        }
        Ok(Along::References)
    }

    /// The sheet goes next, and what reads it goes on saying its name. But as long as the sheet had the name
    /// that the step gave it first, it was also read by what waited for another one with that. An earlier
    /// version adds every sheet as `Sheet1` or the like, and renames it then. That goes back to the first name
    /// when nothing else can say the next one.
    fn goes_with_its_first_name(&self, flip: &Flip, rename: &Rename, gone: &Gone) -> Result<Along<'static>> {
        let first = gone.was(rename.gets, rename.sheet);
        if first == Was::No {
            return Ok(Along::Nothing);
        }
        let here = |o: &SheetStep| o.step == flip.info.step || o.turned_since(flip.info.last);
        let written = flip.since.iter().any(|o| here(o) && (o.foot.formulas || o.foot.names));
        if !written && gone.was(rename.loses, rename.sheet) == Was::No {
            return Ok(Along::References);
        }
        if self.says(rename.loses)? {
            return self.cannot_tell(flip, rename, first, rename.gets);
        }
        Ok(Along::Nothing)
    }

    /// Redo has just brought the sheet with the name that the step gave it first. What says that name now means
    /// another sheet, but for the formulas that the step wrote itself before the sheet got the next one.
    fn goes_with_a_new_sheet(&self, flip: &Flip, rename: &Rename, gone: &Gone, kept: bool) -> Result<Along<'static>> {
        let was = gone.was(rename.loses, rename.sheet);
        // An earlier version let all go along when it undid the step.
        if !kept && was == Was::No {
            return Ok(Along::References);
        }
        let brings = self.brings(flip, rename.loses);
        if (brings || !kept) && self.says(rename.loses)? {
            return self.cannot_tell(flip, rename, was, rename.loses);
        }
        Ok(if brings { Along::References } else { Along::Nothing })
    }

    fn cannot_tell(&self, flip: &Flip, rename: &Rename, was: Was, name: &str) -> Result<Along<'static>> {
        let was = if was == Was::Yes { "there was" } else { "there may have been" };
        let by_hand = match (rename.added, flip.undo()) {
            (true, true) => "Delete the sheet by hand, and check these formulas.",
            (true, false) => "Add the sheet by hand, and check these formulas.",
            (false, _) => "Rename the sheet by hand, and check these formulas: they go with it.",
        };
        bail!(Conflict::values(format!("{}: {was} another sheet called “{name}” before, and formulas that read “{}” may mean that one. {by_hand}", flip.what, rename.loses)))
    }

    /// Whether the last turn of a step wrote a formula or a name that says the name of a sheet.
    fn wrote(&self, step: &SheetStep, name: &str) -> Result<bool> {
        if !step.foot.formulas && !step.foot.names {
            return Ok(false);
        }
        let Some(diffs) = self.diffs_of(step.step)? else { return Ok(true) };
        let texts: Vec<String> = {
            let sheets = self.sheets();
            diffs.iter().flat_map(|d| sheets.step_formulas(d, !step.done)).map(|f| f.text).collect()
        };
        if texts.iter().any(|text| names(text, name)) {
            return Ok(true);
        }
        let slots: BTreeSet<u32> = texts.iter().filter_map(|text| slot_in(text)).collect();
        let reads = |text: &str| sheets_named(text).iter().any(|(first, _)| same(first, name));
        Ok(!slots.is_empty() && storage::table_cells(&self.conn)?.iter().any(|c| slots.contains(&c.slot) && reads(&c.formula)))
    }

    /// Whether a formula or a name that the step brings back says the name of a sheet.
    fn brings(&self, flip: &Flip, name: &str) -> bool {
        let sheets = self.sheets();
        flip.diffs.iter().any(|d| sheets.step_formulas(d, flip.undo()).iter().any(|f| names(&f.text, name)))
    }

    /// Whether a formula or a name that is there says the name of a sheet. No sheet can be deleted while a
    /// formula over Tables reads a single cell of it. So only one with a range can wait, or one that became a
    /// formula over Tables when the sheet of a Table got the name.
    fn says(&self, name: &str) -> Result<bool> {
        if self.sheets().any_formula(|text| names(text, name)) {
            return Ok(true);
        }
        let sheet = self.sheets().every_sheet().into_iter().find(|(_, called)| same(called, name)).map(|(sheet, _)| sheet);
        let of_a_table = match sheet {
            Some(sheet) => crate::sheettables::has_tables(&self.conn, sheet)?,
            None => false,
        };
        let says = |text: &str| ranges_of(text).iter().any(|r| same(&r.sheet, name)) || of_a_table && cells_read(text).iter().any(|c| same(&c.sheet, name));
        Ok(storage::table_cells(&self.conn)?.iter().any(|c| self.stands(c.slot) && says(&c.formula)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheets(names: &[(u32, &str)]) -> Names {
        names.iter().map(|(sheet, name)| (*sheet, Some(name.to_string()))).collect()
    }

    fn added(sheet: u32, name: &str) -> StepSheet {
        StepSheet::Added { sheet, name: name.into() }
    }

    fn removed(sheet: u32, name: &str) -> StepSheet {
        StepSheet::Removed { sheet, name: name.into() }
    }

    fn renamed(sheet: u32, from: &str, to: &str) -> StepSheet {
        StepSheet::Renamed { sheet, from: from.into(), to: to.into() }
    }

    type Made = (SheetStep, Option<Vec<StepSheet>>);

    /// A step that did this to the sheets, with the revisions that made and turned it. Those of an earlier
    /// version are in `earlier` too.
    fn step(changes: &[StepSheet], flips: &[u64], earlier: &[u64]) -> Made {
        let mut foot = Footprint::default();
        let mut last = None;
        for revision in flips.iter().filter(|at| !earlier.contains(at)) {
            foot.turned(last, *revision, Vec::new());
            last = Some(*revision);
        }
        let done = flips.len() % 2 == 1;
        (SheetStep { step: flips[0], label: "a change".into(), foot, done, blocked: false, flips: flips.to_vec() }, Some(changes.to_vec()))
    }

    /// One that keeps nothing. It added or removed the sheet.
    fn unsure(sheet: u32, at: u64) -> Made {
        let (mut made, _) = step(&[], &[at], &[]);
        made.foot.tabs.insert(sheet);
        (SheetStep { blocked: true, ..made }, None)
    }

    fn past(now: &[(u32, &str)], steps: &[Made]) -> Past {
        past_since(now, 0, steps)
    }

    fn past_since(now: &[(u32, &str)], revision: u64, steps: &[Made]) -> Past {
        Past::new(sheets(now), revision, steps.iter().map(|(step, changes)| (step, changes.clone())).collect())
    }

    /// The sheet that a text reads which says `name`, was right at `at`, and comes back with a step that did
    /// nothing to the sheets, and what that sheet is called.
    fn read(past: &Past, name: &str, at: u64, over: bool, follows: Follows) -> Result<Option<(u32, String)>, String> {
        let says = Says { name: name.to_lowercase(), when: (at, false), over, follows };
        let read = past.reads(&says, name, (past.at(at), &past.now), 99, |at| Ok(past.gone(at)), "formulas read").unwrap();
        read.map(|read| read.map(|read| (read.sheet, read.called)))
    }

    #[track_caller]
    fn is(past: &Past, name: &str, at: u64, over: bool, follows: Follows, sheet: u32, called: &str) {
        assert_eq!(read(past, name, at, over, follows), Ok(Some((sheet, called.to_string()))));
    }

    #[track_caller]
    fn refused(past: &Past, name: &str, at: u64, over: bool, follows: Follows, why: &str) {
        let said = read(past, name, at, over, follows);
        assert!(said.as_ref().is_err_and(|said| said.contains(why)), "{said:?} and not: {why}");
    }

    const NO: Follows = Follows::No;
    /// What was typed over on the sheet 9.
    const ENTRY: Follows = Follows::With(9);
    const LEFT: Follows = Follows::Left;

    #[test]
    fn a_step_is_played_both_ways() {
        let changes = [removed(1, "Report"), added(3, "Sheet1"), renamed(3, "Sheet1", "Report"), StepSheet::Copied { sheet: 4, of: 3 }];
        let mut names = sheets(&[(1, "Report"), (2, "Plan")]);
        play(&mut names, &changes, false);
        assert_eq!(names, sheets(&[(2, "Plan"), (3, "Report"), (4, "Report (1)")]));
        let went: Vec<u32> = play(&mut names, &changes, true).into_iter().filter(|c| c.is.is_none()).map(|c| c.sheet).collect();
        assert_eq!(names, sheets(&[(1, "Report"), (2, "Plan")]));
        assert_eq!(went, [4, 3]);
    }

    /// The step of a copy does not say what it was called. That follows from the names of that time.
    #[test]
    fn what_a_copy_was_called() {
        let copy = |flips: &[u64]| step(&[StepSheet::Copied { sheet: 4, of: 2 }], flips, &[]);
        // Undone and redone. Before that a sheet was deleted, and the one that was copied got another name.
        let copied = past(&[(2, "Report"), (4, "Report (1)")], &[copy(&[2, 5, 6]), step(&[removed(1, "Report")], &[3], &[]), step(&[renamed(2, "Plan", "Report")], &[4], &[])]);
        assert_eq!(copied.at(1), &sheets(&[(1, "Report"), (2, "Plan")]));
        assert_eq!(copied.at(2), &sheets(&[(1, "Report"), (2, "Plan"), (4, "Plan (1)")]));
        assert_eq!(copied.at(4), &sheets(&[(2, "Report"), (4, "Plan (1)")]));
        assert_eq!(copied.at(5), &sheets(&[(2, "Report")]));
        assert!(copied.gone(2).names.is_empty());
        assert_eq!(copied.gone(5).names, [(4, Some("Plan (1)".to_string())), (1, Some("Report".to_string()))], "the last one first");
        assert_eq!(copied.gone(6).names, [(1, Some("Report".to_string()))]);

        // What read it reads it again. But not another sheet, which came back with this name meanwhile.
        let again = past(&[(2, "Plan"), (4, "Plan (1)")], &[copy(&[2, 4, 5])]);
        is(&again, "Plan (1)", 3, false, NO, 4, "Plan (1)");
        let other = past(&[(2, "Plan"), (4, "Plan (2)"), (7, "Plan (1)")], &[step(&[removed(7, "Plan (1)")], &[1, 5], &[]), copy(&[2, 4, 6])]);
        refused(&other, "Plan (1)", 3, false, NO, "there is a new sheet called “Plan (1)”");

        // It was made before the first step that is looked at.
        let late = past_since(&[(2, "Plan"), (8, "Plan (1)")], 2, &[copy(&[2, 4]), step(&[added(8, "Plan (1)")], &[5], &[])]);
        assert_eq!(late.at(3).get(&4), Some(&None));
        refused(&late, "Plan (1)", 3, false, NO, "nothing tells which sheet that was");
        // A step came between that keeps nothing. Its sheet may have had that name.
        let unknown = past(&[(2, "Plan"), (8, "Plan (1)")], &[copy(&[2, 4]), unsure(8, 3)]);
        assert_eq!(unknown.at(3).get(&4), Some(&None));
        let known = past(&[(2, "Plan"), (8, "Sales")], &[copy(&[2, 4]), unsure(8, 3)]);
        assert_eq!(known.at(3).get(&4), Some(&Some("Plan (1)".to_string())));
    }

    /// What does not follow reads the sheet with its name, if that is the one from before.
    #[test]
    fn a_text_that_stood_still() {
        let all = past(&[(1, "Report"), (2, "Plan")], &[]);
        is(&all, "report", 5, true, NO, 1, "Report");
        assert_eq!(read(&all, "Nowhere", 5, true, NO), Ok(None), "it names no sheet, as before");

        let other = past(&[(1, "Old"), (2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[6], &[])]);
        refused(&other, "Report", 5, false, NO, "“Report” is called “Old” now, and formulas read it");
        refused(&other, "Old", 5, false, NO, "there is a new sheet called “Old”, and formulas read the one from before");
        // Undone, by any version, or renamed once more.
        let back = past(&[(1, "Report"), (2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[6, 7], &[6, 7])]);
        is(&back, "Report", 5, false, NO, 1, "Report");
        let back = past(&[(1, "Report")], &[step(&[renamed(1, "Report", "Old")], &[6], &[]), step(&[renamed(1, "Old", "Report")], &[7], &[])]);
        is(&back, "Report", 5, false, NO, 1, "Report");

        // Deleted: a plain formula keeps the name, one over Tables has an error in its place.
        let gone = past(&[(2, "Plan")], &[step(&[removed(1, "Report")], &[6], &[])]);
        is(&gone, "Report", 5, false, NO, 1, "Report");
        refused(&gone, "Report", 5, true, NO, "“Report” was deleted since, and formulas read it");
        let new = past(&[(2, "Plan"), (3, "Report")], &[step(&[removed(1, "Report")], &[6], &[]), step(&[added(3, "Report")], &[7], &[])]);
        refused(&new, "Report", 5, false, NO, "there is a new sheet called “Report”");
        // With another name, which the text does not say. It would not find the sheet when that comes back.
        let gone = past(&[(2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[6], &[]), step(&[removed(1, "Old")], &[7], &[])]);
        refused(&gone, "Report", 5, false, NO, "“Report” was deleted since, and formulas read it");
    }

    /// The sheet was away when the text was right.
    #[test]
    fn a_text_that_waited_for_a_sheet() {
        let back = past(&[(1, "Report"), (5, "Calc")], &[step(&[removed(5, "Calc")], &[2, 6], &[])]);
        is(&back, "Calc", 4, false, NO, 5, "Calc");
        let new = past(&[(1, "Report"), (6, "Calc")], &[step(&[removed(5, "Calc")], &[2], &[]), step(&[added(6, "Calc")], &[6], &[])]);
        refused(&new, "Calc", 4, false, NO, "there is a new sheet called “Calc”");
        // Another one that came back got the name.
        let other = past(&[(1, "Report"), (5, "Calc")], &[step(&[removed(5, "Other")], &[2, 6], &[]), step(&[renamed(5, "Other", "Calc")], &[7], &[])]);
        refused(&other, "Calc", 4, false, NO, "there is a new sheet called “Calc”");
        // Or it is there since a step that keeps nothing. One that only added a sheet changed no other.
        let unknown = past(&[(1, "Report"), (5, "Calc")], &[unsure(5, 7)]);
        refused(&unknown, "Calc", 4, false, NO, "“Calc” was changed since (“a change”)");
        is(&unknown, "Report", 4, false, NO, 1, "Report");
        assert_eq!(read(&unknown, "Nowhere", 4, false, NO), Ok(None));
        refused(&past(&[(1, "Report")], &[unsure(5, 7)]), "Calc", 4, false, NO, "“Calc” was changed since (“a change”)");
    }

    /// The sheet engine keeps what was typed over with the other formulas of its sheet, where it says the new
    /// names of sheets.
    #[test]
    fn a_text_that_follows_the_names_of_sheets() {
        let other = past(&[(1, "Old"), (2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[6], &[])]);
        is(&other, "Old", 5, false, ENTRY, 1, "Old");
        is(&other, "Plan", 5, false, ENTRY, 2, "Plan");
        // Two names in a ring.
        let ring = past(&[(1, "Tmp"), (2, "Report")], &[step(&[renamed(1, "Report", "Tmp")], &[6], &[]), step(&[renamed(2, "Other", "Report")], &[7], &[])]);
        is(&ring, "Tmp", 5, false, ENTRY, 1, "Tmp");
        is(&ring, "Report", 5, false, ENTRY, 2, "Report");

        // `Report` is deleted, `Other` gets its name, and loses it again.
        let out = || step(&[removed(1, "Report")], &[2], &[]);
        let taken = |flips: &[u64], earlier: &[u64]| step(&[renamed(2, "Other", "Report")], flips, earlier);
        let there = past(&[(2, "Report")], &[out(), taken(&[4], &[])]);
        refused(&there, "Report", 1, false, ENTRY, "formulas read “Report” or “Other”, and nothing tells which");
        refused(&there, "Report", 3, false, ENTRY, "formulas read “Other” or “Report”, and nothing tells which");
        is(&there, "Report", 4, false, ENTRY, 2, "Report");
        // This version leaves what waits for the other one alone when the name is taken back.
        let back = past(&[(2, "Other")], &[out(), taken(&[4, 5], &[])]);
        is(&back, "Other", 3, false, ENTRY, 2, "Other");
        assert_eq!(read(&back, "Report", 3, false, ENTRY), Ok(None));
        // An earlier one does not, and with a step of an earlier one this version cannot tell them apart.
        for earlier in [&[4, 5][..], &[5], &[4]] {
            let back = past(&[(2, "Other")], &[out(), taken(&[4, 5], earlier)]);
            refused(&back, "Other", 3, false, ENTRY, "formulas read “Other” or “Report”");
        }
        let alone = past(&[(2, "Other")], &[taken(&[4, 5], &[4, 5])]);
        is(&alone, "Other", 3, false, ENTRY, 2, "Other");

        // Both of them had the name, one after the other.
        let both = past(&[(2, "Calc")], &[step(&[renamed(1, "Report", "Calc")], &[2], &[]), step(&[removed(1, "Calc")], &[3], &[]), step(&[renamed(2, "Other", "Calc")], &[4], &[])]);
        refused(&both, "Calc", 1, false, ENTRY, "formulas read “Report” or “Other”");
        // Renamed and deleted since.
        let gone = past(&[(2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[3], &[]), step(&[removed(1, "Old")], &[4], &[])]);
        is(&gone, "Old", 2, false, ENTRY, 1, "Old");
        refused(&gone, "Old", 2, true, Follows::Cells, "“Old” was deleted since");
    }

    /// The sheet with the text was away itself while the other one got its name.
    #[test]
    fn a_text_on_a_sheet_that_was_away() {
        let past = past(&[(1, "Report"), (9, "Front")], &[step(&[renamed(1, "Report", "Old")], &[2, 4], &[]), step(&[removed(9, "Front")], &[3, 6], &[])]);
        refused(&past, "Old", 1, false, ENTRY, "“Old” is called “Report” now");
        assert_eq!(read(&past, "Old", 1, false, Follows::With(8)), Ok(None));
    }

    /// An earlier version adds a sheet as `Sheet1` and renames it in the same step. Undone here, what reads the
    /// sheet goes on saying its name.
    #[test]
    fn a_sheet_that_was_added_with_another_name_first() {
        let new = |first: &str, flips: &[u64], earlier: &[u64]| step(&[added(3, first), renamed(3, first, "Plan")], flips, earlier);
        let out = || step(&[removed(1, "Plan")], &[3, 6], &[3]);
        let back = past(&[(1, "Plan"), (2, "Front")], &[out(), new("Sheet1", &[4, 5], &[4])]);
        for (over, follows) in [(false, ENTRY), (true, Follows::Cells), (true, LEFT)] {
            is(&back, "Plan", 2, over, follows, 1, "Plan");
        }
        // There had been a `Sheet1`, and nothing tells which of the two it was.
        let old = || step(&[removed(7, "Sheet1")], &[1], &[1]);
        let back = past(&[(1, "Plan"), (2, "Front")], &[old(), out(), new("Sheet1", &[4, 5], &[4])]);
        refused(&back, "Plan", 2, false, ENTRY, "formulas read “Plan” or “Sheet1”, and nothing tells which");
        // What was written since means the new one, also after it went and came again here.
        let there = past(&[(2, "Front"), (3, "Plan")], &[old(), new("Sheet1", &[4, 6, 7], &[4])]);
        is(&there, "Plan", 5, false, ENTRY, 3, "Plan");
        // It waited for `Sheet1`, or says a name that this one never had.
        let gone = past(&[(2, "Front")], &[old(), new("Sheet1", &[4, 5], &[4])]);
        is(&gone, "Sheet1", 2, false, ENTRY, 7, "Sheet1");
        refused(&gone, "Plan", 2, false, ENTRY, "“Plan” was deleted since, and formulas read it");
    }

    /// An earlier version rewrote some of these, and this one rewrites none.
    #[test]
    fn a_text_of_which_nothing_tells_whether_it_followed() {
        let other = |earlier: &[u64]| past(&[(1, "Old"), (2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[6], earlier)]);
        for name in ["Report", "Old"] {
            is(&other(&[6]), name, 5, true, LEFT, 1, "Old");
        }
        is(&other(&[]), "Report", 5, true, LEFT, 1, "Old");
        refused(&other(&[]), "Old", 5, true, LEFT, "there is a new sheet called “Old”");

        // The names of a deleted sheet. They can wait for one that is gone.
        let gone = past(&[(2, "Plan")], &[step(&[renamed(1, "Report", "Old")], &[6], &[]), step(&[removed(1, "Old")], &[7], &[])]);
        refused(&gone, "Report", 5, true, LEFT, "“Report” was deleted since");
        is(&gone, "Report", 5, false, LEFT, 1, "Old");
        // `Plan` got the name of the one that went, and this version took that back.
        let taken = past(&[(2, "Plan")], &[step(&[removed(1, "Report")], &[3], &[3]), step(&[renamed(2, "Plan", "Report")], &[5, 7], &[5])]);
        refused(&taken, "Report", 4, false, LEFT, "formulas read “Plan” or “Report”");
        is(&taken, "Plan", 4, false, LEFT, 2, "Plan");
    }

    #[test]
    fn what_is_known_of_the_sheets_that_are_gone() {
        let steps = || [step(&[removed(1, "Report")], &[3], &[]), step(&[removed(7, "Plan (1)")], &[4], &[])];
        let gone = past(&[(2, "Report")], &steps()).gone(5);
        assert!(gone.was("report", 2) == Was::Yes);
        assert!(gone.was("Report", 1) == Was::No);
        assert!(gone.was("Report (1)", 2) == Was::No);
        let [one, other] = steps();
        let unknown = past(&[(2, "Report")], &[one, other, unsure(8, 5)]);
        assert!(unknown.gone(4).was("Plan", 2) == Was::No);
        assert!(unknown.gone(5).was("Plan", 2) == Was::Perhaps, "the step does not say what it took away");
        assert!(past(&[(2, "Report"), (8, "Sales")], &[unsure(8, 5)]).gone(5).was("Plan", 2) == Was::No);
    }

    #[test]
    fn a_formula_names_a_sheet() {
        assert!(names("Report!R1C1*2", "report"));
        assert!(names("SUM(Report:Other!R1C1)", "Other"));
        assert!(!names("SUM(Reports!R1C1)", "Report"));
        assert!(!names("\"Report!\"&R1C1", "Report"));
    }
}
