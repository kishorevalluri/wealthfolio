//! EPF and PPF for one financial year's tax: what counts for Section 80C,
//! the taxable part of EPF interest, and the exempt interest.
//!
//! - Section 80C (old regime only; Section 123 of the 2025 Act from FY
//!   2026-27): PPF deposits and the employee's EPF and VPF contributions,
//!   with all other 80C items capped at ₹1.5 lakh together. The employer's
//!   share isn't the employee's deduction.
//! - From FY 2021-22, interest on the employee's own contributions above
//!   ₹2.5 lakh a year (₹5 lakh in a year with no employer contribution) is
//!   taxable (Section 10(12) provisos, Rule 9D). Rule 9D keeps the excess in
//!   a separate "taxable" account that earns interest like the rest: each
//!   month on the balance at the end of the previous month, credited on 31
//!   March. The limit applies to the person, so all EPF accounts in scope are
//!   added together.
//! - PPF interest is exempt (Section 10(11)), and so is the rest of EPF
//!   interest. Both go in the ITR's exempt income schedule.
//!
//! EPF contributions are DEPOSIT rows; their subtype says whose they are
//! ([`EPF_EMPLOYEE_SUBTYPE`] and the rest). A deposit without one can't be
//! split, so it counts for neither 80C nor the limit, and the summary says
//! how much of it there was.

use std::collections::BTreeMap;

