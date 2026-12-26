//! NPS Trust NAV provider.
//!
//! Prices National Pension System (NPS) schemes from NPS Trust's public NAV
//! reports. No API key required.
//!
//! - The NAV report lists every scheme's latest NAV with its scheme id
//!   (`SM007001`: `SM`, the fund manager's three digits, the scheme's three)
//!   and the fund manager's name. One download is shared until it expires.
//! - The scheme-wise report gives one scheme's whole history, newest first.
//!   It needs the fund manager's code (`PFM` and the same three digits).
//! - Both are tab-separated text sent as `application/vnd.ms-excel`; columns
//!   are found by their headings.
//!
//! - From April 2026 NPS Trust's scheme-wise report gives a plain scheme's
//!   history only up to 31 March 2026, followed by rows of its DIRECT or GS
//!   variant (another scheme id). Those rows are dropped, and the days after
//!   are read from the CRA's daily NAV files (one zip per day, every scheme),
//!   where the plain scheme keeps its id.
//!
//! A scheme is asked for by its scheme id, or by its name as the statement
//! imports write it ("ICICI PENSION FUND SCHEME E - TIER I", "SBI PENSION
//! FUND SCHEME - CENTRAL GOVT"). NPS Trust spells names differently ("ICICI
//! PRUDENTIAL PENSION FUND SCHEME E - TIER I"), so names are matched on the
//! fund manager, the asset class or government sector, and the tier. The
//! subscriber's own scheme is the plain one, not the "GS" or "DIRECT" variants
//! listed beside it.
//!
//! The resolver routes a scheme here only when its preferred provider is
//! `NPS_TRUST`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveTime, TimeZone, Utc};
use reqwest::Client;
use rust_decimal::Decimal;
use tokio::sync::Mutex;

use crate::errors::MarketDataError;
use crate::models::{
    AssetProfile, Coverage, InstrumentKind, ProviderInstrument, Quote, QuoteContext,
};
use crate::provider::{MarketDataProvider, ProviderCapabilities, RateLimit};

const PROVIDER_ID: &str = "NPS_TRUST";
const CURRENCY: &str = "INR";
const LATEST_URL: &str = "https://npstrust.org.in/nav-report-excel";
const HISTORY_URL: &str = "https://npstrust.org.in/scheme-wise-nav-report-excel";
/// The CRA's (Protean's) daily NAV file of every scheme, `{date}` as
/// `DDMMYYYY`. Some days have no file.
const DAILY_URL: &str = "https://www.npscra.proteantech.in/download/NAV_File_{date}.zip";
/// The most days of daily files read for one request.
const MAX_DAILY_FILES: usize = 400;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
/// How long a downloaded report is reused, so a sync's schemes share it.
const CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// Fund managers as scheme names spell them, longest first so "ADITYA BIRLA"
/// wins over a shorter word inside it.
const MANAGERS: [&str; 11] = [
    "ADITYA BIRLA",
    "KOTAK",
    "ICICI",
    "HDFC",
    "TATA",
    "AXIS",
    "SBI",
    "UTI",
    "LIC",
    "MAX",
    "DSP",
];

/// One scheme of the NAV report.
#[derive(Debug, Clone, PartialEq)]
struct SchemeRow {
    id: String,
    name: String,
    manager: Option<&'static str>,
    latest: Option<(NaiveDate, Decimal)>,
}

#[derive(Debug, Default)]
struct SchemeIndex {
    rows: Vec<SchemeRow>,
}

/// Squashed upper-case text.
fn squash(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

fn manager_in(text: &str) -> Option<&'static str> {
    let upper = squash(text);
    MANAGERS
        .iter()
        .filter_map(|m| {
            upper
                .match_indices(m)
                .find(|(at, _)| {
                    // A whole word: "LIC" is not inside "PUBLIC".
                    let before = upper[..*at].chars().last();
                    let after = upper[at + m.len()..].chars().next();
                    !before.is_some_and(|c| c.is_ascii_alphanumeric())
                        && !after.is_some_and(|c| c.is_ascii_alphanumeric())
                })
                .map(|(at, _)| (at, *m))
        })
        .min_by_key(|(at, _)| *at)
        .map(|(_, m)| m)
}

