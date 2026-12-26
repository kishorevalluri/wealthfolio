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
}

type Cached<T> = Mutex<Option<(Instant, Arc<T>)>>;

/// A scheme's NAVs by date.
type NavHistory = BTreeMap<NaiveDate, Decimal>;

/// NPS scheme NAVs from NPS Trust.
pub struct NpsTrustProvider {
    client: Client,
    urls: Urls,
    index: Cached<SchemeIndex>,
    histories: Mutex<HashMap<String, (Instant, Arc<NavHistory>)>>,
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

    async fn history(&self, scheme_id: &str) -> Result<Arc<NavHistory>, MarketDataError> {
        let mut cached = self.histories.lock().await;
        if let Some((at, navs)) = cached.get(scheme_id) {
            if at.elapsed() < CACHE_TTL {
                return Ok(navs.clone());
            }
        }
        let request = self.client.get(self.urls.history.as_ref()).query(&[
            ("navcatdataxls", manager_code(scheme_id).as_str()),
            ("navyearselxls", "all"),
            ("navsubdataxls", scheme_id),
        ]);
        let navs = parse_history(&self.get_text(request).await?, scheme_id);
        if navs.is_empty() {
            // An error page, or a wrong manager code: try again next time.
            return Err(MarketDataError::ProviderError {
                provider: PROVIDER_ID.to_string(),
                message: format!("NPS Trust sent no NAV history for {scheme_id}"),
            });
        }
        let navs = Arc::new(navs);
        cached.insert(scheme_id.to_string(), (Instant::now(), navs.clone()));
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
        let navs = self.history(&scheme.id).await?;
        let (first, last) = (start.date_naive(), end.date_naive());
        let quotes: Vec<Quote> = navs
            .range(first..=last)
            .map(|(date, nav)| nav_quote(*date, *nav))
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
                let body = if target.starts_with("/latest") {
                    LATEST
                } else if target.contains("navsubdataxls=SM007001")
                    && target.contains("navcatdataxls=PFM007")
                {
                    HISTORY
                } else {
                    ""
                };
                log.lock().expect("request log").push(target);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let mut provider = NpsTrustProvider::with_urls(Urls {
            latest: Cow::Owned(format!("{base}/latest")),
            history: Cow::Owned(format!("{base}/history")),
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
        for _ in 0..2 {
            assert!(matches!(
                provider.history("SM001003").await,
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
