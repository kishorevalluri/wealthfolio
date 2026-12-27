//! Official EPF and PPF interest rates.
//!
//! EPF: one rate per financial year, declared by the EPFO board and ratified
//! by the government, usually months after the year ends. PPF: set by the
//! finance ministry each quarter (small savings schemes).
//!
//! When a period has no declared rate yet, the latest known rate stands in
//! and the estimate says so (`declared == false`). Add new rates at the end
//! of each table as they are announced.

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// The financial year (April to March) a date falls in, by its starting
/// calendar year: 15 Jan 2026 → 2025 (FY 2025-26).
pub fn fy_start_year(date: NaiveDate) -> i32 {
    if date.month() >= 4 {
        date.year()
    } else {
        date.year() - 1
    }
}

/// Last day of a financial year: 31 March of the following calendar year.
pub fn fy_end(fy_start_year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(fy_start_year + 1, 3, 31).expect("31 March is a valid date")
}

/// First day of a financial year: 1 April.
pub fn fy_start(fy_start_year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(fy_start_year, 4, 1).expect("1 April is a valid date")
}

/// A rate, and whether it was officially declared for the period asked
/// about (otherwise it is the latest known rate, used as an estimate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLookup {
    pub rate_pct: Decimal,
    pub declared: bool,
}

/// EPF rates by financial year (starting calendar year). Years before the
/// table (rates were 11-12% in the 1990s) fall back to its first rate, marked
/// not declared: only an old account with no statements would use it.
const EPF_RATES: &[(i32, Decimal)] = &[
    (2001, dec!(9.5)),
    (2002, dec!(9.5)),
    (2003, dec!(9.5)),
    (2004, dec!(9.5)),
    (2005, dec!(8.5)),
    (2006, dec!(8.5)),
    (2007, dec!(8.5)),
    (2008, dec!(8.5)),
    (2009, dec!(8.5)),
    (2010, dec!(9.5)),
    (2011, dec!(8.25)),
    (2012, dec!(8.5)),
    (2013, dec!(8.75)),
    (2014, dec!(8.75)),
    (2015, dec!(8.8)),
    (2016, dec!(8.65)),
    (2017, dec!(8.55)),
    (2018, dec!(8.65)),
    (2019, dec!(8.5)),
    (2020, dec!(8.5)),
    (2021, dec!(8.1)),
    (2022, dec!(8.15)),
    (2023, dec!(8.25)),
    (2024, dec!(8.25)),
    (2025, dec!(8.25)),
];

/// PPF rates, each in force from its date until the next row.
const PPF_RATES: &[((i32, u32, u32), Decimal)] = &[
    ((2003, 3, 1), dec!(8.0)),
    ((2011, 12, 1), dec!(8.6)),
    ((2012, 4, 1), dec!(8.8)),
    ((2013, 4, 1), dec!(8.7)),
    ((2016, 4, 1), dec!(8.1)),
    ((2016, 10, 1), dec!(8.0)),
    ((2017, 4, 1), dec!(7.9)),
    ((2017, 7, 1), dec!(7.8)),
    ((2018, 1, 1), dec!(7.6)),
    ((2018, 10, 1), dec!(8.0)),
    ((2019, 7, 1), dec!(7.9)),
    ((2020, 4, 1), dec!(7.1)),
];

/// The last day the PPF table is known to cover (the quarter of the latest
/// announcement). Later dates use the last rate as an estimate.
const PPF_RATES_KNOWN_UNTIL: (i32, u32, u32) = (2026, 12, 31);

pub fn epf_rate(fy_start_year: i32) -> RateLookup {
    if let Some((_, rate)) = EPF_RATES.iter().find(|(fy, _)| *fy == fy_start_year) {
        return RateLookup {
            rate_pct: *rate,
            declared: true,
        };
    }
    let (first_fy, first_rate) = EPF_RATES[0];
    let (_, last_rate) = EPF_RATES[EPF_RATES.len() - 1];
    RateLookup {
        rate_pct: if fy_start_year < first_fy {
            first_rate
        } else {
            last_rate
        },
        declared: false,
    }
}

pub fn ppf_rate(date: NaiveDate) -> RateLookup {
    let ymd = (date.year(), date.month(), date.day());
    let rate = PPF_RATES
        .iter()
        .rev()
        .find(|(from, _)| *from <= ymd)
        .map(|(_, rate)| *rate)
        .unwrap_or(PPF_RATES[0].1);
    RateLookup {
        rate_pct: rate,
        declared: ymd >= PPF_RATES[0].0 && ymd <= PPF_RATES_KNOWN_UNTIL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn financial_year_boundaries() {
        assert_eq!(fy_start_year(d(2026, 3, 31)), 2025);
        assert_eq!(fy_start_year(d(2026, 4, 1)), 2026);
        assert_eq!(fy_end(2025), d(2026, 3, 31));
        assert_eq!(fy_start(2025), d(2025, 4, 1));
    }

    #[test]
    fn epf_rates_known_and_estimated() {
        assert_eq!(epf_rate(2021).rate_pct, dec!(8.1));
        assert!(epf_rate(2021).declared);
        let next = epf_rate(2026);
        assert_eq!(next.rate_pct, dec!(8.25));
        assert!(!next.declared);
    }

    #[test]
    fn ppf_rate_changes_by_quarter() {
        assert_eq!(ppf_rate(d(2019, 6, 30)).rate_pct, dec!(8.0));
        assert_eq!(ppf_rate(d(2019, 7, 1)).rate_pct, dec!(7.9));
        assert_eq!(ppf_rate(d(2026, 12, 1)).rate_pct, dec!(7.1));
        assert!(ppf_rate(d(2026, 12, 1)).declared);
        assert!(!ppf_rate(d(2027, 1, 1)).declared);
    }
}