/// What identifies a scheme apart from its manager: asset class and tier
/// ("E|I"), or government sector ("CENTRAL GOVT"), plus a variant ("GS",
/// "DIRECT", or empty for the plain scheme). `None` for other schemes (NPS
/// Lite, APY, the newer multi-asset funds), which only match by scheme id.
///
/// Read on the name's letters alone, from its last "SCHEME", so run-together
/// statement spellings ("...MANAGEMENT LIMITEDSCHEME C - TIER IPOP") and
/// manager names without "PENSION FUND" read the same; a tier may be written
/// I/II or 1/2.
fn scheme_kind(name: &str) -> Option<(String, &'static str)> {
    let upper = squash(name);
    let words: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let variant = if words.contains(&"DIRECT") {
        "DIRECT"
    } else if words.contains(&"GS") {
        "GS"
    } else {
        ""
    };
    let letters: String = words.concat();
    let at = letters.rfind("SCHEME")?;
    let rest = &letters[at + "SCHEME".len()..];
    for (sector, spelled) in [
        ("CENTRAL GOVT", "CENTRALGOVT"),
        ("STATE GOVT", "STATEGOVT"),
        ("CORPORATE CG", "CORPORATECG"),
    ] {
        if rest.contains(spelled) {
            return Some((sector.to_string(), variant));
        }
    }
    let tier_at = rest.find("TIER")?;
    let class = &rest[..tier_at];
    if !matches!(class, "A" | "C" | "E" | "G") {
        return None;
    }
    let after = &rest[tier_at + "TIER".len()..];
    let tier = if after.starts_with("II") || after.starts_with('2') {
        "II"
    } else if after.starts_with('I') || after.starts_with('1') {
        "I"
    } else {
        return None;
    };
    Some((format!("{class}|{tier}"), variant))
}

/// Whether NPS Trust's scheme can be found from this name: it names a fund
/// manager and a class and tier, or a government sector.
pub fn is_nps_trust_scheme_name(name: &str) -> bool {
    is_scheme_id(name)
        || (manager_in(name).is_some() && scheme_kind(name).is_some_and(|(_, v)| v.is_empty()))
}

fn is_scheme_id(symbol: &str) -> bool {
    let s = symbol.trim();
    s.is_ascii()
        && s.len() == 8
        && s[..2].eq_ignore_ascii_case("SM")
        && s[2..].bytes().all(|b| b.is_ascii_digit())
}

/// The fund manager's code for a scheme id (`SM007001` → `PFM007`).
fn manager_code(scheme_id: &str) -> String {
    format!("PFM{}", &scheme_id[2..5])
}

/// Column positions of a tab-separated report, by heading.
fn columns(header: &str) -> HashMap<String, usize> {
    header
        .split('\t')
        .enumerate()
        .map(|(i, h)| (squash(h), i))
        .collect()
}

fn cell<'a>(fields: &[&'a str], at: Option<&usize>) -> Option<&'a str> {
    at.and_then(|i| fields.get(*i))
        .map(|f| f.trim())
        .filter(|f| !f.is_empty())
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(text.trim(), "%d-%m-%Y"))
        .ok()
}

fn parse_nav(text: &str) -> Option<Decimal> {
    Decimal::from_str(text.trim().replace(',', "").as_str())
        .ok()
        .filter(|n| *n > Decimal::ZERO)
}

impl SchemeIndex {
    /// Parse the NAV report: ID, DATE OF NAV, PFM NAME, SCHEME ID, SCHEME
    /// NAME, NAV VALUE.
    fn parse(text: &str) -> Self {
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let Some(header) = lines.next() else {
            return Self::default();
        };
        let cols = columns(header);
        let mut rows = Vec::new();
        for line in lines {
            let fields: Vec<&str> = line.split('\t').collect();
            let Some(id) = cell(&fields, cols.get("SCHEME ID")).filter(|id| is_scheme_id(id))
            else {
                continue;
            };
            let name = cell(&fields, cols.get("SCHEME NAME")).unwrap_or_default();
            // The scheme's own name first: a manager's company name can hold
            // two managers' words ("AXIS MAX LIFE PENSION FUND ...").
            let manager = manager_in(name)
                .or_else(|| cell(&fields, cols.get("PFM NAME")).and_then(manager_in));
            let latest = cell(&fields, cols.get("DATE OF NAV"))
                .and_then(parse_date)
                .zip(cell(&fields, cols.get("NAV VALUE")).and_then(parse_nav));
            rows.push(SchemeRow {
                id: id.to_ascii_uppercase(),
                name: squash(name),
                manager,
                latest,
            });
        }
        Self { rows }
    }

    /// The scheme a symbol names: a scheme id, or a scheme name.
    fn find(&self, symbol: &str) -> Option<&SchemeRow> {
        let symbol = symbol.trim();
        if is_scheme_id(symbol) {
            return self.rows.iter().find(|r| r.id.eq_ignore_ascii_case(symbol));
        }
        let wanted = squash(symbol);
        if let Some(exact) = self.rows.iter().find(|r| r.name == wanted) {
            return Some(exact);
        }
        let manager = manager_in(symbol)?;
        let (kind, _) = scheme_kind(symbol)?;
        // The plain scheme, not its GS or DIRECT variant.
        let mut matches: Vec<&SchemeRow> = self
            .rows
            .iter()
            .filter(|r| {
                r.manager == Some(manager)
                    && scheme_kind(&r.name).is_some_and(|(k, v)| k == kind && v.is_empty())
            })
            .collect();
        matches.sort_by_key(|r| r.id.clone());
        matches.into_iter().next()
    }
}

