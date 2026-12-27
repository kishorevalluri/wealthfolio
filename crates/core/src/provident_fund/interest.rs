//! Interest earned but not yet credited on EPF and PPF accounts.
//!
//! Both credit interest once a year, on 31 March, but earn it month by month:
//!
//! - EPF: each month earns interest on the balance at the end of the previous
//!   month, less anything withdrawn during the month (a month's contribution
//!   starts earning from the following month).
//! - PPF: each month earns interest on the lowest balance between the close
//!   of the 5th and the end of the month.
//!
//! The monthly amounts are added up (no compounding within the year) and
//! rounded to the rupee. A year counts as credited once the account has a
//! real interest entry dated from a week before its 31 March up to a year
//! after it (EPFO credits the year's interest months later, dated 31 March).
//!
//! The estimate for a finished year whose interest isn't in yet is dated
//! 31 March; the estimate for the running year is dated the last day of the
//! last full month. Estimates of earlier years count as credited when the
//! next year's interest is worked out, so a balance with no statements keeps
//! growing at the official rates.

use chrono::{Datelike, Days, Months, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};

use super::rates::{epf_rate, fy_end, fy_start, fy_start_year, ppf_rate};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvidentFundKind {
    Epf,
    Ppf,
}

/// One cash movement in the account (positive in, negative out), with
/// whether it is a real interest credit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CashMovement {
    pub date: NaiveDate,
    pub amount: Decimal,
    pub is_interest: bool,
}

/// Interest the account has earned for a financial year that isn't credited.
#[derive(Debug, Clone, PartialEq)]
pub struct InterestEstimate {
    pub fy_start_year: i32,
    pub date: NaiveDate,
    pub amount: Decimal,
    /// The rate used (for PPF, the rate in force at the last month counted).
    pub rate_pct: Decimal,
    /// False when a rate isn't declared yet and the latest one stood in.
    pub rate_declared: bool,
    /// The running year (more months will be added).
    pub year_to_date: bool,
}

pub(super) const CREDIT_WINDOW_BEFORE_DAYS: u64 = 7;
const CREDIT_WINDOW_AFTER_DAYS: u64 = 358;

fn month_end(year: i32, month: u32) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month");
    first + Months::new(1) - Days::new(1)
}

fn is_credited(movements: &[CashMovement], fy: i32) -> bool {
    let end = fy_end(fy);
    let from = end - Days::new(CREDIT_WINDOW_BEFORE_DAYS);
    let to = end + Days::new(CREDIT_WINDOW_AFTER_DAYS);
    movements
        .iter()
        .any(|m| m.is_interest && m.amount > Decimal::ZERO && m.date >= from && m.date < to)
}

struct Ledger {
    /// Sorted by date.
    events: Vec<(NaiveDate, Decimal)>,
}

impl Ledger {
    fn balance_at_end_of(&self, date: NaiveDate) -> Decimal {
        self.events
            .iter()
            .take_while(|(d, _)| *d <= date)
            .map(|(_, a)| *a)
            .sum()
    }

    fn insert(&mut self, date: NaiveDate, amount: Decimal) {
        let at = self.events.partition_point(|(d, _)| *d <= date);
        self.events.insert(at, (date, amount));
    }

    /// EPF: balance at the end of the previous month, less withdrawals in it.
    fn epf_base(&self, year: i32, month: u32) -> Decimal {
        let start = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month");
        let end = month_end(year, month);
        let opening = self.balance_at_end_of(start - Days::new(1));
        let withdrawn: Decimal = self
            .events
            .iter()
            .filter(|(d, a)| *d >= start && *d <= end && *a < Decimal::ZERO)
            .map(|(_, a)| *a)
            .sum();
        (opening + withdrawn).max(Decimal::ZERO)
    }

    /// PPF: lowest balance between the close of the 5th and the month end.
    fn ppf_base(&self, year: i32, month: u32) -> Decimal {
        let fifth = NaiveDate::from_ymd_opt(year, month, 5).expect("valid day");
        let end = month_end(year, month);
        let mut balance = self.balance_at_end_of(fifth);
        let mut lowest = balance;
        for (_, amount) in self.events.iter().filter(|(d, _)| *d > fifth && *d <= end) {
            balance += *amount;
            lowest = lowest.min(balance);
        }
        lowest.max(Decimal::ZERO)
    }
}

