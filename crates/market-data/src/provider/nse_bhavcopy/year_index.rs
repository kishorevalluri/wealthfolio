//! A year of cached day files turned around: each ISIN's rows for the year in
//! one place, so pricing a share over years reads its own rows instead of
//! unzipping and parsing every day file of the range again.
//!
//! Without it, each share's first sync parsed every cached file of its range
//! (about 250 a year): with years of history and dozens of shares, the first
//! sync after an import kept a core busy for hours. The index is built once per
//! year from the files on disk, kept in memory compressed (a few MB a year),
//! and dropped after a while unused. Days it doesn't cover (files that arrived
//! after it was built, files without an ISIN column) are read as before.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::str::FromStr;

use chrono::NaiveDate;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use rust_decimal::Decimal;

use super::{DayFile, DayRow};

/// One ISIN's row on a day, with its series rank.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct IndexedRow {
    pub rank: u8,
    pub row: DayRow,
}

/// A year of day files by ISIN.
#[derive(Debug, Default)]
pub(super) struct YearIndex {
    /// Days with a file the index was built from.
    pub files: HashSet<NaiveDate>,
    /// Days known to have no file (`.none` markers).
    pub holidays: HashSet<NaiveDate>,
    /// Days whose file has no ISIN column: these are read file by file.
    pub without_isin: HashSet<NaiveDate>,
    /// Days whose file couldn't be read. Not counted as new days, so one bad
    /// file doesn't rebuild the year on every sync; read file by file.
    pub failed: HashSet<NaiveDate>,
    /// Compressed rows of each ISIN, by ISIN (sorted, so one issuer's ISINs
    /// sit together).
    blocks: BTreeMap<String, Vec<u8>>,
}

/// The `.zip` and `.none` entries of a year's cache folder, by day.
pub(super) fn year_entries(root: &Path, year: i32) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
    let mut zips = Vec::new();
    let mut nones = Vec::new();
    let Ok(entries) = std::fs::read_dir(root.join(year.to_string())) else {
        return (zips, nones);
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let Ok(day) = NaiveDate::parse_from_str(stem, "%Y%m%d") else {
            continue;
        };
        match ext {
            "zip" => zips.push(day),
            "none" => nones.push(day),
            _ => {}
        }
    }
    (zips, nones)
}

impl YearIndex {
    /// Builds the index from day files: `read` gives a day's parsed file, or
    /// `None` when it can't be read (that day is then left uncovered).
    pub fn build(
        zips: &[NaiveDate],
        nones: &[NaiveDate],
        mut read: impl FnMut(NaiveDate) -> Option<DayFile>,
    ) -> Self {
        let mut index = YearIndex {
            holidays: nones.iter().copied().collect(),
            ..Default::default()
        };
        let mut text: HashMap<String, String> = HashMap::new();
        for &day in zips {
            let Some(file) = read(day) else {
                index.failed.insert(day);
                continue;
            };
            index.files.insert(day);
            if !file.has_isin {
                index.without_isin.insert(day);
                continue;
            }
            let stamp = day.format("%Y%m%d").to_string();
            for (isin, (rank, row)) in &file.by_isin {
                let lines = text.entry(isin.clone()).or_default();
                write_line(lines, &stamp, *rank, row);
            }
            // A row with a blank ISIN cell (seen on new SME listings) is found
            // by its symbol in the day file, so it is kept by symbol here too.
            for (symbol, (rank, row)) in &file.by_symbol {
                if row.isin.is_none() {
                    let lines = text.entry(symbol_key(symbol)).or_default();
                    write_line(lines, &stamp, *rank, row);
                }
            }
        }
        index.blocks = text
            .into_iter()
            .map(|(isin, lines)| (isin, compress(lines.as_bytes())))
            .collect();
        index
    }