/// One scheme's NAVs from the scheme-wise report, by date. The report for a
/// plain scheme can also carry rows of its DIRECT or GS variant (another
/// scheme id, a slightly higher NAV), so only `scheme_id`'s rows count.
fn parse_history(text: &str, scheme_id: &str) -> BTreeMap<NaiveDate, Decimal> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(header) = lines.next() else {
        return BTreeMap::new();
    };
    let cols = columns(header);
    let mut navs = BTreeMap::new();
    for line in lines {
        let fields: Vec<&str> = line.split('\t').collect();
        if cell(&fields, cols.get("SCHEME ID"))
            .is_some_and(|id| !id.eq_ignore_ascii_case(scheme_id))
        {
            continue;
        }
        let date = cell(&fields, cols.get("DATE OF NAV")).and_then(parse_date);
        let nav = cell(&fields, cols.get("NAV VALUE")).and_then(parse_nav);
        if let (Some(date), Some(nav)) = (date, nav) {
            navs.entry(date).or_insert(nav);
        }
    }
    navs
}

fn nav_quote(date: NaiveDate, nav: Decimal) -> Quote {
    Quote::new(
        Utc.from_utc_datetime(&date.and_time(NaiveTime::MIN)),
        nav,
        CURRENCY.to_string(),
        PROVIDER_ID.to_string(),
    )
}

fn symbol_of(instrument: &ProviderInstrument) -> Result<String, MarketDataError> {
    match instrument {
        ProviderInstrument::EquitySymbol { symbol } => Ok(symbol.to_string()),
        _ => Err(MarketDataError::UnsupportedAssetType(format!(
            "{instrument:?}"
        ))),
    }
}

struct Urls {
    latest: Cow<'static, str>,
    history: Cow<'static, str>,
    daily: Cow<'static, str>,
}

/// A scheme's NAVs from NPS Trust's report, and the last day the report
/// itself covers (the latest NAV of the daily list may come after).
struct History {
    navs: NavHistory,
    report_end: Option<NaiveDate>,
}

/// Every scheme's NAV in one daily file, by scheme id.
type DayFile = HashMap<String, Decimal>;

/// A daily file read at a time, or `None` when that day had none.
type CachedDay = (Instant, Option<Arc<DayFile>>);

/// Read the daily file's CSV (no header): date (MM/DD/YYYY), PFM code, PFM
/// name, scheme id, scheme name, NAV. Only rows of `date` count.
fn parse_day_file(text: &str, date: NaiveDate) -> DayFile {
    let mut navs = HashMap::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields.len() < 6 {
            continue;
        }
        let row_date = NaiveDate::parse_from_str(fields[0], "%m/%d/%Y").ok();
        let id = fields[3];
        let nav = fields.last().copied().and_then(parse_nav);
        if row_date == Some(date) && is_scheme_id(id) {
            if let Some(nav) = nav {
                navs.insert(id.to_ascii_uppercase(), nav);
            }
        }
    }
    navs
}

/// The daily file's text, from its zip.
fn day_file_text(bytes: &[u8]) -> Option<String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).ok()?;
        let name = entry.name().ok()?.to_ascii_lowercase();
        if name.starts_with("__macosx") || !(name.ends_with(".out") || name.ends_with(".csv")) {
            continue;
        }
        let mut raw = Vec::new();
        entry.read_to_end(&mut raw).ok()?;
        return Some(String::from_utf8_lossy(&raw).into_owned());
    }
    None
}

type Cached<T> = Mutex<Option<(Instant, Arc<T>)>>;

/// A scheme's NAVs by date.
type NavHistory = BTreeMap<NaiveDate, Decimal>;

/// NPS scheme NAVs from NPS Trust.
pub struct NpsTrustProvider {
    client: Client,
    urls: Urls,
    index: Cached<SchemeIndex>,
    histories: Mutex<HashMap<String, (Instant, Arc<History>)>>,
    /// Daily files read: a file is kept; a missing day is asked again after
    /// an hour.
    days: Mutex<HashMap<NaiveDate, CachedDay>>,
}

impl Default for NpsTrustProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl NpsTrustProvider {
    pub fn new() -> Self {
        Self::with_urls(Urls {
            latest: Cow::Borrowed(LATEST_URL),
            history: Cow::Borrowed(HISTORY_URL),
            daily: Cow::Borrowed(DAILY_URL),
        })
    }

