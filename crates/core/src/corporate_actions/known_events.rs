//! Indian listed companies that merged into another listed company or changed
//! their name, so that the quote providers no longer know the old symbol.
//!
//! A merger's terms (ratio, record date) are set by the court-approved scheme
//! and never change, but neither NSE's corporate-actions feed nor the quote
//! providers give them in a form that can be read reliably: NSE's subject line
//! says only "Scheme of Amalgamation", and the old symbol is gone from the
//! providers' search once it is delisted. So the terms are kept here, each
//! checked against the companies' or the exchanges' announcements.
//!
//! The import uses the table to name a delisted share and keep it as a manual
//! asset, or to send a renamed share to its current symbol; the corporate
//! actions check uses it to propose the conversion into the new company's
//! shares.

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;

/// One company merged into another: `new_shares` of the new company for every
/// `old_shares` held on the record date. Fractions are paid out in cash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownMerger {
    pub old_isin: &'static str,
    pub old_symbol: &'static str,
    pub old_name: &'static str,
    /// The new company's NSE symbol today.
    pub new_symbol: &'static str,
    pub new_name: &'static str,
    /// ISINs the new company's shares have had (a later split changes it).
    pub new_isins: &'static [&'static str],
    pub new_shares: u32,
    pub old_shares: u32,
    /// (year, month, day) of the record date.
    record: (i32, u32, u32),
}

impl KnownMerger {
    pub fn record_date(&self) -> NaiveDate {
        let (y, m, d) = self.record;
        NaiveDate::from_ymd_opt(y, m, d).expect("hard-coded record date is valid")
    }

    /// The ex-date: the record date under T+1 settlement (fully in place from
    /// 27 Jan 2023), the trading day before it under T+2. A share bought on
    /// the ex-date or later doesn't take part.
    pub fn ex_date(&self) -> NaiveDate {
        let record = self.record_date();
        let t_plus_one = NaiveDate::from_ymd_opt(2023, 1, 27).expect("valid date");
        if record >= t_plus_one {
            return record;
        }
        let mut ex = record - chrono::Duration::days(1);
        while matches!(ex.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
            ex -= chrono::Duration::days(1);
        }
        ex
    }

    /// Shares of the new company for every share of the old one.
    pub fn ratio(&self) -> Decimal {
        Decimal::from(self.new_shares) / Decimal::from(self.old_shares)
    }

    /// "42 for every 25".
    pub fn ratio_text(&self) -> String {
        format!("{} for every {}", self.new_shares, self.old_shares)
    }
}

/// A company that changed its name and NSE symbol but kept its ISIN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownRename {
    pub isin: &'static str,
    pub old_symbol: &'static str,
    pub new_symbol: &'static str,
    pub new_name: &'static str,
}

macro_rules! merger {
    ($old_isin:literal, $old_symbol:literal, $old_name:literal => $new_symbol:literal, $new_name:literal, [$($new_isin:literal),*], $new:literal for $old:literal, record $y:literal / $m:literal / $d:literal) => {
        KnownMerger {
            old_isin: $old_isin,
            old_symbol: $old_symbol,
            old_name: $old_name,
            new_symbol: $new_symbol,
            new_name: $new_name,
            new_isins: &[$($new_isin),*],
            new_shares: $new,
            old_shares: $old,
            record: ($y, $m, $d),
        }
    };
}