use chrono::{Datelike, Days, Months, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::accounts::{account_types, Account};
use crate::activities::{
    Activity, ACTIVITY_TYPE_DEPOSIT, ACTIVITY_TYPE_INTEREST, ACTIVITY_TYPE_WITHDRAWAL,
};

use super::rates::{epf_rate, fy_end, fy_start, fy_start_year};
use super::service::is_interest_estimate;

/// The employee's own EPF contribution (12% of basic + DA).
pub const EPF_EMPLOYEE_SUBTYPE: &str = "EPF_EMPLOYEE";
/// Voluntary contribution on top: the employee's money too.
pub const EPF_VPF_SUBTYPE: &str = "EPF_VPF";
/// The employer's share credited to EPF (not the pension part).
pub const EPF_EMPLOYER_SUBTYPE: &str = "EPF_EMPLOYER";
/// The balance an account started with in this app (no contribution).
pub const PF_OPENING_BALANCE_SUBTYPE: &str = "PF_OPENING_BALANCE";

/// Section 80C limit for all items together.
const SEC_80C_LIMIT: Decimal = Decimal::from_parts(150_000, 0, 0, false, 0);
const EPF_LIMIT_WITH_EMPLOYER: Decimal = Decimal::from_parts(250_000, 0, 0, false, 0);
const EPF_LIMIT_WITHOUT_EMPLOYER: Decimal = Decimal::from_parts(500_000, 0, 0, false, 0);
/// The first year with taxable EPF interest (FY 2021-22).
const EPF_TAXABLE_FROM_FY: i32 = 2021;
/// A withdrawal before five years of continuous service is taxable.
const EPF_SERVICE_YEARS: u32 = 5;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndianProvidentFundSummary {
    pub has_epf: bool,
    pub has_ppf: bool,
    /// PPF deposits in the year.
    pub ppf_deposits: Decimal,
    /// Employee EPF + VPF contributions in the year.
    pub epf_employee_contributions: Decimal,
    pub epf_employer_contributions: Decimal,
    /// EPF deposits that don't say whose they are.
    pub epf_unsplit_deposits: Decimal,
    /// PPF deposits + employee EPF/VPF, before the ₹1.5 lakh cap.
    pub sec80c_eligible: Decimal,
    /// The same, capped at ₹1.5 lakh (other 80C items share the cap).
    pub sec80c_capped: Decimal,
    /// Employee contributions above this year's limit.
    pub epf_taxable_contributions: Decimal,
    /// The limit used this year (₹2.5 lakh, or ₹5 lakh with no employer share).
    pub epf_contribution_limit: Decimal,
    /// Interest earned this year on the taxable contributions (Schedule OS).
    pub epf_taxable_interest: Decimal,
    /// Real interest credited this year: PPF, and EPF less the taxable part.
    pub ppf_interest_exempt: Decimal,
    pub epf_interest_exempt: Decimal,
    pub warnings: Vec<String>,
}

fn round_rupee(value: Decimal) -> Decimal {
    value.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
}

fn local_date(activity: &Activity, tz: chrono_tz::Tz) -> NaiveDate {
    activity.activity_date.with_timezone(&tz).date_naive()
}

fn month_end(date: NaiveDate) -> NaiveDate {
    let first = date.with_day(1).expect("day 1 exists");
    first + Months::new(1) - Days::new(1)
}

/// Whole rupees with Indian digit grouping, e.g. ₹3,60,000.
fn inr(value: Decimal) -> String {
    let digits = round_rupee(value).abs().trunc().normalize().to_string();
    let sign = if value < Decimal::ZERO { "-" } else { "" };
    if digits.len() <= 3 {
        return format!("{sign}₹{digits}");
    }
    let (head, last3) = digits.split_at(digits.len() - 3);
    let mut groups: Vec<&str> = Vec::new();
    let mut rest = head;
    while rest.len() > 2 {
        let (a, b) = rest.split_at(rest.len() - 2);
        groups.insert(0, b);
        rest = a;
    }
    groups.insert(0, rest);
    format!("{sign}₹{},{last3}", groups.join(","))
}

/// The year's EPF and PPF tax figures for the accounts in scope.
pub fn summarize_provident_fund(
    accounts: &[Account],
    activities: &[Activity],
    fy: i32,
    tz: chrono_tz::Tz,
) -> IndianProvidentFundSummary {
    let kind_of: BTreeMap<&str, &str> = accounts
        .iter()
        .filter(|a| {
            matches!(
                a.account_type.as_str(),
                account_types::EPF | account_types::PPF
            )
        })
        .map(|a| (a.id.as_str(), a.account_type.as_str()))
        .collect();
    let mut summary = IndianProvidentFundSummary::default();
    if kind_of.is_empty() {
        return summary;
    }
    summary.has_epf = kind_of.values().any(|k| *k == account_types::EPF);
    summary.has_ppf = kind_of.values().any(|k| *k == account_types::PPF);
    let (from, to) = (fy_start(fy), fy_end(fy));

    let rows: Vec<(&Activity, &str, NaiveDate)> = activities
        .iter()
        .filter(|a| a.is_posted() && !is_interest_estimate(a))
        .filter_map(|a| {
            kind_of
                .get(a.account_id.as_str())
                .map(|kind| (a, *kind, local_date(a, tz)))
        })
        .collect();

    // Employee contributions and whether the employer paid in, by FY and month.
    let mut employee_by_month: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    let mut employer_years: std::collections::BTreeSet<i32> = Default::default();
    let mut epf_interest_credited = Decimal::ZERO;
    for (a, kind, date) in &rows {
        let in_year = *date >= from && *date <= to;
        let amount = a.amt();
        match (*kind, a.effective_type()) {
            (account_types::PPF, ACTIVITY_TYPE_DEPOSIT)
                if in_year && a.subtype.as_deref() != Some(PF_OPENING_BALANCE_SUBTYPE) =>
            {
                summary.ppf_deposits += amount;
            }
            (account_types::PPF, ACTIVITY_TYPE_INTEREST) if in_year => {
                summary.ppf_interest_exempt += amount;
            }
            (account_types::EPF, ACTIVITY_TYPE_DEPOSIT) => match a.subtype.as_deref() {
                Some(EPF_EMPLOYEE_SUBTYPE) | Some(EPF_VPF_SUBTYPE) => {
                    *employee_by_month.entry(month_end(*date)).or_default() += amount;
                    if in_year {
                        summary.epf_employee_contributions += amount;
                    }
                }
                Some(EPF_EMPLOYER_SUBTYPE) => {
                    employer_years.insert(fy_start_year(*date));
                    if in_year {
                        summary.epf_employer_contributions += amount;
                    }
                }
                Some(PF_OPENING_BALANCE_SUBTYPE) => {}
                _ => {
                    if in_year {
                        summary.epf_unsplit_deposits += amount;
                    }
                }
            },
            (account_types::EPF, ACTIVITY_TYPE_INTEREST) if in_year => {
                epf_interest_credited += amount;
            }
            _ => {}
        }
    }

    summary.sec80c_eligible = summary.ppf_deposits + summary.epf_employee_contributions;
    summary.sec80c_capped = summary.sec80c_eligible.min(SEC_80C_LIMIT);

    // Rule 9D taxable account, from FY 2021-22 up to this year.
    let mut taxable_balance = Decimal::ZERO;
    let mut year_interest = Decimal::ZERO;
    for year in EPF_TAXABLE_FROM_FY..=fy {
        let limit = if employer_years.contains(&year) {
            EPF_LIMIT_WITH_EMPLOYER
        } else {
            EPF_LIMIT_WITHOUT_EMPLOYER
        };
        let rate = epf_rate(year).rate_pct;
        let mut contributed = Decimal::ZERO;
        let mut excess_this_year = Decimal::ZERO;
        let mut interest = Decimal::ZERO;
        let mut month = fy_start(year);
        while month <= fy_end(year) {
            // Earns on the balance at the end of the previous month.
            interest += taxable_balance * rate / Decimal::from(1200);
            let paid = employee_by_month
                .get(&month_end(month))
                .copied()
                .unwrap_or_default();
            let before = contributed;
            contributed += paid;
            let excess =
                (contributed - limit).max(Decimal::ZERO) - (before - limit).max(Decimal::ZERO);
            excess_this_year += excess;
            taxable_balance += excess;
            month = month + Months::new(1);
        }
        let interest = round_rupee(interest);
        taxable_balance += interest;
        if year == fy {
            summary.epf_contribution_limit = limit;
            summary.epf_taxable_contributions = excess_this_year;
            year_interest = interest;
        }
    }
    if fy >= EPF_TAXABLE_FROM_FY {
        summary.epf_taxable_interest = year_interest;
    }
    summary.epf_interest_exempt =
        (epf_interest_credited - summary.epf_taxable_interest).max(Decimal::ZERO);

    if summary.epf_unsplit_deposits > Decimal::ZERO {
        summary.warnings.push(format!(
            "{} of EPF deposits this year don't say whether they are your share, VPF or \
             your employer's, so they aren't counted for Section 80C or the ₹2.5 lakh limit \
             on tax-free interest. Importing the EPFO passbook splits them.",
            inr(summary.epf_unsplit_deposits)
        ));
    }
    if summary.sec80c_eligible > SEC_80C_LIMIT {
        summary.warnings.push(format!(
            "PPF and EPF add up to {} for Section 80C; only ₹1.5 lakh can be claimed, \
             with life insurance, ELSS and the rest of 80C sharing it.",
            inr(summary.sec80c_eligible)
        ));
    }

    // A withdrawal before five years of service: EPF transfers between
    // employers keep the service, so count from the first EPF entry.
    let first_epf = rows
        .iter()
        .filter(|(_, kind, _)| *kind == account_types::EPF)
        .map(|(_, _, date)| *date)
        .min();
    let early_withdrawal = rows.iter().any(|(a, kind, date)| {
        *kind == account_types::EPF
            && a.effective_type() == ACTIVITY_TYPE_WITHDRAWAL
            && *date >= from
            && *date <= to
            && first_epf.is_some_and(|first| first + Months::new(12 * EPF_SERVICE_YEARS) > *date)
    });
    if early_withdrawal {
        summary.warnings.push(
            "An EPF withdrawal this year came less than five years after your first EPF entry \
             here. A withdrawal before five years of continuous service is taxable (unless it \
             was a transfer, or the job ended for ill health or similar reasons), and EPFO \
             deducts TDS. Check Form 26AS and add it under salary and other sources."
                .to_string(),
        );
    }
    summary
}

#[cfg(test)]
mod tests {
    #[test]
    fn inr_uses_indian_grouping() {
        use rust_decimal_macros::dec;
        assert_eq!(super::inr(dec!(999)), "₹999");
        assert_eq!(super::inr(dec!(360000)), "₹3,60,000");
        assert_eq!(super::inr(dec!(12345678.4)), "₹1,23,45,678");
    }

    use super::*;
    use crate::activities::ActivityStatus;
    use chrono::{TimeZone, Utc};
    use rust_decimal_macros::dec;

    const TZ: chrono_tz::Tz = chrono_tz::Asia::Kolkata;

    fn account(id: &str, kind: &str) -> Account {
        Account {
            id: id.into(),
            name: id.into(),
            account_type: kind.into(),
            currency: "INR".into(),
            is_active: true,
            ..Account::default()
        }
    }

    fn row(
        account: &str,
        kind: &str,
        subtype: Option<&str>,
        date: (i32, u32, u32),
        amount: Decimal,
    ) -> Activity {
        let now = Utc::now();
        Activity {
            id: format!("{account}-{kind}-{date:?}-{subtype:?}"),
            account_id: account.into(),
            asset_id: None,
            activity_type: kind.into(),
            activity_type_override: None,
            source_type: None,
            subtype: subtype.map(str::to_string),
            status: ActivityStatus::Posted,
            activity_date: Utc
                .with_ymd_and_hms(date.0, date.1, date.2, 0, 0, 0)
                .unwrap(),
            settlement_date: None,
            quantity: None,
            unit_price: None,
            amount: Some(amount),
            fee: None,
            tax: None,
            currency: "INR".into(),
            fx_rate: None,
            notes: None,
            metadata: None,
            source_system: None,
            source_record_id: None,
            source_group_id: None,
            idempotency_key: None,
            import_run_id: None,
            is_user_modified: false,
            needs_review: false,
            created_at: now,
            updated_at: now,
        }
    }

    /// Monthly EPF rows for FY `fy`: employee and employer shares.
    fn monthly(fy: i32, employee: Decimal, employer: Option<Decimal>) -> Vec<Activity> {
        let mut rows = Vec::new();
        let mut month = fy_start(fy);
        while month <= fy_end(fy) {
            let d = (month.year(), month.month(), 15);
            rows.push(row(
                "epf",
                "DEPOSIT",
                Some(EPF_EMPLOYEE_SUBTYPE),
                d,
                employee,
            ));
            if let Some(er) = employer {
                rows.push(row("epf", "DEPOSIT", Some(EPF_EMPLOYER_SUBTYPE), d, er));
            }
            month = month + Months::new(1);
        }
        rows
    }

    #[test]
    fn sec80c_counts_ppf_and_the_employee_share_only() {
        let accounts = [account("epf", "EPF"), account("ppf", "PPF")];
        let mut rows = monthly(2025, dec!(6000), Some(dec!(6000)));
        rows.push(row("ppf", "DEPOSIT", None, (2025, 4, 3), dec!(50000)));
        rows.push(row(
            "ppf",
            "DEPOSIT",
            Some(PF_OPENING_BALANCE_SUBTYPE),
            (2025, 4, 1),
            dec!(400000),
        ));
        let s = summarize_provident_fund(&accounts, &rows, 2025, TZ);
        assert_eq!(s.ppf_deposits, dec!(50000));
        assert_eq!(s.epf_employee_contributions, dec!(72000));
        assert_eq!(s.epf_employer_contributions, dec!(72000));
        assert_eq!(s.sec80c_eligible, dec!(122000));
        assert_eq!(s.sec80c_capped, dec!(122000));
        assert_eq!(s.epf_taxable_interest, Decimal::ZERO);
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn contributions_above_the_limit_earn_taxable_interest_from_the_next_month() {
        // ₹30,000 a month: the limit of ₹2.5 lakh is passed in the 9th month
        // (Dec): 270,000 - 250,000 = 20,000 taxable in Dec, then 30,000 in
        // each of Jan, Feb and Mar.
        let accounts = [account("epf", "EPF")];
        let rows = monthly(2025, dec!(30000), Some(dec!(1800)));
        let s = summarize_provident_fund(&accounts, &rows, 2025, TZ);
        assert_eq!(s.epf_contribution_limit, dec!(250000));
        assert_eq!(s.epf_taxable_contributions, dec!(110000));
        // Interest at 8.25%/12 on 20,000 (Jan), 50,000 (Feb), 80,000 (Mar)
        // = 1,031.25.
        assert_eq!(s.epf_taxable_interest, dec!(1031));
        assert!(s.sec80c_capped == dec!(150000));
        assert!(s.warnings.iter().any(|w| w.contains("Section 80C")));
    }

    #[test]
    fn the_taxable_account_keeps_earning_in_later_years() {
        let accounts = [account("epf", "EPF")];
        let mut rows = monthly(2024, dec!(30000), Some(dec!(1800)));
        rows.extend(monthly(2025, dec!(10000), Some(dec!(1800))));
        let s = summarize_provident_fund(&accounts, &rows, 2025, TZ);
        assert_eq!(s.epf_taxable_contributions, Decimal::ZERO);
        // FY24-25 left 110,000 + 1,031 interest = 111,031 taxable, earning
        // 8.25% for all of FY25-26: 9,160.06.
        assert_eq!(s.epf_taxable_interest, dec!(9160));
    }

    #[test]
    fn no_employer_share_raises_the_limit_to_five_lakh() {
        let accounts = [account("epf", "EPF")];
        let rows = monthly(2025, dec!(30000), None);
        let s = summarize_provident_fund(&accounts, &rows, 2025, TZ);
        assert_eq!(s.epf_contribution_limit, dec!(500000));
        assert_eq!(s.epf_taxable_contributions, Decimal::ZERO);
    }

    #[test]
    fn unsplit_deposits_and_early_withdrawals_are_flagged() {
        let accounts = [account("epf", "EPF")];
        let rows = vec![
            row("epf", "DEPOSIT", None, (2023, 6, 15), dec!(20000)),
            row("epf", "DEPOSIT", None, (2025, 6, 15), dec!(20000)),
            row("epf", "WITHDRAWAL", None, (2025, 9, 1), dec!(30000)),
        ];
        let s = summarize_provident_fund(&accounts, &rows, 2025, TZ);
        assert_eq!(s.epf_unsplit_deposits, dec!(20000));
        assert_eq!(s.sec80c_eligible, Decimal::ZERO);
        assert_eq!(s.warnings.len(), 2);
        assert!(s.warnings[1].contains("five years"));
    }

    #[test]
    fn credited_interest_is_split_into_exempt_and_taxable() {
        let accounts = [account("epf", "EPF"), account("ppf", "PPF")];
        let mut rows = monthly(2025, dec!(30000), Some(dec!(1800)));
        rows.push(row("epf", "INTEREST", None, (2026, 3, 31), dec!(20000)));
        rows.push(row("ppf", "INTEREST", None, (2026, 3, 31), dec!(7100)));
        let mut estimate = row("ppf", "INTEREST", None, (2026, 3, 31), dec!(999));
        estimate.source_system = Some(super::super::PF_ESTIMATE_SOURCE.into());
        rows.push(estimate);
        let s = summarize_provident_fund(&accounts, &rows, 2025, TZ);
        assert_eq!(s.ppf_interest_exempt, dec!(7100));
        assert_eq!(s.epf_interest_exempt, dec!(20000) - s.epf_taxable_interest);
    }

    #[test]
    fn years_before_2021_have_no_taxable_interest() {
        let accounts = [account("epf", "EPF")];
        let rows = monthly(2020, dec!(30000), Some(dec!(1800)));
        let s = summarize_provident_fund(&accounts, &rows, 2020, TZ);
        assert_eq!(s.epf_taxable_interest, Decimal::ZERO);
    }
}