    fn with_urls(urls: Urls) -> Self {
        let client = wealthfolio_http::client_builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| wealthfolio_http::client());
        Self {
            client,
            urls,
            index: Mutex::new(None),
            histories: Mutex::new(HashMap::new()),
            days: Mutex::new(HashMap::new()),
        }
    }

    async fn get_text(&self, request: reqwest::RequestBuilder) -> Result<String, MarketDataError> {
        let response = request.send().await.map_err(|e| {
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
        let status = response.status();
        if status.as_u16() == 429 {
            return Err(MarketDataError::RateLimited {
                provider: PROVIDER_ID.to_string(),
            });
        }
        if !status.is_success() {
            return Err(MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: format!("HTTP {status}"),
            });
        }
        response
            .text()
            .await
            .map_err(|e| MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: e.to_string(),
            })
    }

    async fn scheme_index(&self) -> Result<Arc<SchemeIndex>, MarketDataError> {
        let mut cached = self.index.lock().await;
        if let Some((at, index)) = cached.as_ref() {
            if at.elapsed() < CACHE_TTL {
                return Ok(index.clone());
            }
        }
        let text = self
            .get_text(self.client.get(self.urls.latest.as_ref()))
            .await?;
        let index = SchemeIndex::parse(&text);
        if index.rows.is_empty() {
            return Err(MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: "NPS Trust's NAV report had no schemes".to_string(),
            });
        }
        let index = Arc::new(index);
        *cached = Some((Instant::now(), index.clone()));
        Ok(index)
    }

    async fn scheme(&self, symbol: &str) -> Result<SchemeRow, MarketDataError> {
        self.scheme_index()
            .await?
            .find(symbol)
            .cloned()
            .ok_or_else(|| MarketDataError::SymbolNotFound(symbol.to_string()))
    }

    async fn history(&self, scheme: &SchemeRow) -> Result<Arc<History>, MarketDataError> {
        let scheme_id = scheme.id.as_str();
        let mut cached = self.histories.lock().await;
        if let Some((at, history)) = cached.get(scheme_id) {
            if at.elapsed() < CACHE_TTL {
                return Ok(history.clone());
            }
        }
        let request = self.client.get(self.urls.history.as_ref()).query(&[
            ("navcatdataxls", manager_code(scheme_id).as_str()),
            ("navyearselxls", "all"),
            ("navsubdataxls", scheme_id),
        ]);
        let mut navs = parse_history(&self.get_text(request).await?, scheme_id);
        if navs.is_empty() {
            // An error page, or a wrong manager code: try again next time.
            return Err(MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: format!("NPS Trust sent no NAV history for {scheme_id}"),
            });
        }
        let report_end = navs.keys().next_back().copied();
        if let Some((date, nav)) = scheme.latest {
            navs.entry(date).or_insert(nav);
        }
        let history = Arc::new(History { navs, report_end });
        cached.insert(scheme_id.to_string(), (Instant::now(), history.clone()));
        Ok(history)
    }

    /// Every scheme's NAV on `date` from the CRA's daily file. `Ok(None)`
    /// when the day has no file (HTTP 404, or a file with no rows); an error
    /// when the host can't be reached or refuses, which isn't kept.
    async fn day_file(&self, date: NaiveDate) -> Result<Option<Arc<DayFile>>, MarketDataError> {
        {
            let days = self.days.lock().await;
            if let Some((at, file)) = days.get(&date) {
                if file.is_some() || at.elapsed() < CACHE_TTL {
                    return Ok(file.clone());
                }
            }
        }
        let url = self
            .urls
            .daily
            .replace("{date}", &date.format("%d%m%Y").to_string());
        let failed = |message: String| MarketDataError::ProviderError {
            provider: PROVIDER_ID.to_string(),
            message,
        };
        let response = self
            .client
            .get(url)
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
            .send()
            .await
            .map_err(|e| failed(format!("CRA daily NAV file for {date}: {e}")))?;
        let file = if response.status() == reqwest::StatusCode::NOT_FOUND {
            None
        } else if response.status().is_success() {
            let bytes = response
                .bytes()
                .await
                .map_err(|e| failed(format!("CRA daily NAV file for {date}: {e}")))?;
            let navs = day_file_text(&bytes)
                .map(|text| parse_day_file(&text, date))
                .unwrap_or_default();
            if navs.is_empty() {
                log::debug!("NPS: the CRA daily NAV file for {date} had no rows");
                None
            } else {
                Some(Arc::new(navs))
            }
        } else {
            return Err(failed(format!(
                "CRA daily NAV file for {date}: HTTP {}",
                response.status()
            )));
        };
        self.days
            .lock()
            .await
            .insert(date, (Instant::now(), file.clone()));
        Ok(file)
    }

    /// The scheme's NAVs from `first` to `last`: NPS Trust's history, with
    /// weekdays after the end of its report (and before the latest NAV)
    /// filled from the CRA's daily files, newest first. Reading stops after
    /// a few failures in a row (the host down or refusing) and keeps what
    /// was read.
    async fn navs_between(
        &self,
        scheme: &SchemeRow,
        first: NaiveDate,
        last: NaiveDate,
    ) -> Result<NavHistory, MarketDataError> {
        use chrono::{Datelike, Weekday};
        const MAX_FAILURES_IN_A_ROW: usize = 3;
        let history = self.history(scheme).await?;
        let mut navs: NavHistory = history
            .navs
            .range(first..=last)
            .map(|(d, n)| (*d, *n))
            .collect();
        let Some(report_end) = history.report_end else {
            return Ok(navs);
        };
        let latest = history
            .navs
            .keys()
            .next_back()
            .copied()
            .unwrap_or(report_end);
        let from = first.max(report_end.succ_opt().unwrap_or(report_end));
        let mut day = last.min(latest);
        let (mut read, mut failures) = (0, 0);
        while day >= from {
            if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) && !navs.contains_key(&day) {
                if read == MAX_DAILY_FILES {
                    log::warn!(
                        "NPS: read {MAX_DAILY_FILES} CRA daily NAV files for {}; days before {day} are left out",
                        scheme.id
                    );
                    break;
                }
                read += 1;
                match self.day_file(day).await {
                    Ok(file) => {
                        failures = 0;
                        if let Some(nav) = file.and_then(|f| f.get(&scheme.id).copied()) {
                            navs.insert(day, nav);
                        }
                    }
                    Err(e) => {
                        failures += 1;
                        log::warn!("NPS: {e}");
                        if failures == MAX_FAILURES_IN_A_ROW {
                            break;
                        }
                    }
                }
            }
            match day.pred_opt() {
                Some(previous) => day = previous,
                None => break,
            }
        }
        Ok(navs)
    }
}