/// Mergers of one listed company into another, oldest first.
pub const KNOWN_MERGERS: &[KnownMerger] = &[
    // GRUH Finance into Bandhan Bank; record date 17 Oct 2019.
    merger!("INE580B01029", "GRUH", "GRUH Finance Ltd" => "BANDHANBNK", "Bandhan Bank Ltd", ["INE545U01014"], 568 for 1000, record 2019 / 10 / 17),
    // GlaxoSmithKline Consumer Healthcare into Hindustan Unilever (4.39 for
    // 1); record date 17 Apr 2020.
    merger!("INE264A01014", "GSKCONS", "GlaxoSmithKline Consumer Healthcare Ltd" => "HINDUNILVR", "Hindustan Unilever Ltd", ["INE030A01027"], 439 for 100, record 2020 / 4 / 17),
    // Mindtree into Larsen & Toubro Infotech (renamed LTIMindtree); record
    // date 24 Nov 2022.
    merger!("INE018I01017", "MINDTREE", "Mindtree Ltd" => "LTIM", "LTIMindtree Ltd", ["INE214T01019"], 73 for 100, record 2022 / 11 / 24),
    // Shriram City Union Finance into Shriram Transport Finance (renamed
    // Shriram Finance); record date 30 Nov 2022.
    merger!("INE722A01011", "SHRIRAMCIT", "Shriram City Union Finance Ltd" => "SHRIRAMFIN", "Shriram Finance Ltd", ["INE721A01013", "INE721A01047"], 155 for 100, record 2022 / 11 / 30),
    // Equitas Holdings into Equitas Small Finance Bank; record date 3 Feb 2023.
    merger!("INE988K01017", "EQUITAS", "Equitas Holdings Ltd" => "EQUITASBNK", "Equitas Small Finance Bank Ltd", ["INE063P01018"], 231 for 100, record 2023 / 2 / 3),
    // Inox Leisure into PVR (renamed PVR INOX); record date 17 Feb 2023.
    merger!("INE312H01016", "INOXLEISUR", "Inox Leisure Ltd" => "PVRINOX", "PVR INOX Ltd", ["INE191H01014"], 3 for 10, record 2023 / 2 / 17),
    // HDFC Ltd into HDFC Bank; record date 13 Jul 2023.
    merger!("INE001A01036", "HDFC", "Housing Development Finance Corporation Ltd" => "HDFCBANK", "HDFC Bank Ltd", ["INE040A01034"], 42 for 25, record 2023 / 7 / 13),
    // IDFC Ltd into IDFC First Bank; record date 10 Oct 2024.
    merger!("INE043D01016", "IDFC", "IDFC Ltd" => "IDFCFIRSTB", "IDFC First Bank Ltd", ["INE092T01019"], 155 for 100, record 2024 / 10 / 10),
    // ICICI Securities delisted for ICICI Bank shares; record date 24 Mar 2025.
    merger!("INE763G01038", "ISEC", "ICICI Securities Ltd" => "ICICIBANK", "ICICI Bank Ltd", ["INE090A01021"], 67 for 100, record 2025 / 3 / 24),
    // Cigniti Technologies into Coforge (1 for 1 after Coforge's 5-for-1
    // split); record date 16 May 2026.
    merger!("INE675C01017", "CIGNITITEC", "Cigniti Technologies Ltd" => "COFORGE", "Coforge Ltd", [], 1 for 1, record 2026 / 5 / 16),
];

/// Name and symbol changes that kept the ISIN.
pub const KNOWN_RENAMES: &[KnownRename] = &[
    KnownRename {
        isin: "INE010B01027",
        old_symbol: "CADILAHC",
        new_symbol: "ZYDUSLIFE",
        new_name: "Zydus Lifesciences Ltd",
    },
    KnownRename {
        isin: "INE399L01023",
        old_symbol: "ADANIGAS",
        new_symbol: "ATGL",
        new_name: "Adani Total Gas Ltd",
    },
    KnownRename {
        isin: "INE148I01020",
        old_symbol: "IBULHSGFIN",
        new_symbol: "SAMMAANCAP",
        new_name: "Sammaan Capital Ltd",
    },
    KnownRename {
        isin: "INE854D01024",
        old_symbol: "MCDOWELL-N",
        new_symbol: "UNITDSPR",
        new_name: "United Spirits Ltd",
    },
    KnownRename {
        isin: "INE591G01017",
        old_symbol: "NIITTECH",
        new_symbol: "COFORGE",
        new_name: "Coforge Ltd",
    },
    KnownRename {
        isin: "INE255A01020",
        old_symbol: "ESSELPACK",
        new_symbol: "EPL",
        new_name: "EPL Ltd",
    },
    KnownRename {
        isin: "INE214T01019",
        old_symbol: "LTI",
        new_symbol: "LTIM",
        new_name: "LTIMindtree Ltd",
    },
    KnownRename {
        isin: "INE415A01038",
        old_symbol: "HSIL",
        new_symbol: "AGI",
        new_name: "AGI Greenpac Ltd",
    },
    KnownRename {
        isin: "INE721A01013",
        old_symbol: "SRTRANSFIN",
        new_symbol: "SHRIRAMFIN",
        new_name: "Shriram Finance Ltd",
    },
    KnownRename {
        isin: "INE405E01023",
        old_symbol: "MINDAIND",
        new_symbol: "UNOMINDA",
        new_name: "UNO Minda Ltd",
    },
    KnownRename {
        isin: "INE776C01039",
        old_symbol: "GMRINFRA",
        new_symbol: "GMRAIRPORT",
        new_name: "GMR Airports Ltd",
    },
    KnownRename {
        isin: "INE758T01015",
        old_symbol: "ZOMATO",
        new_symbol: "ETERNAL",
        new_name: "Eternal Ltd",
    },
];

fn same_isin(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b)
}

/// An NSE symbol as brokers and Yahoo write it: "HDFC.NS" or "HDFC-EQ" is HDFC.
fn bare_symbol(symbol: &str) -> String {
    let upper = symbol.trim().to_ascii_uppercase();
    let upper = upper
        .strip_suffix(".NS")
        .or_else(|| upper.strip_suffix(".BO"))
        .unwrap_or(&upper)
        .to_string();
    upper
        .strip_suffix("-EQ")
        .or_else(|| upper.strip_suffix(" EQ"))
        .unwrap_or(&upper)
        .trim()
        .to_string()
}

