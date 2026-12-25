//! NSE bhavcopy provider: end-of-day prices of Indian shares and ETFs from the
//! National Stock Exchange's daily files. No API key or sign-in required.
//!
//! - NSE publishes one file per trading day (the "bhavcopy") with the open,
//!   high, low, close and volume of every security traded that day, delisted
//!   ones included for the days they traded. From 8 July 2024 the file is in
//!   the UDiFF layout; earlier days use the older `cm…bhav.csv` layout, which
//!   has an ISIN column from about 2011.
//! - Prices are as traded, not adjusted for splits or bonuses. The portfolio
//!   engine tells adjusted from unadjusted history around recorded splits, and
//!   bonuses are recorded as buys at price 0, which needs unadjusted prices.
//! - A security is found by ISIN, so a renamed symbol keeps its history, and by
//!   NSE symbol for days without an ISIN column. A split can give a share a new
//!   ISIN with the same issuer code; the symbol bridges those days.
//! - Day files are kept on disk (see [`default_cache_dir`]), so every asset and
//!   every later sync reads a day from NSE once. Weekends are asked for too, as
//!   NSE holds special sessions on some (Budget day, Muhurat trading). A day NSE
//!   answers 404 for is remembered once it is a week old; today's file appears
//!   in the evening.
//! - When NSE has no row for the security in a range it has files for, or
//!   can't be reached at all, the registry falls back to the next provider
//!   (Yahoo). If NSE fails partway through a range, the days read so far are
//!   returned and the next sync asks for the rest again.
//! - A long range is read from a per-year index of the cached files (see
//!   [`year_index`]), so each share reads its own rows rather than every file.

use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc};
use log::{debug, warn};
use reqwest::{Client, StatusCode};
use rust_decimal::Decimal;
use tokio::sync::Mutex;

mod year_index;

use year_index::{year_entries, IndexedRow, YearIndex};

use crate::errors::MarketDataError;
use crate::models::{Coverage, InstrumentKind, ProviderInstrument, Quote, QuoteContext};
use crate::provider::{MarketDataProvider, ProviderCapabilities, RateLimit};

pub const PROVIDER_ID: &str = "NSE_BHAVCOPY";
const CURRENCY: &str = "INR";
const ARCHIVE_HOST: &str = "https://nsearchives.nseindia.com";
/// NSE's archives turn away clients that don't look like a browser.
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Pause between downloads, to stay a polite client of NSE's archives.
const DOWNLOAD_GAP: Duration = Duration::from_millis(250);
/// Attempts per file before a network failure is reported.
const DOWNLOAD_ATTEMPTS: u32 = 3;
/// Parsed day files kept in memory.
const MEMORY_DAYS: usize = 30;
/// A missing file this many days old is a holiday, not a late file.
const SETTLED_AFTER_DAYS: u64 = 7;
/// How long a missing recent file is believed before NSE is asked again.
/// Failed downloads of a settled day before it is taken as a day without a
/// file, so one bad archive date can't stop a share's sync for good.
const SETTLED_FAILURES_ALLOWED: u32 = 3;
const RECENT_MISSING_TTL: Duration = Duration::from_secs(30 * 60);
/// A range with at least this many days in a year reads that year's index
/// instead of its files one by one (an incremental sync of a few days doesn't
/// build one).
const INDEX_MIN_DAYS: i64 = 30;
/// Indexes unused this long are dropped, to give their memory back.
const INDEX_IDLE: Duration = Duration::from_secs(15 * 60);
/// The current year's index is rebuilt once this many day files arrived since
/// it was built; until then the new days are read file by file.
const INDEX_STALE_ENTRIES: usize = 5;
/// Days a latest-quote request looks back for the last trading day.
const LATEST_LOOKBACK_DAYS: u64 = 10;
/// Separates the NSE symbol from the ISIN in a resolved instrument symbol.
pub const SYMBOL_ISIN_SEPARATOR: char = '|';

/// The first day of the UDiFF layout.
fn udiff_start() -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 7, 8).expect("valid date")
}

/// NSE's equity market opened in November 1994.
fn first_trading_day() -> NaiveDate {
    NaiveDate::from_ymd_opt(1994, 11, 3).expect("valid date")
}

/// Today in India, where NSE dates its files.
fn india_today() -> NaiveDate {
    let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).expect("valid offset");
    Utc::now().with_timezone(&ist).date_naive()
}

/// Where day files are cached: `WF_NSE_BHAVCOPY_DIR` if set, else the user's
/// cache folder (`~/Library/Caches` on macOS, `$XDG_CACHE_HOME` or `~/.cache`
/// elsewhere, `%LOCALAPPDATA%` on Windows) under `wealthfolio/nse-bhavcopy`.
/// The research database tool reads and fills the same folder.
pub fn default_cache_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("WF_NSE_BHAVCOPY_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library").join("Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
    };
    // Without a home folder (Android), the system's temporary folder.
    let base = base.unwrap_or_else(std::env::temp_dir);
    Some(base.join("wealthfolio").join("nse-bhavcopy"))
}

// ---------------------------------------------------------------------------
// Day files
// ---------------------------------------------------------------------------

/// One security's prices on a day.
#[derive(Debug, Clone, PartialEq)]
struct DayRow {
    symbol: String,
    isin: Option<String>,
    open: Option<Decimal>,
    high: Option<Decimal>,
    low: Option<Decimal>,
    close: Decimal,
    volume: Option<Decimal>,
}

/// A day file indexed by ISIN and symbol. A security traded in several series
/// on a day keeps its row from the series ranked first by [`series_rank`].
#[derive(Debug, Default)]
struct DayFile {
    has_isin: bool,
    by_isin: HashMap<String, (u8, DayRow)>,
    by_symbol: HashMap<String, (u8, DayRow)>,
}

/// Rolling settlement (EQ) first, then trade-for-trade (BE, BZ) and SME (SM,
/// ST) series; any other series (rights entitlements, bonds) last.
fn series_rank(series: &str) -> u8 {
    match series {
        "EQ" => 0,
        "BE" => 1,
        "BZ" => 2,
        "SM" => 3,
        "ST" => 4,
        "BL" | "BT" => 5,
        _ => 9,
    }
}

/// Series of ordinary shares; other series (bonds, NCDs, rights) never stand
/// in for a share found by symbol.
const MAX_EQUITY_RANK: u8 = 5;

fn keep_best(map: &mut HashMap<String, (u8, DayRow)>, key: String, rank: u8, row: &DayRow) {
    match map.get(&key) {
        Some((existing, _)) if *existing <= rank => {}
        _ => {
            map.insert(key, (rank, row.clone()));
        }
    }
}

/// Split a CSV line, honouring double quotes.
fn split_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut field)),
            _ => field.push(c),
        }
    }
    fields.push(field);
    fields
}

fn parse_decimal(value: &str) -> Option<Decimal> {
    let value = value.trim();
    if value.is_empty() || value == "-" {
        return None;
    }
    Decimal::from_str(value).ok()
}