    /// Days on disk the index lacks, and days it has that are no longer on
    /// disk as it knows them (a holiday whose file appeared, a file removed).
    pub fn changes(&self, zips: &[NaiveDate], nones: &[NaiveDate]) -> (usize, usize) {
        let zip_set: HashSet<_> = zips.iter().copied().collect();
        let none_set: HashSet<_> = nones.iter().copied().collect();
        let added = zips
            .iter()
            .filter(|day| !self.files.contains(day) && !self.failed.contains(day))
            .count()
            + nones
                .iter()
                .filter(|day| !self.holidays.contains(day))
                .count();
        let removed = self
            .files
            .iter()
            .filter(|day| !zip_set.contains(day))
            .count()
            + self
                .holidays
                .iter()
                .filter(|day| !none_set.contains(day))
                .count();
        (added, removed)
    }

    /// Whether `day` is answered by the index: a file with ISINs or a holiday.
    pub fn covers(&self, day: NaiveDate) -> bool {
        self.holidays.contains(&day)
            || (self.files.contains(&day) && !self.without_isin.contains(&day))
    }

    /// The rows of `isin` by day.
    pub fn rows(&self, isin: &str) -> HashMap<NaiveDate, IndexedRow> {
        self.blocks
            .get(isin)
            .map(|block| decode(block))
            .unwrap_or_default()
    }

    /// The rows listed under `symbol` with a blank ISIN, by day.
    pub fn rows_without_isin(&self, symbol: &str) -> HashMap<NaiveDate, IndexedRow> {
        self.rows(&symbol_key(symbol))
    }

    /// The rows of the other ISINs of `isin`'s issuer (its first nine
    /// characters: a split renumbers only the rest), by day.
    pub fn issuer_rows(&self, isin: &str) -> Vec<(NaiveDate, IndexedRow)> {
        let Some(issuer) = isin.get(..9) else {
            return Vec::new();
        };
        self.blocks
            .range(issuer.to_string()..)
            .take_while(|(other, _)| other.starts_with(issuer))
            .filter(|(other, _)| other.as_str() != isin)
            .flat_map(|(_, block)| decode(block))
            .collect()
    }

    /// Bytes held, for logs.
    pub fn size(&self) -> usize {
        self.blocks.values().map(Vec::len).sum()
    }
}

/// The key of a symbol's rows without an ISIN. ISINs start with a letter, so
/// the prefix keeps these apart from every issuer's range.
fn symbol_key(symbol: &str) -> String {
    format!("~{symbol}")
}

fn opt(value: Option<Decimal>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn write_line(out: &mut String, stamp: &str, rank: u8, row: &DayRow) {
    use std::fmt::Write as _;
    let _ = writeln!(
        out,
        "{stamp}\t{rank}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        row.symbol,
        row.isin.as_deref().unwrap_or(""),
        opt(row.open),
        opt(row.high),
        opt(row.low),
        row.close,
        opt(row.volume),
    );
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    // Writing to a Vec can't fail.
    let _ = encoder.write_all(bytes);
    encoder.finish().unwrap_or_default()
}

fn decode(block: &[u8]) -> HashMap<NaiveDate, IndexedRow> {
    let mut text = String::new();
    if DeflateDecoder::new(block)
        .read_to_string(&mut text)
        .is_err()
    {
        return HashMap::new();
    }
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<(NaiveDate, IndexedRow)> {
    let mut cells = line.split('\t');
    let day = NaiveDate::parse_from_str(cells.next()?, "%Y%m%d").ok()?;
    let rank = cells.next()?.parse().ok()?;
    let symbol = cells.next()?.to_string();
    let isin = Some(cells.next()?.to_string()).filter(|v| !v.is_empty());
    let mut decimal = || {
        cells
            .next()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| Decimal::from_str(v).ok())
    };
    let open = decimal();
    let high = decimal();
    let low = decimal();
    let close = decimal()?;
    let volume = decimal();
    Some((
        day,
        IndexedRow {
            rank,
            row: DayRow {
                symbol,
                isin,
                open,
                high,
                low,
                close,
                volume,
            },
        },
    ))
}