/// The merger an old share went through, found by its ISIN, or by its NSE
/// symbol when no ISIN is given.
pub fn merger_for(isin: Option<&str>, symbol: Option<&str>) -> Option<&'static KnownMerger> {
    let isin = isin.map(str::trim).filter(|s| !s.is_empty());
    if let Some(isin) = isin {
        return KNOWN_MERGERS.iter().find(|m| same_isin(isin, m.old_isin));
    }
    let symbol = bare_symbol(symbol?);
    KNOWN_MERGERS
        .iter()
        .find(|m| m.old_symbol == symbol || m.old_isin == symbol)
}

/// The rename a share went through, found the same way.
pub fn rename_for(isin: Option<&str>, symbol: Option<&str>) -> Option<&'static KnownRename> {
    let isin = isin.map(str::trim).filter(|s| !s.is_empty());
    if let Some(isin) = isin {
        return KNOWN_RENAMES.iter().find(|r| same_isin(isin, r.isin));
    }
    let symbol = bare_symbol(symbol?);
    KNOWN_RENAMES
        .iter()
        .find(|r| r.old_symbol == symbol || r.isin == symbol)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Indian equity share's ISIN: INE, issuer code, security type 01
    /// (equity shares, not debentures or other instruments), valid check digit.
    fn is_indian_equity_isin(isin: &str) -> bool {
        let isin = isin.trim().to_ascii_uppercase();
        if isin.len() != 12 || !isin.starts_with("INE") || &isin[7..9] != "01" {
            return false;
        }
        let bytes = isin.as_bytes();
        if !bytes[..11].iter().all(u8::is_ascii_alphanumeric) || !bytes[11].is_ascii_digit() {
            return false;
        }
        // Letters become two digits (A=10 … Z=35); then the Luhn check.
        let digits: Vec<u32> = isin[..11]
            .chars()
            .flat_map(|c| {
                let v = c.to_digit(36).unwrap_or(0);
                if v >= 10 {
                    vec![v / 10, v % 10]
                } else {
                    vec![v]
                }
            })
            .collect();
        let sum: u32 = digits
            .iter()
            .rev()
            .enumerate()
            .map(|(i, &d)| {
                if i % 2 == 0 {
                    let x = d * 2;
                    x / 10 + x % 10
                } else {
                    d
                }
            })
            .sum();
        let check = (10 - sum % 10) % 10;
        check == u32::from(bytes[11] - b'0')
    }

    #[test]
    fn every_old_isin_is_valid_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for m in KNOWN_MERGERS {
            assert!(is_indian_equity_isin(m.old_isin), "{}", m.old_isin);
            for isin in m.new_isins {
                assert!(is_indian_equity_isin(isin), "{isin}");
            }
            assert!(seen.insert(m.old_isin), "duplicate {}", m.old_isin);
            assert!(m.new_shares > 0 && m.old_shares > 0);
            let _ = m.record_date();
        }
        for r in KNOWN_RENAMES {
            assert!(is_indian_equity_isin(r.isin), "{}", r.isin);
            assert!(seen.insert(r.isin), "duplicate {}", r.isin);
        }
    }

    #[test]
    fn finds_hdfc_by_isin_or_symbol() {
        let m = merger_for(Some("ine001a01036"), None).unwrap();
        assert_eq!(m.new_symbol, "HDFCBANK");
        assert_eq!(m.ratio(), Decimal::new(168, 2));
        assert_eq!(
            m.record_date(),
            NaiveDate::from_ymd_opt(2023, 7, 13).unwrap()
        );
        // T+1: the ex-date is the record date.
        assert_eq!(m.ex_date(), m.record_date());
        // T+2 (GSK Consumer, record date Friday 17 Apr 2020): the day before.
        let gsk = merger_for(Some("INE264A01014"), None).unwrap();
        assert_eq!(gsk.ex_date(), NaiveDate::from_ymd_opt(2020, 4, 16).unwrap());
        assert_eq!(merger_for(None, Some("HDFC.NS")), Some(m));
        assert_eq!(merger_for(None, Some("INE001A01036")), Some(m));
        // An ISIN decides: HDFC Bank's ISIN with the symbol HDFC is not HDFC Ltd.
        assert!(merger_for(Some("INE040A01034"), Some("HDFC")).is_none());
    }

    #[test]
    fn finds_renames() {
        assert_eq!(
            rename_for(None, Some("CADILAHC")).unwrap().new_symbol,
            "ZYDUSLIFE"
        );
        assert_eq!(
            rename_for(Some("INE758T01015"), None).unwrap().new_symbol,
            "ETERNAL"
        );
        assert!(rename_for(None, Some("INFY")).is_none());
    }

    #[test]
    fn checks_isin_digit() {
        assert!(is_indian_equity_isin("INE009A01021"));
        assert!(!is_indian_equity_isin("INE009A01022"));
        assert!(!is_indian_equity_isin("INF179K01UZ7"));
        assert!(!is_indian_equity_isin("HDFC"));
        // A debenture of the same issuer (security type 07) is not a share.
        assert!(!is_indian_equity_isin("INE001A07RE0"));
    }
}
