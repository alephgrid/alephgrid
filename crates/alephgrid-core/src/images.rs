//! Pictures on a sheet: floating over the cells at an anchor cell, or inside one cell. The
//! file itself is kept in the workbook, once for each different file, and a sheet says where
//! it stands. There is no way to name an address: a picture is always bytes somebody gave.

use anyhow::{bail, Result};
use duckdb::OptionalExt;
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::sheetfollow::{line_after, SheetThing};
use crate::sheets::{MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::Reader;

/// The largest file.
pub const MAX_IMAGE_BYTES: usize = 5 << 20;
/// All files of a workbook together.
const MAX_ALL_BYTES: u64 = 100 << 20;
const MAX_IMAGES: usize = 200;
const SIDES: std::ops::RangeInclusive<u32> = 8..=4_000;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _rf_images (file VARCHAR PRIMARY KEY, kind VARCHAR NOT NULL, bytes BLOB NOT NULL);";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetImage {
    /// Unique within the sheet.
    pub image: String,
    /// The file it shows (see `image_data`).
    pub file: String,
    pub row: u32,
    pub column: u32,
    /// The size in grid pixels. Inside a cell the cell's size counts instead.
    pub width: u32,
    pub height: u32,
    /// What it shows, for people who cannot see it.
    pub alt: String,
    pub in_cell: bool,
}

/// Where a picture goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ImagePlace {
    pub row: u32,
    pub column: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub alt: String,
    #[serde(default)]
    pub in_cell: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetImages {
    pub images: Vec<SheetImage>,
}

impl SheetThing for SheetImages {
    const KEY: &'static str = "sheet_images";
    const NAME: &'static str = "pictures";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.images.clone();
        self.images.retain_mut(|p| {
            let in_cell = p.in_cell;
            let at = if line.rows { &mut p.row } else { &mut p.column };
            match line_after(*at, line) {
                Some(to) => *at = to,
                // One in a cell goes with the cell; a floating one stands where the cells were.
                None if in_cell => return false,
                None => *at = line.at as u32 - 1,
            }
            true
        });
        before != self.images
    }
}

/// The kind of a picture by its first bytes. SVG is not among them: it can hold scripts.
pub fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

fn check(place: &ImagePlace) -> Result<()> {
    if place.row >= MAX_ROWS || place.column >= MAX_COLUMNS {
        bail!("the cell is outside the sheet");
    }
    if !SIDES.contains(&place.width) || !SIDES.contains(&place.height) {
        bail!("a picture is {} to {} pixels wide and high", SIDES.start(), SIDES.end());
    }
    if place.alt.chars().count() > 500 {
        bail!("a description takes at most 500 characters");
    }
    Ok(())
}

impl Workbook {
    /// Put a picture on a sheet.
    pub fn add_image(&mut self, sheet: u32, bytes: &[u8], place: ImagePlace) -> Result<SheetImage> {
        check(&place)?;
        let Some(kind) = image_kind(bytes) else { bail!("pictures are PNG, JPEG, GIF or WebP files") };
        if bytes.len() > MAX_IMAGE_BYTES {
            bail!("a picture takes at most {} MB", MAX_IMAGE_BYTES >> 20);
        }
        self.expect_objects_open(sheet)?;
        let mut all: SheetImages = self.thing(sheet)?;
        if all.images.len() >= MAX_IMAGES {
            bail!("a sheet holds at most {MAX_IMAGES} pictures");
        }
        let file: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        let next = (1..).map(|i| format!("p{i}")).find(|id| all.images.iter().all(|p| p.image != *id)).unwrap_or_default();
        let made = SheetImage { image: next, file: file.clone(), row: place.row, column: place.column, width: place.width, height: place.height, alt: place.alt.trim().to_string(), in_cell: place.in_cell };
        all.images.push(made.clone());
        self.mutating(SheetImages::KEY, None, |wb| {
            wb.conn.execute_batch(SCHEMA)?;
            let known: i64 = wb.conn.query_row("SELECT count(*) FROM _rf_images WHERE file = ?", [&file], |r| r.get(0))?;
            if known == 0 {
                let held: i64 = wb.conn.query_row("SELECT coalesce(sum(octet_length(bytes)), 0)::BIGINT FROM _rf_images", [], |r| r.get(0))?;
                if held as u64 + bytes.len() as u64 > MAX_ALL_BYTES {
                    bail!("the pictures of a workbook take at most {} MB together", MAX_ALL_BYTES >> 20);
                }
                wb.conn.execute("INSERT INTO _rf_images VALUES (?, ?, ?)", duckdb::params![file, kind, bytes])?;
            }
            wb.put_thing(sheet, &all)
        })?;
        Ok(made)
    }

    /// Move, size or describe a picture; `None` takes it off. Its file stays, for undo.
    pub fn set_image(&mut self, sheet: u32, image: &str, place: Option<ImagePlace>) -> Result<()> {
        let mut all: SheetImages = self.thing(sheet)?;
        let Some(at) = all.images.iter().position(|p| p.image == image) else { bail!("the picture is not on this sheet any more") };
        match place {
            None => { all.images.remove(at); }
            Some(p) => {
                check(&p)?;
                let old = &mut all.images[at];
                *old = SheetImage { image: old.image.clone(), file: old.file.clone(), row: p.row, column: p.column, width: p.width, height: p.height, alt: p.alt.trim().to_string(), in_cell: p.in_cell };
            }
        }
        self.expect_objects_open(sheet)?;
        self.put_thing(sheet, &all)
    }
}

impl Reader {
    pub fn images(&self, sheet: u32) -> Result<Vec<SheetImage>> {
        Ok(self.thing::<SheetImages>(sheet)?.images)
    }

    /// The kind and the bytes of a picture's file.
    pub fn image_data(&self, file: &str) -> Result<(String, Vec<u8>)> {
        let exists: i64 = self.conn.query_row("SELECT count(*) FROM duckdb_tables() WHERE table_name = '_rf_images' AND database_name = current_database()", [], |r| r.get(0))?;
        let found = if exists == 0 { None } else {
            self.conn.query_row("SELECT kind, bytes FROM _rf_images WHERE file = ?", [file], |r| Ok((r.get(0)?, r.get(1)?))).optional()?
        };
        match found {
            Some(f) => Ok(f),
            None => bail!("the picture was not found"),
        }
    }
}