#[async_trait]
impl MarketDataProvider for NpsTrustProvider {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn priority(&self) -> u8 {
        15
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            instrument_kinds: &[InstrumentKind::Equity],
            // NPS schemes aren't listed on an exchange; the resolver decides
            // which assets come here.
            coverage: Coverage::global_best_effort(),
            supports_latest: true,
            supports_historical: true,
            supports_search: false,
            supports_profile: true,
            supports_dividends: false,
        }
    }

    fn rate_limit(&self) -> RateLimit {
        RateLimit {
            requests_per_minute: 20,
            max_concurrency: 1,
            min_delay: Duration::from_millis(500),
        }
    }

    /// Currency and type only: the scheme keeps the name it was imported with.
    async fn get_profile(&self, symbol: &str) -> Result<AssetProfile, MarketDataError> {
        self.scheme(symbol).await?;
        Ok(AssetProfile {
            source: Some(PROVIDER_ID.to_string()),
            quote_type: Some("MUTUALFUND".to_string()),
            currency: Some(CURRENCY.to_string()),
            ..Default::default()
        })
    }

    async fn get_latest_quote(
        &self,
        _context: &QuoteContext,
        instrument: ProviderInstrument,
    ) -> Result<Quote, MarketDataError> {
        let symbol = symbol_of(&instrument)?;
        let scheme = self.scheme(&symbol).await?;
        let (date, nav) = scheme.latest.ok_or(MarketDataError::NoDataForRange)?;
        Ok(nav_quote(date, nav))
    }

    async fn get_historical_quotes(
        &self,
        _context: &QuoteContext,
        instrument: ProviderInstrument,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<Quote>, MarketDataError> {
        let symbol = symbol_of(&instrument)?;
        let scheme = self.scheme(&symbol).await?;
        let (first, last) = (start.date_naive(), end.date_naive());
        let quotes: Vec<Quote> = self
            .navs_between(&scheme, first, last)
            .await?
            .into_iter()
            .map(|(date, nav)| nav_quote(date, nav))
            .collect();
        if quotes.is_empty() {
            return Err(MarketDataError::NoDataForRange);
        }
        Ok(quotes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Made-up NAVs in NPS Trust's layout.
    const LATEST: &str = "ID\tDATE OF NAV\tPFM NAME\tSCHEME ID\tSCHEME NAME\tNAV VALUE\n\
1\t2026-12-24\tSBI Pension Funds Pvt. Ltd.\tSM001001\tSBI PENSION FUND SCHEME - CENTRAL GOVT\t41.1111\n\
2\t2026-12-24\tSBI Pension Funds Pvt. Ltd.\tSM001003\tSBI PENSION FUND SCHEME E - TIER I\t47.2222\n\
3\t2026-12-24\tSBI Pension Funds Pvt. Ltd.\tSM001022\tNPS TRUST A/C SBI PENSION FUND SCHEME E - TIER I GS\t48.3333\n\
4\t2026-12-24\tUTI Retirement Solutions Ltd.\tSM002001\tUTI RETIREMENT SOLUTIONS PENSION FUND SCHEME - CENTRAL GOVT\t39.0001\n\
5\t2026-12-24\tLIC Pension Fund Ltd.\tSM003001\tLIC PENSION FUND SCHEME - CENTRAL GOVT\t40.5\n\
6\t2026-12-24\tICICI Pension Fund Management Limited\tSM007018\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER I DIRECT\t66.1\n\
7\t2026-12-24\tICICI Pension Fund Management Limited\tSM007001\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER I\t65.9\n\
8\t2026-12-24\tICICI Pension Fund Management Limited\tSM007004\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER II\t50.2\n\
9\t2026-12-24\tHDFC Pension Fund Management Ltd.\tSM008002\tHDFC PENSION FUND MANAGEMENT LIMITED SCHEME C - TIER I\t25.5\n";

    const HISTORY: &str = "ID\tDATE OF NAV\tPFM ID\tPFM NAME\tSCHEME ID\tSCHEME NAME\tNAV VALUE\n\
1\t2026-12-24\tPFM007\tICICI Pension Fund Management Limited\tSM007001\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER I\t65.9\n\
2\t2026-12-23\tPFM007\tICICI Pension Fund Management Limited\tSM007001\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER I\t66.4\n\
3\t2009-05-05\tPFM007\tICICI Prudential Pension Fund Management Co. Ltd\tSM007001\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER I\t10\n";

    #[test]
    fn finds_schemes_by_id_and_by_the_imported_name() {
        let index = SchemeIndex::parse(LATEST);
        assert_eq!(index.rows.len(), 9);
        let id = |s: &str| index.find(s).map(|r| r.id.clone());

        assert_eq!(id("SM007004").as_deref(), Some("SM007004"));
        assert_eq!(id("sm007004").as_deref(), Some("SM007004"));
        // The plain scheme, not the GS or DIRECT variant.
        assert_eq!(
            id("ICICI PENSION FUND SCHEME E - TIER I").as_deref(),
            Some("SM007001")
        );
        assert_eq!(
            id("SBI PENSION FUND SCHEME E - TIER I").as_deref(),
            Some("SM001003")
        );
        assert_eq!(
            id("ICICI PENSION FUND SCHEME E - TIER II").as_deref(),
            Some("SM007004")
        );
        assert_eq!(
            id("HDFC PENSION FUND SCHEME C - TIER I").as_deref(),
            Some("SM008002")
        );
        // Government schemes, under the fund manager's own name too.
        assert_eq!(
            id("SBI PENSION FUND SCHEME - CENTRAL GOVT").as_deref(),
            Some("SM001001")
        );
        assert_eq!(
            id("UTI PENSION FUND SCHEME - CENTRAL GOVT").as_deref(),
            Some("SM002001")
        );
        assert_eq!(
            id("LIC PENSION FUND SCHEME - CENTRAL GOVT").as_deref(),
            Some("SM003001")
        );
        // No such scheme.
        assert_eq!(id("KOTAK PENSION FUND SCHEME G - TIER I"), None);
        assert_eq!(id("Some fund"), None);

        let icici = index.find("SM007001").unwrap();
        assert_eq!(
            icici.latest,
            Some((NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(), dec!(65.9)))
        );
    }

    #[test]
    fn reads_a_schemes_history() {
        let navs = parse_history(HISTORY, "SM007001");
        assert_eq!(navs.len(), 3);
        assert_eq!(
            navs.get(&NaiveDate::from_ymd_opt(2026, 12, 23).unwrap()),
            Some(&dec!(66.4))
        );
        assert!(parse_history("", "SM007001").is_empty());
        assert!(parse_history("<html></html>", "SM007001").is_empty());
        // Rows of another scheme (a DIRECT variant) in the same report.
        let mixed = format!(
            "{HISTORY}4\t2026-12-25\tPFM007\tICICI Pension Fund Management Limited\tSM007018\tICICI PRUDENTIAL PENSION FUND SCHEME E - TIER I DIRECT\t66.9\n"
        );
        let navs = parse_history(&mixed, "SM007001");
        assert_eq!(navs.len(), 3);
        assert!(!navs.contains_key(&NaiveDate::from_ymd_opt(2026, 12, 25).unwrap()));
    }

    #[test]
    fn manager_codes_and_words() {
        assert_eq!(manager_code("SM007001"), "PFM007");
        assert!(is_scheme_id("SM001001"));
        assert!(!is_scheme_id("SM00100"));
        assert_eq!(manager_in("REPUBLIC PENSION LIC FUND"), Some("LIC"));
        assert_eq!(
            manager_in("Aditya Birla Sun Life Pension"),
            Some("ADITYA BIRLA")
        );
        assert_eq!(manager_in("PUBLIC FUND"), None);
    }

    #[test]
    fn reads_statement_spellings_and_other_manager_names() {
        // Run together, as some statements print it, and with tier 1.
        for name in [
            "NPS TRUST- A/C HDFC PENSIONFUND MANAGEMENT LIMITEDSCHEME C - TIER I POP",
            "HDFC PENSION FUND SCHEME C - TIER 1",
        ] {
            assert_eq!(scheme_kind(name), Some(("C|I".to_string(), "")), "{name}");
            assert!(is_nps_trust_scheme_name(name), "{name}");
        }
        assert_eq!(
            scheme_kind("SAMPLE PENSION FUND SCHEME E - TIER IIPOP"),
            Some(("E|II".to_string(), ""))
        );
        // A manager whose report name has no "PENSION FUND".
        assert_eq!(
            scheme_kind("SAMPLE PENSION MANAGEMENT LTD SCHEME G - TIER II"),
            Some(("G|II".to_string(), ""))
        );
        // No class, or no manager: NPS Trust's scheme can't be found by name.
        assert!(!is_nps_trust_scheme_name(
            "HDFC PENSION FUND SCHEME - TIER I"
        ));
        assert!(!is_nps_trust_scheme_name(
            "SAMPLE PENSION FUND SCHEME E - TIER I"
        ));
        assert!(is_nps_trust_scheme_name(
            "UTI PENSION FUND SCHEME - CENTRAL GOVT"
        ));
        // Non-ASCII text is no scheme id (and doesn't panic).
        assert!(!is_scheme_id("A\u{c9}123456"));
        assert!(!is_scheme_id("SM\u{e9}12345"));

        // The scheme name's manager wins over a company name with two.
        let index = SchemeIndex::parse(
            "ID\tDATE OF NAV\tPFM NAME\tSCHEME ID\tSCHEME NAME\tNAV VALUE\n\
1\t2026-12-24\tAxis Max Life Pension Fund Management Ltd\tSM013001\tMAX LIFE PENSION FUND SCHEME E - TIER I\t12.3\n",
        );
        assert_eq!(index.rows[0].manager, Some("MAX"));
        assert_eq!(
            index
                .find("MAX PENSION FUND SCHEME E - TIER I")
                .map(|r| r.id.as_str()),
            Some("SM013001")
        );
    }

    // A plain scheme's report that turns into its DIRECT variant's rows.
    const HDFC_HISTORY: &str =
        "ID\tDATE OF NAV\tPFM ID\tPFM NAME\tSCHEME ID\tSCHEME NAME\tNAV VALUE\n\
1\t2026-04-02\tPFM008\tHDFC\tSM008019\tHDFC PENSION FUND SCHEME C - TIER I DIRECT\t26.3\n\
2\t2026-04-01\tPFM008\tHDFC\tSM008019\tHDFC PENSION FUND SCHEME C - TIER I DIRECT\t26.2\n\
3\t2026-03-31\tPFM008\tHDFC\tSM008002\tHDFC PENSION FUND SCHEME C - TIER I\t26.0\n\
4\t2026-03-30\tPFM008\tHDFC\tSM008002\tHDFC PENSION FUND SCHEME C - TIER I\t25.9\n";

    /// The CRA's daily file for 1 Apr 2026, zipped as it is served.
    fn day_zip() -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("__MACOSX/._NAV_File_01042026.out", options)
            .unwrap();
        zip.write_all(b"junk").unwrap();
        zip.start_file("NAV_File_01042026.out", options).unwrap();
        zip.write_all(
            b"04/01/2026,PFM008,HDFC PENSION FUND MANAGEMENT LIMITED,SM008002,HDFC PENSION FUND SCHEME C - TIER I POP,26.1\n\
04/01/2026,PFM008,HDFC PENSION FUND MANAGEMENT LIMITED,SM008019,HDFC PENSION FUND SCHEME C - TIER I DIRECT,26.2\n",
        )
        .unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// A provider whose reports come from a local server, which records
    /// each request's path and query.
    async fn local_provider() -> (NpsTrustProvider, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a local port");
        let base = format!("http://{}", listener.local_addr().expect("local address"));
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let day_zip = day_zip();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut buffer = [0; 1024];
                while !head.ends_with(b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => head.extend_from_slice(&buffer[..read]),
                    }
                }
                let head = String::from_utf8_lossy(&head);
                let target = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let (status, body): (&str, Vec<u8>) = if target.starts_with("/latest") {
                    ("200 OK", LATEST.as_bytes().to_vec())
                } else if target.contains("navsubdataxls=SM007001")
                    && target.contains("navcatdataxls=PFM007")
                {
                    ("200 OK", HISTORY.as_bytes().to_vec())
                } else if target.contains("navsubdataxls=SM008002")
                    && target.contains("navcatdataxls=PFM008")
                {
                    ("200 OK", HDFC_HISTORY.as_bytes().to_vec())
                } else if target.starts_with("/daily/NAV_File_01042026.zip") {
                    ("200 OK", day_zip.clone())
                } else if target.starts_with("/broken/") {
                    ("500 Internal Server Error", b"down".to_vec())
                } else if target.starts_with("/daily/") {
                    ("404 Not Found", b"<html>missing</html>".to_vec())
                } else {
                    ("200 OK", Vec::new())
                };
                log.lock().expect("request log").push(target);
                let mut response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                response.extend_from_slice(&body);
                let _ = socket.write_all(&response).await;
            }
        });
        let mut provider = NpsTrustProvider::with_urls(Urls {
            latest: Cow::Owned(format!("{base}/latest")),
            history: Cow::Owned(format!("{base}/history")),
            daily: Cow::Owned(format!("{base}/daily/NAV_File_{{date}}.zip")),
        });
        provider.client = wealthfolio_http::client_builder()
            .no_proxy()
            .build()
            .expect("local client");
        (provider, requests)
    }

    #[tokio::test]
    async fn an_empty_history_is_an_error_and_is_not_kept() {
        let (provider, requests) = local_provider().await;
        let scheme = SchemeRow {
            id: "SM001003".to_string(),
            name: String::new(),
            manager: Some("SBI"),
            latest: None,
        };
        for _ in 0..2 {
            assert!(matches!(
                provider.history(&scheme).await,
                Err(MarketDataError::ProviderError { .. })
            ));
        }
        let asked = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.contains("SM001003"))
            .count();
        assert_eq!(asked, 2);
    }

    #[tokio::test]
    async fn days_after_the_report_come_from_the_cra_daily_files() {
        let (provider, requests) = local_provider().await;
        let scheme = provider
            .scheme("HDFC PENSION FUND SCHEME C - TIER I")
            .await
            .unwrap();
        assert_eq!(scheme.id, "SM008002");
        let day = |d: u32, m: u32| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        let navs = provider
            .navs_between(&scheme, day(30, 3), day(3, 4))
            .await
            .unwrap();
        // The variant's rows are dropped; 1 Apr comes from the daily file,
        // and 2 and 3 Apr have no file.
        assert_eq!(
            navs.into_iter().collect::<Vec<_>>(),
            vec![
                (day(30, 3), dec!(25.9)),
                (day(31, 3), dec!(26.0)),
                (day(1, 4), dec!(26.1)),
            ]
        );
        // The latest NAV of the daily list is kept too.
        let navs = provider
            .navs_between(&scheme, day(20, 12), day(24, 12))
            .await
            .unwrap();
        assert_eq!(navs.get(&day(24, 12)), Some(&dec!(25.5)));
        // A daily file read once is not downloaded again.
        provider
            .navs_between(&scheme, day(1, 4), day(1, 4))
            .await
            .unwrap();
        let downloads = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.contains("NAV_File_01042026"))
            .count();
        assert_eq!(downloads, 1);
    }

    #[tokio::test]
    async fn stops_reading_daily_files_when_the_host_fails() {
        let (mut provider, requests) = local_provider().await;
        let base = provider.urls.latest.trim_end_matches("/latest").to_string();
        provider.urls.daily = Cow::Owned(format!("{base}/broken/NAV_File_{{date}}.zip"));
        let scheme = provider
            .scheme("HDFC PENSION FUND SCHEME C - TIER I")
            .await
            .unwrap();
        let day = |d: u32, m: u32| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        let navs = provider
            .navs_between(&scheme, day(1, 4), day(30, 4))
            .await
            .unwrap();
        // What NPS Trust gave is kept; three failures end the reading.
        assert!(navs.is_empty());
        let broken = || {
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("/broken/"))
                .count()
        };
        assert_eq!(broken(), 3);
        // Failures aren't kept: the next request asks again.
        provider
            .navs_between(&scheme, day(30, 4), day(30, 4))
            .await
            .unwrap();
        assert_eq!(broken(), 4);
    }

    #[tokio::test]
    async fn serves_latest_and_history_from_the_reports() {
        let (provider, requests) = local_provider().await;
        let instrument = || ProviderInstrument::EquitySymbol {
            symbol: Arc::from("ICICI PENSION FUND SCHEME E - TIER I"),
        };
        let context = QuoteContext {
            instrument: crate::models::InstrumentId::Equity {
                ticker: "ICICI PENSION FUND SCHEME E - TIER I".into(),
                mic: None,
            },
            identifiers: crate::models::QuoteIdentifiers::default(),
            overrides: None,
            currency_hint: Some("INR".into()),
            preferred_provider: Some(PROVIDER_ID.into()),
            bond_metadata: None,
            custom_provider_code: None,
        };

        let quote = provider
            .get_latest_quote(&context, instrument())
            .await
            .unwrap();
        assert_eq!(quote.close, dec!(65.9));
        assert_eq!(quote.currency, "INR");

        let start = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 12, 31, 0, 0, 0).unwrap();
        let quotes = provider
            .get_historical_quotes(&context, instrument(), start, end)
            .await
            .unwrap();
        assert_eq!(quotes.len(), 2);
        assert_eq!(quotes[0].close, dec!(66.4));
        // Both reports are reused: a second call makes no request.
        provider
            .get_historical_quotes(&context, instrument(), start, end)
            .await
            .unwrap();
        assert_eq!(requests.lock().unwrap().len(), 2);

        // A scheme NPS Trust doesn't list.
        let missing = ProviderInstrument::EquitySymbol {
            symbol: Arc::from("KOTAK PENSION FUND SCHEME G - TIER I"),
        };
        assert!(matches!(
            provider.get_latest_quote(&context, missing).await,
            Err(MarketDataError::SymbolNotFound(_))
        ));
    }
}