/// The estimates the account should carry on `today`.
pub fn estimate_uncredited_interest(
    kind: ProvidentFundKind,
    movements: &[CashMovement],
    today: NaiveDate,
) -> Vec<InterestEstimate> {
    let Some(first) = movements.iter().map(|m| m.date).min() else {
        return Vec::new();
    };
    let mut ledger = Ledger {
        events: {
            let mut events: Vec<(NaiveDate, Decimal)> =
                movements.iter().map(|m| (m.date, m.amount)).collect();
            events.sort_by_key(|(d, _)| *d);
            events
        },
    };
    let mut estimates = Vec::new();
    let current_fy = fy_start_year(today);
    for fy in fy_start_year(first)..=current_fy {
        if is_credited(movements, fy) {
            continue;
        }
        let mut total = Decimal::ZERO;
        let mut last_rate = None;
        let mut last_month_end = None;
        let mut month_start = fy_start(fy);
        while month_start <= fy_end(fy) {
            let (year, month) = (month_start.year(), month_start.month());
            let end = month_end(year, month);
            if end >= today {
                break;
            }
            let (base, rate) = match kind {
                ProvidentFundKind::Epf => (ledger.epf_base(year, month), epf_rate(fy)),
                ProvidentFundKind::Ppf => (ledger.ppf_base(year, month), ppf_rate(month_start)),
            };
            total += base * rate.rate_pct / Decimal::from(1200);
            last_rate = Some(rate);
            last_month_end = Some(end);
            month_start = month_start + Months::new(1);
        }
        let (Some(rate), Some(date)) = (last_rate, last_month_end) else {
            continue;
        };
        let amount = total.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
        if amount <= Decimal::ZERO {
            continue;
        }
        let year_to_date = date < fy_end(fy);
        estimates.push(InterestEstimate {
            fy_start_year: fy,
            date,
            amount,
            rate_pct: rate.rate_pct,
            rate_declared: rate.declared,
            year_to_date,
        });
        if !year_to_date {
            ledger.insert(date, amount);
        }
    }
    estimates
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn money(date: NaiveDate, amount: Decimal) -> CashMovement {
        CashMovement {
            date,
            amount,
            is_interest: false,
        }
    }

    fn interest(date: NaiveDate, amount: Decimal) -> CashMovement {
        CashMovement {
            date,
            amount,
            is_interest: true,
        }
    }

    #[test]
    fn epf_contribution_earns_from_the_next_month() {
        // 10,000 on 15 Apr 2025 at 8.25%: May to March = 11 months.
        let movements = [money(d(2025, 4, 15), dec!(10000))];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Epf, &movements, d(2026, 4, 10));
        assert_eq!(estimates.len(), 1);
        let fy25 = &estimates[0];
        assert_eq!(fy25.fy_start_year, 2025);
        assert_eq!(fy25.date, d(2026, 3, 31));
        // 10000 * 8.25 / 1200 * 11 = 756.25
        assert_eq!(fy25.amount, dec!(756));
        assert!(!fy25.year_to_date);
        assert!(fy25.rate_declared);
    }

    #[test]
    fn credited_year_has_no_estimate_and_running_year_is_year_to_date() {
        let movements = [
            money(d(2025, 4, 15), dec!(10000)),
            interest(d(2026, 3, 31), dec!(756)),
        ];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Epf, &movements, d(2026, 7, 2));
        assert_eq!(estimates.len(), 1);
        let ytd = &estimates[0];
        assert_eq!(ytd.fy_start_year, 2026);
        assert_eq!(ytd.date, d(2026, 6, 30));
        // 10756 * 8.25 / 1200 * 3 = 221.84
        assert_eq!(ytd.amount, dec!(222));
        assert!(ytd.year_to_date);
        assert!(!ytd.rate_declared);
    }

    #[test]
    fn interest_credited_months_later_still_counts_for_the_year() {
        // EPFO posts the year's interest in the summer, dated 31 March, but a
        // bank may date it on the day it is credited.
        let movements = [
            money(d(2025, 4, 15), dec!(10000)),
            interest(d(2026, 7, 20), dec!(756)),
        ];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Epf, &movements, d(2026, 8, 2));
        assert!(estimates.iter().all(|e| e.fy_start_year == 2026));
    }

    #[test]
    fn uncredited_estimates_compound_into_later_years() {
        let movements = [money(d(2023, 3, 20), dec!(100000))];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Epf, &movements, d(2025, 4, 2));
        let years: Vec<i32> = estimates.iter().map(|e| e.fy_start_year).collect();
        // FY22-23 earns nothing: the deposit came in its last month.
        assert_eq!(years, vec![2023, 2024]);
        // FY23-24: 100,000 at 8.25% for 12 months = 8,250.
        assert_eq!(estimates[0].amount, dec!(8250));
        // FY24-25 earns on 108,250: 8,930.63.
        assert_eq!(estimates[1].amount, dec!(8931));
    }

    #[test]
    fn epf_withdrawal_stops_interest_in_its_month() {
        let movements = [
            money(d(2025, 3, 10), dec!(12000)),
            money(d(2025, 4, 20), dec!(-12000)),
        ];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Epf, &movements, d(2026, 4, 5));
        assert!(estimates.iter().all(|e| e.fy_start_year != 2025));
    }

    #[test]
    fn ppf_deposit_by_the_fifth_earns_that_month() {
        // 1,50,000 on 5 Apr 2025 at 7.1% for 12 months = 10,650.
        let on_time = [money(d(2025, 4, 5), dec!(150000))];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Ppf, &on_time, d(2026, 4, 1));
        assert_eq!(estimates[0].amount, dec!(10650));

        // Deposited on the 6th: April earns nothing, so 11 months = 9,762.50.
        let late = [money(d(2025, 4, 6), dec!(150000))];
        let estimates = estimate_uncredited_interest(ProvidentFundKind::Ppf, &late, d(2026, 4, 1));
        assert_eq!(estimates[0].amount, dec!(9763));
    }

    #[test]
    fn ppf_withdrawal_after_the_fifth_lowers_that_month() {
        let movements = [
            money(d(2024, 4, 1), dec!(100000)),
            interest(d(2025, 3, 31), dec!(7100)),
            money(d(2025, 4, 20), dec!(-50000)),
        ];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Ppf, &movements, d(2025, 5, 1));
        // April: lowest balance 57,100 at 7.1% / 12 = 337.84.
        assert_eq!(estimates.len(), 1);
        assert_eq!(estimates[0].amount, dec!(338));
        assert_eq!(estimates[0].date, d(2025, 4, 30));
    }

    #[test]
    fn no_estimate_before_the_first_full_month() {
        let movements = [money(d(2026, 12, 3), dec!(5000))];
        let estimates =
            estimate_uncredited_interest(ProvidentFundKind::Ppf, &movements, d(2026, 12, 27));
        assert!(estimates.is_empty());
    }
}