impl DayFile {
    /// Parse a day file in either layout, finding columns by their headings.
    /// `None` when the headings are not a bhavcopy's.
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let header: Vec<String> = split_csv_line(lines.next()?.trim_start_matches('\u{feff}'))
            .into_iter()
            .map(|h| h.trim().to_ascii_uppercase())
            .collect();
        let find = |names: &[&str]| header.iter().position(|h| names.contains(&h.as_str()));

        let symbol = find(&["SYMBOL", "TCKRSYMB"])?;
        let close = find(&["CLOSE", "CLSPRIC"])?;
        let series = find(&["SERIES", "SCTYSRS"]);
        let isin = find(&["ISIN"]);
        let open = find(&["OPEN", "OPNPRIC"]);
        let high = find(&["HIGH", "HGHPRIC"]);
        let low = find(&["LOW", "LWPRIC"]);
        let volume = find(&["TOTTRDQTY", "TTLTRADGVOL"]);

        let mut file = DayFile {
            has_isin: isin.is_some(),
            ..Default::default()
        };
        for line in lines {
            let fields = split_csv_line(line);
            let cell = |index: Option<usize>| {
                index
                    .and_then(|i| fields.get(i))
                    .map(|v| v.trim())
                    .filter(|v| !v.is_empty())
            };
            let Some(symbol) = cell(Some(symbol)).map(str::to_ascii_uppercase) else {
                continue;
            };
            let Some(close) = cell(Some(close)).and_then(parse_decimal) else {
                continue;
            };
            if close <= Decimal::ZERO {
                continue;
            }
            let row = DayRow {
                isin: cell(isin)
                    .map(str::to_ascii_uppercase)
                    .filter(|v| v.len() == 12),
                symbol,
                open: cell(open).and_then(parse_decimal),
                high: cell(high).and_then(parse_decimal),
                low: cell(low).and_then(parse_decimal),
                close,
                volume: cell(volume).and_then(parse_decimal),
            };
            let rank = series_rank(&cell(series).unwrap_or("EQ").to_ascii_uppercase());
            if let Some(isin) = &row.isin {
                keep_best(&mut file.by_isin, isin.clone(), rank, &row);
            }
            keep_best(&mut file.by_symbol, row.symbol.clone(), rank, &row);
        }
        Some(file)
    }

    /// Read the CSV inside a downloaded zip.
    fn from_zip(bytes: &[u8]) -> Option<Self> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).ok()?;
            if !entry.name().ok()?.to_ascii_lowercase().ends_with(".csv") {
                continue;
            }
            let mut raw = Vec::new();
            entry.read_to_end(&mut raw).ok()?;
            return Self::parse(&String::from_utf8_lossy(&raw));
        }
        None
    }

    /// The security's row: by ISIN where the file has ISINs, else by symbol.
    /// Where the ISIN is missing, a row under the symbol counts only if its
    /// ISIN has the same issuer code (a split can renumber the ISIN, and a
    /// symbol can pass to another company).
    fn find(&self, security: &Security) -> Option<&DayRow> {
        if let Some(isin) = security.isin.as_deref() {
            if self.has_isin {
                if let Some((_, row)) = self.by_isin.get(isin) {
                    return Some(row);
                }
            }
        }
        let symbol = security.symbol.as_deref()?;
        let (rank, row) = self.by_symbol.get(symbol)?;
        if *rank > MAX_EQUITY_RANK {
            return None;
        }
        match (security.isin.as_deref(), row.isin.as_deref()) {
            (Some(wanted), Some(found)) if same_issuer(wanted, found) => Some(row),
            (Some(_), Some(_)) => None,
            _ => Some(row),
        }
    }
}

/// The same issuer and kind of security: an Indian ISIN is `INE`, a 4-character
/// issuer code, a 2-character security type (`01` for shares), a serial and a
/// check digit. A split renumbers the serial only.
fn same_issuer(a: &str, b: &str) -> bool {
    match (a.as_bytes().get(..9), b.as_bytes().get(..9)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// The security asked for
// ---------------------------------------------------------------------------

/// A security as the resolver passes it: `SYMBOL|ISIN`, either part optional.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Security {
    symbol: Option<String>,
    isin: Option<String>,
}

impl Security {
    fn parse(value: &str) -> Option<Self> {
        let (symbol, isin) = match value.split_once(SYMBOL_ISIN_SEPARATOR) {
            Some((symbol, isin)) => (symbol, isin),
            None if crate::resolver::looks_like_isin(value.trim()) => ("", value),
            None => (value, ""),
        };
        let clean = |v: &str| Some(v.trim().to_ascii_uppercase()).filter(|v| !v.is_empty());
        let security = Self {
            symbol: clean(symbol),
            isin: clean(isin).filter(|isin| crate::resolver::looks_like_isin(isin)),
        };
        (security.symbol.is_some() || security.isin.is_some()).then_some(security)
    }
}

fn security_of(instrument: &ProviderInstrument) -> Result<Security, MarketDataError> {
    let ProviderInstrument::EquitySymbol { symbol } = instrument else {
        return Err(MarketDataError::UnsupportedAssetType(format!(
            "{PROVIDER_ID} prices equities only"
        )));
    };
    Security::parse(symbol).ok_or_else(|| MarketDataError::ResolutionFailed {
        provider: PROVIDER_ID.to_string(),
    })
}

fn quote_of(date: NaiveDate, row: &DayRow) -> Quote {
    Quote {
        timestamp: Utc.from_utc_datetime(&date.and_time(NaiveTime::MIN)),
        open: row.open,
        high: row.high,
        low: row.low,
        close: row.close,
        volume: row.volume,
        currency: CURRENCY.to_string(),
        source: PROVIDER_ID.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Fetching and caching day files
// ---------------------------------------------------------------------------

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

fn udiff_url(date: NaiveDate) -> String {
    format!(
        "{ARCHIVE_HOST}/content/cm/BhavCopy_NSE_CM_0_0_0_{}_F_0000.csv.zip",
        date.format("%Y%m%d")
    )
}

fn legacy_url(date: NaiveDate) -> String {
    let month = MONTHS[date.month0() as usize];
    format!(
        "{ARCHIVE_HOST}/content/historical/EQUITIES/{year}/{month}/cm{day:02}{month}{year}bhav.csv.zip",
        year = date.year(),
        day = date.day(),
    )
}

/// The URLs to try for a day, its own layout first.
fn day_urls(date: NaiveDate) -> [String; 2] {
    if date >= udiff_start() {
        [udiff_url(date), legacy_url(date)]
    } else {
        [legacy_url(date), udiff_url(date)]
    }
}

/// Days from `first` to `last`, latest first.
fn days_desc(first: NaiveDate, last: NaiveDate) -> impl Iterator<Item = NaiveDate> {
    let mut day = Some(last);
    std::iter::from_fn(move || {
        let current = day.filter(|d| *d >= first)?;
        day = current.checked_sub_days(Days::new(1));
        Some(current)
    })
}

/// Cached file names: `<root>/<year>/<yyyymmdd>.zip`, and `.none` for a day
/// NSE has no file for.
fn cache_paths(root: &Path, date: NaiveDate) -> (PathBuf, PathBuf) {
    let dir = root.join(date.format("%Y").to_string());
    let stem = date.format("%Y%m%d").to_string();
    (
        dir.join(format!("{stem}.zip")),
        dir.join(format!("{stem}.none")),
    )
}

/// `<yyyymmdd>.fails`, beside the day's `.none` marker.
fn failures_path(none_path: &Path) -> PathBuf {
    none_path.with_extension("fails")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "tmp{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

enum Fetched {
    Zip(Vec<u8>),
    NotFound,
    NotZip,
}

enum Download {
    File(Vec<u8>),
    /// NSE answered 404 for every URL: a day without trading.
    NotFound,
    /// A 200 that wasn't a zip (a block or maintenance page): not believed
    /// for long, and never written to the cache.
    Unusable,
}

/// Day files in memory, oldest use evicted first.
#[derive(Default)]
struct MemoryCache {
    days: HashMap<NaiveDate, Option<Arc<DayFile>>>,
    order: VecDeque<NaiveDate>,
    recent_missing: HashMap<NaiveDate, Instant>,
}

impl MemoryCache {
    fn get(&self, date: NaiveDate) -> Option<Option<Arc<DayFile>>> {
        if let Some(day) = self.days.get(&date) {
            return Some(day.clone());
        }
        self.recent_missing
            .get(&date)
            .filter(|at| at.elapsed() < RECENT_MISSING_TTL)
            .map(|_| None)
    }

    fn put(&mut self, date: NaiveDate, day: Option<Arc<DayFile>>) {
        if self.days.insert(date, day).is_none() {
            self.order.push_back(date);
        }
        while self.order.len() > MEMORY_DAYS {
            if let Some(old) = self.order.pop_front() {
                self.days.remove(&old);
            }
        }
    }
}

/// Year indexes in memory, and when one was last used.
#[derive(Default)]
struct IndexCache {
    years: HashMap<i32, Arc<YearIndex>>,
    last_used: Option<Instant>,
}

pub struct NseBhavcopyProvider {
    client: Client,
    cache_dir: Option<PathBuf>,
    memory: std::sync::Mutex<MemoryCache>,
    /// Async-aware: held while a year is built on a blocking thread, so a
    /// second share syncing at once waits without holding a worker.
    indexes: Mutex<IndexCache>,
    /// Serialises downloads and spaces them by [`DOWNLOAD_GAP`].
    last_download: Mutex<Option<Instant>>,
    #[cfg(test)]
    host: String,
}

impl Default for NseBhavcopyProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl NseBhavcopyProvider {
    pub fn new() -> Self {
        Self::with_cache_dir(default_cache_dir())
    }

    pub fn with_cache_dir(cache_dir: Option<PathBuf>) -> Self {
        let client = wealthfolio_http::client_builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .unwrap_or_else(|_| wealthfolio_http::client());
        Self {
            client,
            cache_dir,
            memory: std::sync::Mutex::new(MemoryCache::default()),
            indexes: Mutex::new(IndexCache::default()),
            last_download: Mutex::new(None),
            #[cfg(test)]
            host: ARCHIVE_HOST.to_string(),
        }
    }

    fn url(&self, url: String) -> String {
        #[cfg(test)]
        {
            url.replacen(ARCHIVE_HOST, &self.host, 1)
        }
        #[cfg(not(test))]
        {
            url
        }
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, MemoryCache> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The index of `year`'s cached files, built (or rebuilt, when files
    /// arrived since) on first use. `None` without a cache folder or files.
    async fn year_index(&self, year: i32) -> Option<Arc<YearIndex>> {
        let root = self.cache_dir.clone()?;
        // Held while building, so two shares syncing at once build it once.
        let mut cache = self.indexes.lock().await;
        if cache.last_used.is_some_and(|at| at.elapsed() > INDEX_IDLE) {
            cache.years.clear();
        }
        cache.last_used = Some(Instant::now());

        let (zips, nones) = year_entries(&root, year);
        if zips.is_empty() && nones.is_empty() {
            return None;
        }
        if let Some(index) = cache.years.get(&year) {
            let (added, removed) = index.changes(&zips, &nones);
            // Days the index has that changed on disk would be answered
            // wrongly; days it lacks are read file by file until enough
            // arrive (the current year) or at once (a past year, now filled).
            let past_year = year < india_today().year();
            if removed == 0 && (added == 0 || (!past_year && added < INDEX_STALE_ENTRIES)) {
                return Some(index.clone());
            }
        }

        let started = Instant::now();
        // Reading and parsing a year of files takes seconds: off the async
        // workers, so the app keeps answering meanwhile.
        let index = tokio::task::spawn_blocking(move || {
            YearIndex::build(&zips, &nones, |date| {
                let (zip_path, _) = cache_paths(&root, date);
                let bytes = std::fs::read(&zip_path).ok()?;
                let file = DayFile::from_zip(&bytes);
                if file.is_none() {
                    // Left on disk, it would count as a day the index lacks
                    // and rebuild the year on every sync. The day is
                    // downloaded again when next needed.
                    warn!(
                        "Discarding unreadable cached bhavcopy {}",
                        zip_path.display()
                    );
                    let _ = std::fs::remove_file(&zip_path);
                }
                file
            })
        })
        .await
        .ok()?;
        debug!(
            "Indexed {} NSE bhavcopy files of {year} in {:?} ({} KB)",
            index.files.len(),
            started.elapsed(),
            index.size() / 1024
        );
        let index = Arc::new(index);
        cache.years.insert(year, index.clone());
        Some(index)
    }

    /// A day's file from memory, disk or NSE; `None` for a day without one.
    async fn day(&self, date: NaiveDate) -> Result<Option<Arc<DayFile>>, MarketDataError> {
        if date > india_today() || date < first_trading_day() {
            return Ok(None);
        }
        if let Some(day) = self.memory().get(date) {
            return Ok(day);
        }
        if let Some(day) = self.day_from_disk(date) {
            self.memory().put(date, day.clone());
            return Ok(day);
        }

        // One download at a time, held until the day is cached, so a task
        // waiting on the same day finds it instead of downloading it again.
        let mut last = self.last_download.lock().await;
        if let Some(day) = self.memory().get(date) {
            return Ok(day);
        }
        if let Some(wait) = last.and_then(|at| DOWNLOAD_GAP.checked_sub(at.elapsed())) {
            tokio::time::sleep(wait).await;
        }
        let result = self.download(date).await;
        *last = Some(Instant::now());

        let settled = india_today()
            .checked_sub_days(Days::new(SETTLED_AFTER_DAYS))
            .is_some_and(|cutoff| date <= cutoff);
        let result = match result {
            Ok(Download::Unusable) => Err(MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: format!("NSE sent a page instead of the bhavcopy for {date}"),
            }),
            other => other,
        };
        let result = match result {
            Err(e) if settled && self.note_failure(date) >= SETTLED_FAILURES_ALLOWED => {
                warn!("NSE bhavcopy for {date} failed {SETTLED_FAILURES_ALLOWED} times ({e}); treating it as a day without a file");
                Ok(Download::NotFound)
            }
            other => other,
        };
        match result? {
            Download::File(bytes) => {
                let Some(file) = DayFile::from_zip(&bytes) else {
                    return Err(MarketDataError::ProviderError {
                        provider: PROVIDER_ID.to_string(),
                        message: format!("unreadable bhavcopy for {date}"),
                    });
                };
                if let Some(root) = &self.cache_dir {
                    let (zip_path, _) = cache_paths(root, date);
                    if let Err(e) = write_atomic(&zip_path, &bytes) {
                        debug!("Could not cache NSE bhavcopy {}: {}", zip_path.display(), e);
                    }
                }
                let file = Some(Arc::new(file));
                self.memory().put(date, file.clone());
                Ok(file)
            }
            Download::NotFound if settled => {
                if let Some(root) = &self.cache_dir {
                    let (_, none_path) = cache_paths(root, date);
                    let _ = write_atomic(&none_path, b"");
                    let _ = std::fs::remove_file(failures_path(&none_path));
                }
                self.memory().put(date, None);
                Ok(None)
            }
            Download::NotFound => {
                self.memory().recent_missing.insert(date, Instant::now());
                Ok(None)
            }
            // Turned into an error above: fetched again next time, never
            // taken for a holiday until it has failed a few times.
            // Turned into an error above.
            Download::Unusable => Ok(None),
        }
    }

    /// Counts a failed download of `date` on disk and returns the count.
    fn note_failure(&self, date: NaiveDate) -> u32 {
        let Some(root) = &self.cache_dir else {
            return 0;
        };
        let (_, none_path) = cache_paths(root, date);
        let path = failures_path(&none_path);
        let count = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
            + 1;
        let _ = write_atomic(&path, count.to_string().as_bytes());
        count
    }

    fn day_from_disk(&self, date: NaiveDate) -> Option<Option<Arc<DayFile>>> {
        let root = self.cache_dir.as_ref()?;
        let (zip_path, none_path) = cache_paths(root, date);
        if let Ok(bytes) = std::fs::read(&zip_path) {
            match DayFile::from_zip(&bytes) {
                Some(file) => return Some(Some(Arc::new(file))),
                None => {
                    warn!(
                        "Discarding unreadable cached bhavcopy {}",
                        zip_path.display()
                    );
                    let _ = std::fs::remove_file(&zip_path);
                }
            }
        }
        none_path.exists().then_some(None)
    }

    /// Download a day's zip, trying both layouts' URLs. `NotFound` when NSE
    /// answers 404 for both (a holiday, or a file not yet published).
    async fn download(&self, date: NaiveDate) -> Result<Download, MarketDataError> {
        let mut unusable = false;
        for url in day_urls(date) {
            let url = self.url(url);
            let mut attempt = 0;
            loop {
                attempt += 1;
                match self.get(&url).await {
                    Ok(Fetched::Zip(bytes)) => return Ok(Download::File(bytes)),
                    Ok(Fetched::NotFound) => break,
                    Ok(Fetched::NotZip) => {
                        unusable = true;
                        break;
                    }
                    Err(e) if attempt < DOWNLOAD_ATTEMPTS => {
                        debug!("NSE bhavcopy {url} attempt {attempt} failed: {e}");
                        tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(if unusable {
            Download::Unusable
        } else {
            Download::NotFound
        })
    }

    async fn get(&self, url: &str) -> Result<Fetched, MarketDataError> {
        let response = self
            .client
            .get(url)
            .header("Accept", "*/*")
            .header("Referer", "https://www.nseindia.com/")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    MarketDataError::Timeout {
                        provider: PROVIDER_ID.to_string(),
                    }
                } else {
                    MarketDataError::ProviderError {
                        provider: PROVIDER_ID.to_string(),
                        message: e.to_string(),
                    }
                }
            })?;
        match response.status() {
            StatusCode::OK => {
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|e| MarketDataError::ProviderError {
                        provider: PROVIDER_ID.to_string(),
                        message: e.to_string(),
                    })?;
                if bytes.starts_with(b"PK") {
                    Ok(Fetched::Zip(bytes.to_vec()))
                } else {
                    Ok(Fetched::NotZip)
                }
            }
            StatusCode::NOT_FOUND => Ok(Fetched::NotFound),
            StatusCode::TOO_MANY_REQUESTS => Err(MarketDataError::RateLimited {
                provider: PROVIDER_ID.to_string(),
            }),
            status => Err(MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: format!("HTTP {status} for {url}"),
            }),
        }
    }

    /// Quotes for the security between two days, earliest first. Empty when
    /// NSE has no files for the range yet (holidays, today before the file is
    /// out); `NoDataForRange` when it has files but none lists the security,
    /// so another provider can try. A day that can't be downloaded fails the
    /// whole range without trying another provider: the sync asks for the
    /// same range next time, and every day already downloaded is on disk, so
    /// it carries on from where it stopped. Returning part of the range would
    /// leave a hole the sync never asks for again, and Yahoo's prices are
    /// adjusted where NSE's are not.
    async fn quotes(
        &self,
        security: &Security,
        first: NaiveDate,
        last: NaiveDate,
    ) -> Result<Vec<Quote>, MarketDataError> {
        let mut security = security.clone();
        let mut quotes = Vec::new();
        let mut files = 0usize;
        let first = first.max(first_trading_day());
        let mut years: HashMap<i32, Option<IndexedYear>> = HashMap::new();
        // Latest first, so a security known by ISIN learns its symbol from
        // recent files before reaching older files without ISINs.
        for date in days_desc(first, last) {
            if let std::collections::hash_map::Entry::Vacant(slot) = years.entry(date.year()) {
                slot.insert(self.indexed_year(&security, date.year(), first, last).await);
            }
            let indexed = years.get_mut(&date.year()).and_then(Option::as_mut);
            if let Some(year) = indexed.filter(|year| year.index.covers(date)) {
                if year.index.holidays.contains(&date) {
                    continue;
                }
                files += 1;
                if let Some(row) = year.find(date, &security) {
                    let row = row.clone();
                    if security.symbol.is_none() {
                        // Older days of this year may list the share under
                        // this symbol with a blank ISIN.
                        year.learn_symbol(&row.symbol);
                        security.symbol = Some(row.symbol.clone());
                    }
                    quotes.push(quote_of(date, &row));
                }
                continue;
            }
            let file = match self.day(date).await {
                Ok(Some(file)) => file,
                Ok(None) => continue,
                Err(e) => {
                    warn!("NSE bhavcopy stopped at {date}: {e}; the range is retried next sync");
                    return Err(MarketDataError::ValidationFailed {
                        message: format!(
                            "NSE's file for {date} could not be downloaded ({e}). The next sync retries."
                        ),
                    });
                }
            };
            files += 1;
            if let Some(row) = file.find(&security) {
                if security.symbol.is_none() {
                    if let Some(Some(year)) = years.get_mut(&date.year()) {
                        year.learn_symbol(&row.symbol);
                    }
                    security.symbol = Some(row.symbol.clone());
                }
                quotes.push(quote_of(date, row));
            }
        }
        if quotes.is_empty() && files > 0 {
            return Err(MarketDataError::NoDataForRange);
        }
        quotes.reverse();
        Ok(quotes)
    }
}

impl NseBhavcopyProvider {
    /// A security's rows from the year's index, when the range spans enough
    /// of the year to be worth one and the security has an ISIN (files are
    /// indexed by ISIN).
    async fn indexed_year(
        &self,
        security: &Security,
        year: i32,
        first: NaiveDate,
        last: NaiveDate,
    ) -> Option<IndexedYear> {
        let isin = security.isin.as_deref()?;
        let start = NaiveDate::from_ymd_opt(year, 1, 1)?.max(first);
        let end = NaiveDate::from_ymd_opt(year, 12, 31)?.min(last);
        if (end - start).num_days() + 1 < INDEX_MIN_DAYS {
            return None;
        }
        let index = self.year_index(year).await?;
        let rows = index.rows(isin);
        let without_isin = security
            .symbol
            .as_deref()
            .map(|symbol| index.rows_without_isin(symbol))
            .unwrap_or_default();
        let mut issuer: HashMap<NaiveDate, Vec<IndexedRow>> = HashMap::new();
        for (date, row) in index.issuer_rows(isin) {
            issuer.entry(date).or_default().push(row);
        }
        Some(IndexedYear {
            index,
            rows,
            issuer,
            without_isin,
        })
    }
}

/// One security's rows in a year's index.
struct IndexedYear {
    index: Arc<YearIndex>,
    rows: HashMap<NaiveDate, IndexedRow>,
    /// Rows of the issuer's other ISINs, for days the security's own ISIN
    /// isn't in the file (a split renumbers the ISIN; the symbol bridges).
    issuer: HashMap<NaiveDate, Vec<IndexedRow>>,
    /// Rows under the security's symbol with a blank ISIN.
    without_isin: HashMap<NaiveDate, IndexedRow>,
}

impl IndexedYear {
    /// Picks up the rows with a blank ISIN under a symbol learned after the
    /// year was looked up (a share stored by ISIN only).
    fn learn_symbol(&mut self, symbol: &str) {
        if self.without_isin.is_empty() {
            self.without_isin = self.index.rows_without_isin(symbol);
        }
    }

    /// The security's row on `date`, as [`DayFile::find`] picks it in a file
    /// with ISINs: its own ISIN's, else a share of the same issuer traded
    /// under its symbol in an ordinary series.
    fn find(&self, date: NaiveDate, security: &Security) -> Option<&DayRow> {
        if let Some(found) = self.rows.get(&date) {
            return Some(&found.row);
        }
        let symbol = security.symbol.as_deref()?;
        let same_issuer = self.issuer.get(&date).into_iter().flatten();
        same_issuer
            .chain(self.without_isin.get(&date))
            .filter(|found| found.row.symbol == symbol && found.rank <= MAX_EQUITY_RANK)
            .min_by_key(|found| found.rank)
            .map(|found| &found.row)
    }
}

// ---------------------------------------------------------------------------
// MarketDataProvider impl
// ---------------------------------------------------------------------------

#[async_trait]
impl MarketDataProvider for NseBhavcopyProvider {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    /// Ahead of Yahoo for the Indian shares it covers.
    fn priority(&self) -> u8 {
        0
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            instrument_kinds: &[InstrumentKind::Equity],
            // NSE listings, BSE listings with an ISIN (most trade on both),
            // and delisted shares with no exchange; the resolver decides.
            coverage: Coverage {
                equity_mic_allow: Some(&["XNSE", "XBOM"]),
                equity_mic_deny: None,
                allow_unknown_mic: true,
                metal_quote_ccy_allow: None,
            },
            supports_latest: true,
            supports_historical: true,
            supports_search: false,
            supports_profile: false,
            supports_dividends: false,
        }
    }

    fn rate_limit(&self) -> RateLimit {
        // Requests to NSE are spaced inside the provider; this limits how many
        // assets wait on it at once.
        RateLimit {
            requests_per_minute: 600,
            max_concurrency: 2,
            min_delay: Duration::from_millis(0),
        }
    }

    async fn get_latest_quote(
        &self,
        _context: &QuoteContext,
        instrument: ProviderInstrument,
    ) -> Result<Quote, MarketDataError> {
        let security = security_of(&instrument)?;
        let last = india_today();
        let first = last
            .checked_sub_days(Days::new(LATEST_LOOKBACK_DAYS))
            .unwrap_or(last);
        let mut files = 0usize;
        for date in days_desc(first, last) {
            let Some(file) = self.day(date).await? else {
                continue;
            };
            files += 1;
            if let Some(row) = file.find(&security) {
                return Ok(quote_of(date, row));
            }
            // The security isn't in the last few files: delisted or not NSE's.
            if files >= 3 {
                break;
            }
        }
        Err(MarketDataError::NoDataForRange)
    }

    async fn get_historical_quotes(
        &self,
        _context: &QuoteContext,
        instrument: ProviderInstrument,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<Quote>, MarketDataError> {
        let security = security_of(&instrument)?;
        let (first, last) = (start.date_naive(), end.date_naive().min(india_today()));
        if first > last {
            return Ok(Vec::new());
        }
        self.quotes(&security, first, last).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use std::io::Write;

    fn date(value: &str) -> NaiveDate {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").expect("valid test date")
    }

    /// Rows in the pre-July-2024 layout, with its trailing comma.
    const LEGACY: &str = "SYMBOL,SERIES,OPEN,HIGH,LOW,CLOSE,LAST,PREVCLOSE,TOTTRDQTY,TOTTRDVAL,TIMESTAMP,TOTALTRADES,ISIN,\n\
RELIANCE,EQ,2510,2540.5,2500.05,2531.6,2532,2508.1,6143275,15540000000,13-JUL-2023,180123,INE002A01018,\n\
HDFC,EQ,2800,2810,2765,2771.2,2770,2790.15,5000000,13900000000,13-JUL-2023,150000,INE001A01036,\n\
HDFC,BL,2780,2780,2780,2780,2780,2790.15,1000,2780000,13-JUL-2023,1,INE001A01036,\n\
SGBAUG28,GB,5900,5900,5900,5900,5900,5890,10,59000,13-JUL-2023,2,IN0020200153,\n";

    /// Rows in the UDiFF layout; the instrument name holds a quoted comma.
    const UDIFF: &str = "TradDt,BizDt,Sgmt,Src,FinInstrmTp,FinInstrmId,ISIN,TckrSymb,SctySrs,XpryDt,FininstrmActlXpryDt,StrkPric,OptnTp,FinInstrmNm,OpnPric,HghPric,LwPric,ClsPric,LastPric,PrvsClsgPric,UndrlygPric,SttlmPric,OpnIntrst,ChngInOpnIntrst,TtlTradgVol,TtlTrfVal,TtlNbOfTxsExctd,SsnId,NewBrdLotQty,Rmks,Rsvd1,Rsvd2,Rsvd3,Rsvd4\n\
2024-07-08,2024-07-08,CM,NSE,STK,2885,INE002A01018,RELIANCE,EQ,,,,,\"RELIANCE INDUSTRIES, LTD\",3200,3215.5,3180,3195.4,3196,3190.2,,3195.4,,,4321000,13800000000,150000,F1,1,,,,,\n\
2024-07-08,2024-07-08,CM,NSE,STK,1333,INE040A01034,HDFCBANK,EQ,,,,,HDFC BANK LTD,1620,1630,1611,1625.15,1625,1618,,1625.15,,,9000000,14600000000,200000,F1,1,,,,,\n";

    /// A file from before NSE added ISINs.
    const NO_ISIN: &str =
        "SYMBOL,SERIES,OPEN,HIGH,LOW,CLOSE,LAST,PREVCLOSE,TOTTRDQTY,TOTTRDVAL,TIMESTAMP\n\
RELIANCE,EQ,1000,1010,990,1005,1004,998,100000,100500000,04-JAN-2010\n";

    fn zip_of(name: &str, csv: &str) -> Vec<u8> {
        let mut buffer = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buffer);
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(csv.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        buffer.into_inner()
    }

    fn security(symbol: Option<&str>, isin: Option<&str>) -> Security {
        Security {
            symbol: symbol.map(str::to_string),
            isin: isin.map(str::to_string),
        }
    }

    #[test]
    fn parses_the_legacy_layout_and_prefers_the_eq_series() {
        let file = DayFile::parse(LEGACY).unwrap();
        assert!(file.has_isin);
        let row = file.find(&security(None, Some("INE001A01036"))).unwrap();
        assert_eq!(row.close, dec!(2771.2));
        assert_eq!(row.symbol, "HDFC");
        assert_eq!(row.volume, Some(dec!(5000000)));
        let reliance = file.find(&security(Some("RELIANCE"), None)).unwrap();
        assert_eq!(reliance.open, Some(dec!(2510)));
        assert_eq!(reliance.high, Some(dec!(2540.5)));
        assert_eq!(reliance.low, Some(dec!(2500.05)));
    }

    #[test]
    fn parses_the_udiff_layout_with_quoted_names() {
        let file = DayFile::parse(UDIFF).unwrap();
        let row = file
            .find(&security(Some("RELIANCE"), Some("INE002A01018")))
            .unwrap();
        assert_eq!(row.close, dec!(3195.4));
        assert_eq!(row.open, Some(dec!(3200)));
        assert_eq!(row.volume, Some(dec!(4321000)));
    }

    #[test]
    fn isin_wins_over_a_reused_symbol_and_issuer_bridges_a_renumbered_isin() {
        let file = DayFile::parse(LEGACY).unwrap();
        // Same issuer (INE002A), new serial after a split: the symbol bridges.
        assert!(file
            .find(&security(Some("RELIANCE"), Some("INE002A01026")))
            .is_some());
        // The symbol now belongs to another issuer: no match.
        assert!(file
            .find(&security(Some("HDFC"), Some("INE999Z01011")))
            .is_none());
        // Delisted share known only by ISIN.
        assert!(file.find(&security(None, Some("INE043D01016"))).is_none());
    }

    #[test]
    fn a_symbol_never_stands_for_a_bond_or_another_kind_of_security() {
        let csv = format!(
            "{}RELIANCE,N1,1000,1000,1000,1000,1000,1000,10,10000,13-JUL-2023,1,INE002A07AB1,\n",
            LEGACY.lines().next().unwrap().to_owned() + "\n"
        );
        let file = DayFile::parse(&csv).unwrap();
        // Only the NCD trades under the symbol today: not a price for the share.
        assert!(file
            .find(&security(Some("RELIANCE"), Some("INE002A01018")))
            .is_none());
        assert!(file.find(&security(Some("RELIANCE"), None)).is_none());
        // Same issuer, different security type.
        assert!(!same_issuer("INE002A01018", "INE002A07AB1"));
        assert!(same_issuer("INE002A01018", "INE002A01026"));
        // Short or non-ASCII values don't panic.
        assert!(!same_issuer("INE002A", "INE002A01018"));
        assert!(!same_issuer("INE002A0é018", "INE002A01018"));
        assert_eq!(
            Security::parse("X|INE002A0é01"),
            Some(security(Some("X"), None))
        );
    }

    #[test]
    fn files_without_isins_match_by_symbol() {
        let file = DayFile::parse(NO_ISIN).unwrap();
        assert!(!file.has_isin);
        let row = file
            .find(&security(Some("RELIANCE"), Some("INE002A01018")))
            .unwrap();
        assert_eq!(row.close, dec!(1005));
        assert!(file.find(&security(None, Some("INE002A01018"))).is_none());
    }

    #[test]
    fn rejects_files_that_are_not_bhavcopies() {
        assert!(DayFile::parse("<html><body>Not found</body></html>").is_none());
        assert!(DayFile::from_zip(b"not a zip").is_none());
        let zipped = zip_of("cm13JUL2023bhav.csv", LEGACY);
        assert!(DayFile::from_zip(&zipped).is_some());
    }

    #[test]
    fn security_parses_symbol_and_isin() {
        assert_eq!(
            Security::parse("reliance|ine002a01018"),
            Some(security(Some("RELIANCE"), Some("INE002A01018")))
        );
        assert_eq!(
            Security::parse("|INE001A01036"),
            Some(security(None, Some("INE001A01036")))
        );
        assert_eq!(
            Security::parse("INE001A01036"),
            Some(security(None, Some("INE001A01036")))
        );
        assert_eq!(Security::parse("TCS"), Some(security(Some("TCS"), None)));
        assert_eq!(Security::parse(" | "), None);
    }

    #[test]
    fn urls_follow_each_layout() {
        assert_eq!(
            day_urls(date("2023-07-13"))[0],
            "https://nsearchives.nseindia.com/content/historical/EQUITIES/2023/JUL/cm13JUL2023bhav.csv.zip"
        );
        assert_eq!(
            day_urls(date("2024-07-08"))[0],
            "https://nsearchives.nseindia.com/content/cm/BhavCopy_NSE_CM_0_0_0_20240708_F_0000.csv.zip"
        );
        assert_eq!(
            day_urls(date("2024-07-05"))[0],
            "https://nsearchives.nseindia.com/content/historical/EQUITIES/2024/JUL/cm05JUL2024bhav.csv.zip"
        );
    }

    #[test]
    fn days_run_latest_first_weekends_included() {
        let days: Vec<_> = days_desc(date("2026-12-18"), date("2026-12-21")).collect();
        assert_eq!(
            days,
            vec![
                date("2026-12-21"),
                date("2026-12-20"),
                date("2026-12-19"),
                date("2026-12-18")
            ]
        );
    }

    fn provider_with_cache(dir: &Path) -> NseBhavcopyProvider {
        let mut provider = NseBhavcopyProvider::with_cache_dir(Some(dir.to_path_buf()));
        // Any request reaching the network fails fast.
        provider.host = "http://127.0.0.1:9".to_string();
        provider
    }

    fn cache_day(dir: &Path, day: &str, csv: Option<&str>) {
        let (zip_path, none_path) = cache_paths(dir, date(day));
        match csv {
            Some(csv) => write_atomic(&zip_path, &zip_of("day.csv", csv)).unwrap(),
            None => write_atomic(&none_path, b"").unwrap(),
        }
    }

    /// A legacy file with one share: `symbol`, `isin` closing at `close`.
    fn one_share(symbol: &str, isin: &str, close: &str) -> String {
        format!(
            "{}{symbol},EQ,{close},{close},{close},{close},{close},{close},100,1000,01-JUN-2023,1,{isin},\n",
            LEGACY.lines().next().unwrap().to_owned() + "\n"
        )
    }

    /// Every day from `first` to `last` cached as a holiday.
    fn cache_holidays(dir: &Path, first: &str, last: &str) {
        for day in days_desc(date(first), date(last)) {
            let (_, none_path) = cache_paths(dir, day);
            write_atomic(&none_path, b"").unwrap();
        }
    }

    fn cache_file(dir: &Path, day: &str, csv: &str) {
        let (zip_path, none_path) = cache_paths(dir, date(day));
        let _ = std::fs::remove_file(none_path);
        write_atomic(&zip_path, &zip_of("day.csv", csv)).unwrap();
    }

    #[tokio::test]
    async fn a_long_range_reads_the_year_index_not_every_file() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2023-05-01", "2023-07-31");
        cache_file(dir.path(), "2023-05-02", LEGACY);
        cache_file(dir.path(), "2023-06-15", LEGACY);
        cache_file(dir.path(), "2023-07-13", LEGACY);
        let provider = provider_with_cache(dir.path());
        let reliance = security(None, Some("INE002A01018"));

        let quotes = provider
            .quotes(&reliance, date("2023-05-01"), date("2023-07-31"))
            .await
            .unwrap();
        let days: Vec<_> = quotes.iter().map(|q| q.timestamp.date_naive()).collect();
        assert_eq!(
            days,
            vec![date("2023-05-02"), date("2023-06-15"), date("2023-07-13")]
        );
        assert_eq!(quotes[2].close, dec!(2531.6));
        assert_eq!(quotes[2].open, Some(dec!(2510)));
        assert_eq!(quotes[2].volume, Some(dec!(6143275)));

        // The next share reads the index built for the first: the files
        // themselves are not opened again (these would be unreadable now).
        for day in ["2023-05-02", "2023-06-15", "2023-07-13"] {
            let (zip_path, _) = cache_paths(dir.path(), date(day));
            write_atomic(&zip_path, b"not a zip").unwrap();
        }
        let hdfc = provider
            .quotes(
                &security(None, Some("INE001A01036")),
                date("2023-05-01"),
                date("2023-07-31"),
            )
            .await
            .unwrap();
        assert_eq!(hdfc.len(), 3);
        // The EQ row wins over the block deal (BL) on the same day.
        assert_eq!(hdfc[2].close, dec!(2771.2));
    }

    #[tokio::test]
    async fn the_index_bridges_a_renumbered_isin_by_symbol_and_skips_other_issuers() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2023-05-01", "2023-06-30");
        // Before the split the share traded under its old ISIN; after it,
        // under a new serial of the same issuer. Another company's share
        // took a similar symbol and must never be picked up.
        cache_file(
            dir.path(),
            "2023-05-10",
            &one_share("ACME", "INE123A01011", "200"),
        );
        cache_file(
            dir.path(),
            "2023-06-20",
            &one_share("ACME", "INE123A01029", "100"),
        );
        cache_file(
            dir.path(),
            "2023-06-21",
            &one_share("ACME", "INE999Z01011", "5"),
        );
        let provider = provider_with_cache(dir.path());

        let quotes = provider
            .quotes(
                &security(None, Some("INE123A01029")),
                date("2023-05-01"),
                date("2023-06-30"),
            )
            .await
            .unwrap();
        let closes: Vec<_> = quotes
            .iter()
            .map(|q| (q.timestamp.date_naive(), q.close))
            .collect();
        assert_eq!(
            closes,
            vec![
                (date("2023-05-10"), dec!(200)),
                (date("2023-06-20"), dec!(100))
            ]
        );
    }

    #[tokio::test]
    async fn the_index_finds_a_row_with_a_blank_isin_by_its_symbol() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2023-05-01", "2023-07-31");
        cache_file(dir.path(), "2023-05-02", &one_share("NEWSME", "", "41.5"));
        cache_file(dir.path(), "2023-07-13", &one_share("NEWSME", "", "47.85"));
        let provider = provider_with_cache(dir.path());

        let quotes = provider
            .quotes(
                &security(Some("NEWSME"), Some("INE000Z01017")),
                date("2023-05-01"),
                date("2023-07-31"),
            )
            .await
            .unwrap();
        let closes: Vec<_> = quotes.iter().map(|q| q.close).collect();
        assert_eq!(closes, vec![dec!(41.5), dec!(47.85)]);
    }

    #[tokio::test]
    async fn blank_isin_rows_are_found_once_the_symbol_is_learned_from_later_days() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2023-05-01", "2023-07-31");
        cache_file(dir.path(), "2023-05-02", &one_share("NEWSME", "", "41.5"));
        cache_file(
            dir.path(),
            "2023-07-13",
            &one_share("NEWSME", "INE000Z01017", "47.85"),
        );
        let provider = provider_with_cache(dir.path());

        // Stored by ISIN only: the symbol comes from the July file.
        let quotes = provider
            .quotes(
                &security(None, Some("INE000Z01017")),
                date("2023-05-01"),
                date("2023-07-31"),
            )
            .await
            .unwrap();
        let closes: Vec<_> = quotes.iter().map(|q| q.close).collect();
        assert_eq!(closes, vec![dec!(41.5), dec!(47.85)]);
    }

    #[tokio::test]
    async fn a_cached_file_that_cannot_be_read_does_not_rebuild_the_year() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2023-05-01", "2023-07-31");
        cache_file(dir.path(), "2023-05-02", LEGACY);
        // A folder where a day's zip should be: reading it fails.
        let (odd_zip, odd_none) = cache_paths(dir.path(), date("2023-06-15"));
        let _ = std::fs::remove_file(odd_none);
        std::fs::create_dir_all(&odd_zip).unwrap();
        let provider = provider_with_cache(dir.path());

        let first = provider.year_index(2023).await.unwrap();
        let again = provider.year_index(2023).await.unwrap();
        assert!(Arc::ptr_eq(&first, &again));
    }

    #[tokio::test]
    async fn an_unreadable_cached_file_is_dropped_once_not_rebuilt_every_sync() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2023-05-01", "2023-07-31");
        cache_file(dir.path(), "2023-05-02", LEGACY);
        cache_file(dir.path(), "2023-06-15", LEGACY);
        let (bad_zip, _) = cache_paths(dir.path(), date("2023-06-15"));
        write_atomic(&bad_zip, b"not a zip").unwrap();
        let provider = provider_with_cache(dir.path());

        let first = provider.year_index(2023).await.unwrap();
        assert!(!bad_zip.exists());
        let again = provider.year_index(2023).await.unwrap();
        assert!(Arc::ptr_eq(&first, &again));
    }

    #[tokio::test]
    async fn an_indexed_year_still_reads_files_without_isins_and_new_days() {
        let dir = tempfile::tempdir().unwrap();
        cache_holidays(dir.path(), "2010-01-01", "2010-03-31");
        cache_file(dir.path(), "2010-01-04", NO_ISIN);
        cache_file(
            dir.path(),
            "2010-03-01",
            &one_share("RELIANCE", "INE002A01018", "1050"),
        );
        let provider = provider_with_cache(dir.path());
        let reliance = security(None, Some("INE002A01018"));

        // The ISIN file teaches the symbol, which places the share in the
        // older file without ISINs, read on its own.
        let quotes = provider
            .quotes(&reliance, date("2010-01-01"), date("2010-03-31"))
            .await
            .unwrap();
        assert_eq!(quotes.len(), 2);
        assert_eq!(quotes[0].close, dec!(1005));
        assert_eq!(quotes[1].close, dec!(1050));

        // A file that arrives after the index was built is read too.
        cache_file(
            dir.path(),
            "2010-03-15",
            &one_share("RELIANCE", "INE002A01018", "1070"),
        );
        let quotes = provider
            .quotes(&reliance, date("2010-01-01"), date("2010-03-31"))
            .await
            .unwrap();
        assert_eq!(quotes.len(), 3);
        assert_eq!(quotes[2].close, dec!(1070));
    }

    #[tokio::test]
    async fn history_reads_cached_days_and_learns_the_symbol_from_isin_files() {
        let dir = tempfile::tempdir().unwrap();
        // The Monday's file has no ISINs (as before 2011); Thursday's does;
        // the other days are holidays.
        cache_day(dir.path(), "2023-07-10", Some(NO_ISIN));
        cache_day(dir.path(), "2023-07-11", None);
        cache_day(dir.path(), "2023-07-12", None);
        cache_day(dir.path(), "2023-07-13", Some(LEGACY));
        for day in ["2023-07-14", "2023-07-15", "2023-07-16"] {
            cache_day(dir.path(), day, None);
        }
        let provider = provider_with_cache(dir.path());
        let security = security(None, Some("INE002A01018"));

        // On its own, a file with no ISINs can't place a share known by ISIN.
        let old = provider
            .quotes(&security, date("2023-07-10"), date("2023-07-10"))
            .await;
        assert!(matches!(old, Err(MarketDataError::NoDataForRange)));

        // Read latest first, Thursday's file teaches it the symbol RELIANCE,
        // which places it on Monday; holidays and the weekend are skipped.
        let quotes = provider
            .quotes(&security, date("2023-07-10"), date("2023-07-16"))
            .await
            .unwrap();
        assert_eq!(quotes.len(), 2);
        assert_eq!(quotes[0].timestamp.date_naive(), date("2023-07-10"));
        assert_eq!(quotes[0].close, dec!(1005));
        assert_eq!(quotes[1].timestamp.date_naive(), date("2023-07-13"));
        assert_eq!(quotes[1].close, dec!(2531.6));
        assert_eq!(quotes[1].open, Some(dec!(2510)));
        assert_eq!(quotes[1].source, PROVIDER_ID);
        assert_eq!(quotes[1].currency, "INR");
    }

    #[tokio::test]
    async fn a_share_missing_from_available_files_falls_through() {
        let dir = tempfile::tempdir().unwrap();
        cache_day(dir.path(), "2023-07-13", Some(LEGACY));
        let provider = provider_with_cache(dir.path());
        let result = provider
            .quotes(
                &security(Some("NOSUCH"), None),
                date("2023-07-13"),
                date("2023-07-13"),
            )
            .await;
        assert!(matches!(result, Err(MarketDataError::NoDataForRange)));
        assert_eq!(
            MarketDataError::NoDataForRange.retry_class(),
            crate::errors::RetryClass::NextProvider
        );
    }

    #[tokio::test]
    async fn a_range_of_holidays_is_empty_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        for day in ["2023-07-14", "2023-07-15", "2023-07-16"] {
            cache_day(dir.path(), day, None);
        }
        let provider = provider_with_cache(dir.path());
        let quotes = provider
            .quotes(
                &security(Some("RELIANCE"), None),
                date("2023-07-14"),
                date("2023-07-16"),
            )
            .await
            .unwrap();
        assert!(quotes.is_empty());
    }

    #[tokio::test]
    async fn a_failure_partway_fails_the_range_without_another_provider() {
        let dir = tempfile::tempdir().unwrap();
        // Thursday is cached; Wednesday must be downloaded and can't be.
        cache_day(dir.path(), "2023-07-13", Some(LEGACY));
        let provider = provider_with_cache(dir.path());
        let error = provider
            .quotes(
                &security(Some("RELIANCE"), None),
                date("2023-07-12"),
                date("2023-07-13"),
            )
            .await
            .unwrap_err();
        // Part of the range would leave a hole the sync never fills, and
        // Yahoo's adjusted prices would mix with NSE's.
        assert_eq!(error.retry_class(), crate::errors::RetryClass::Never);
    }

    #[tokio::test]
    async fn an_unreachable_archive_fails_without_another_provider() {
        let dir = tempfile::tempdir().unwrap();
        let provider = provider_with_cache(dir.path());
        let error = provider
            .quotes(
                &security(Some("RELIANCE"), None),
                date("2023-07-13"),
                date("2023-07-13"),
            )
            .await
            .unwrap_err();
        assert_eq!(error.retry_class(), crate::errors::RetryClass::Never);
    }

    #[tokio::test]
    async fn a_page_instead_of_the_file_is_an_error_not_a_holiday() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = "<html>Access denied</html>";
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let mut provider = provider_with_cache(dir.path());
        provider.host = format!("http://127.0.0.1:{port}");
        let day = date("2023-07-13");
        assert!(provider.day(day).await.is_err());
        let (zip_path, none_path) = cache_paths(dir.path(), day);
        assert!(!zip_path.exists() && !none_path.exists());
        // Not remembered as missing either: asked again, it is fetched again.
        assert!(provider.memory().get(day).is_none());
    }

    #[tokio::test]
    async fn a_settled_day_that_keeps_failing_is_taken_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let provider = provider_with_cache(dir.path());
        let day = date("2023-07-13");
        for _ in 1..SETTLED_FAILURES_ALLOWED {
            assert!(provider.day(day).await.is_err());
        }
        assert!(provider.day(day).await.unwrap().is_none());
        let (_, none_path) = cache_paths(dir.path(), day);
        assert!(none_path.exists());
        assert!(!failures_path(&none_path).exists());
    }
}
