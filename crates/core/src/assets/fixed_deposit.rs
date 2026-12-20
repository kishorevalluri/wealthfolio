//! Bank fixed deposits kept as alternative assets.
//!
//! The terms live in the asset's metadata as flat string keys (`fd_*`, with
//! `sub_type` = [`FIXED_DEPOSIT_SUB_TYPE`]), like the other alternative-asset
//! details, so the details editor keeps them. The
//! value on any day is worked out from them, the way Indian banks do it:
//! interest compounds at the end of each full period (quarterly by default)
//! counted from the start date, and the part period since then earns simple
//! interest. A payout deposit pays its interest out, so its value stays at
//! the principal. Deposits of less than six months earn simple interest.

use chrono::{Months, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `sub_type` of a fixed deposit (an alternative asset of kind Other).
pub const FIXED_DEPOSIT_SUB_TYPE: &str = "fixed_deposit";
pub const FD_PRINCIPAL_KEY: &str = "fd_principal";
pub const FD_RATE_KEY: &str = "fd_rate_pct";
pub const FD_START_KEY: &str = "fd_start_date";
pub const FD_MATURITY_KEY: &str = "fd_maturity_date";
pub const FD_COMPOUNDING_KEY: &str = "fd_compounding";
pub const FD_PAYOUT_KEY: &str = "fd_payout";
pub const FD_CLOSED_KEY: &str = "fd_closed_on";

const DAYS_IN_YEAR: i64 = 365;
const HUNDRED: Decimal = Decimal::ONE_HUNDRED;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FdCompounding {
    Monthly,
    #[default]
    Quarterly,
    HalfYearly,
    Yearly,
    /// No compounding: simple interest for the whole term.
    Simple,
}

impl FdCompounding {
    fn months(self) -> Option<u32> {
        match self {
            Self::Monthly => Some(1),
            Self::Quarterly => Some(3),
            Self::HalfYearly => Some(6),
            Self::Yearly => Some(12),
            Self::Simple => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FdPayout {
    /// Interest is added to the deposit and paid at maturity.
    #[default]
    Cumulative,
    /// Interest is paid out as it falls due; the deposit stays at the principal.
    Payout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixedDepositTerms {
    pub principal: Decimal,
    /// Annual rate in percent, e.g. 7.1.
    pub rate_pct: Decimal,
    pub start_date: NaiveDate,
    pub maturity_date: NaiveDate,
    #[serde(default)]
    pub compounding: FdCompounding,
    #[serde(default)]
    pub payout: FdPayout,
    /// Day the money was taken out (at maturity or early). From then on the
    /// deposit is worth nothing here.
    #[serde(default)]
    pub closed_on: Option<NaiveDate>,
}

impl FixedDepositTerms {
    /// The terms stored on an asset, if it is a fixed deposit.
    pub fn from_metadata(metadata: Option<&Value>) -> Option<Self> {
        let metadata = metadata?;
        if metadata.get("sub_type")?.as_str()? != FIXED_DEPOSIT_SUB_TYPE {
            return None;
        }
        let text = |key: &str| {
            metadata
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
        };
        let date =
            |key: &str| text(key).and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok());
        let enum_value = |key: &str| text(key).map(|v| Value::String(v.to_string()));
        let terms = Self {
            principal: text(FD_PRINCIPAL_KEY)?.parse().ok()?,
            rate_pct: text(FD_RATE_KEY)?.parse().ok()?,
            start_date: date(FD_START_KEY)?,
            maturity_date: date(FD_MATURITY_KEY)?,
            compounding: enum_value(FD_COMPOUNDING_KEY)
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            payout: enum_value(FD_PAYOUT_KEY)
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            closed_on: date(FD_CLOSED_KEY),
        };
        (terms.principal > Decimal::ZERO
            && terms.rate_pct >= Decimal::ZERO
            && terms.maturity_date > terms.start_date)
            .then_some(terms)
    }

    fn rate(&self) -> Decimal {
        self.rate_pct / HUNDRED
    }

    fn simple_interest(&self, principal: Decimal, days: i64) -> Decimal {
        principal * self.rate() * Decimal::from(days) / Decimal::from(DAYS_IN_YEAR)
    }

    fn compounds(&self) -> Option<u32> {
        let short = self.start_date.checked_add_months(Months::new(6))? > self.maturity_date;
        if short {
            None
        } else {
            self.compounding.months()
        }
    }

    /// Principal plus the interest earned up to `date` (capped at maturity),
    /// before any of it is paid out.
    fn accrued(&self, date: NaiveDate) -> Decimal {
        let date = date.min(self.maturity_date);
        if date <= self.start_date {
            return self.principal;
        }
        let Some(step) = self.compounds() else {
            let days = (date - self.start_date).num_days();
            return self.principal + self.simple_interest(self.principal, days);
        };
        let rate_per_period = self.rate() * Decimal::from(step) / Decimal::from(12);
        let mut balance = self.principal;
        let mut period_start = self.start_date;
        let mut k = 1u32;
        while let Some(next) = self.start_date.checked_add_months(Months::new(step * k)) {
            if next > date {
                break;
            }
            balance += balance * rate_per_period;
            period_start = next;
            k += 1;
        }
        let days = (date - period_start).num_days();
        balance + self.simple_interest(balance, days)
    }

    /// What the deposit is worth at the end of `date`, rounded to paise.
    /// `None` before it starts and after it is closed.
    pub fn value_on(&self, date: NaiveDate) -> Option<Decimal> {
        if date < self.start_date || self.closed_on.is_some_and(|c| date >= c) {
            return None;
        }
        let value = match self.payout {
            FdPayout::Cumulative => self.accrued(date),
            FdPayout::Payout => self.principal,
        };
        Some(value.round_dp(2))
    }

    /// The value at maturity, if held to the end.
    pub fn maturity_value(&self) -> Decimal {
        match self.payout {
            FdPayout::Cumulative => self.accrued(self.maturity_date).round_dp(2),
            FdPayout::Payout => self.principal,
        }
    }

    /// Interest earned from the end of `from` to the end of `to`, which is
    /// what is taxable for those days on the accrual basis.
    pub fn interest_between(&self, from: NaiveDate, to: NaiveDate) -> Decimal {
        let end = self
            .closed_on
            .map_or(to, |c| to.min(c))
            .min(self.maturity_date);
        let start = from.max(self.start_date);
        if end <= start {
            return Decimal::ZERO;
        }
        let interest = match self.payout {
            FdPayout::Cumulative => self.accrued(end) - self.accrued(start),
            FdPayout::Payout => self.simple_interest(self.principal, (end - start).num_days()),
        };
        interest.round_dp(2)
    }

    /// Interest earned in the Indian financial year starting 1 April
    /// `fy_start_year`.
    pub fn interest_in_financial_year(&self, fy_start_year: i32) -> Decimal {
        match (
            NaiveDate::from_ymd_opt(fy_start_year, 3, 31),
            NaiveDate::from_ymd_opt(fy_start_year + 1, 3, 31),
        ) {
            (Some(from), Some(to)) => self.interest_between(from, to),
            _ => Decimal::ZERO,
        }
    }
}

/// The value of a fixed-deposit asset on `date`, from its metadata: zero
/// before it starts and once it is closed. `None` when the asset is not a
/// fixed deposit, so callers fall back to its recorded valuations.
pub fn fixed_deposit_value(metadata: Option<&Value>, date: NaiveDate) -> Option<Decimal> {
    let terms = FixedDepositTerms::from_metadata(metadata)?;
    Some(terms.value_on(date).unwrap_or(Decimal::ZERO))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn fd(payout: FdPayout, compounding: FdCompounding, maturity: &str) -> FixedDepositTerms {
        FixedDepositTerms {
            principal: dec!(100000),
            rate_pct: dec!(7.2),
            start_date: d("2025-04-01"),
            maturity_date: d(maturity),
            compounding,
            payout,
            closed_on: None,
        }
    }

    #[test]
    fn a_cumulative_deposit_compounds_quarterly() {
        let terms = fd(FdPayout::Cumulative, FdCompounding::Quarterly, "2026-04-01");
        // 1.8% a quarter for four quarters.
        assert_eq!(terms.maturity_value(), dec!(107396.74));
        assert_eq!(terms.value_on(d("2025-07-01")), Some(dec!(101800.00)));
        // A part quarter earns simple interest on the compounded balance.
        assert_eq!(
            terms.value_on(d("2025-07-31")),
            Some((dec!(101800) + dec!(101800) * dec!(0.072) * dec!(30) / dec!(365)).round_dp(2))
        );
        assert_eq!(terms.value_on(d("2027-01-01")), Some(dec!(107396.74)));
        assert_eq!(terms.value_on(d("2025-03-31")), None);
    }

    #[test]
    fn short_and_payout_deposits_earn_simple_interest() {
        let short = fd(FdPayout::Cumulative, FdCompounding::Quarterly, "2025-09-28");
        assert_eq!(
            short.maturity_value(),
            (dec!(100000) + dec!(100000) * dec!(0.072) * dec!(180) / dec!(365)).round_dp(2)
        );
        let payout = fd(FdPayout::Payout, FdCompounding::Quarterly, "2027-04-01");
        assert_eq!(payout.value_on(d("2026-06-01")), Some(dec!(100000)));
        // 1 Apr 2025 to the end of 31 Mar 2026: 364 days; 1 Apr earns the 365th.
        assert_eq!(payout.interest_in_financial_year(2025), dec!(7180.27));
    }

    #[test]
    fn interest_is_split_across_financial_years() {
        let mut terms = fd(FdPayout::Cumulative, FdCompounding::Quarterly, "2027-04-01");
        let fy25 = terms.interest_in_financial_year(2025);
        let fy26 = terms.interest_in_financial_year(2026);
        assert_eq!(fy25, dec!(7349.92));
        // The maturity day itself (1 Apr 2027) falls in FY 2027-28.
        let fy27 = terms.interest_in_financial_year(2027);
        assert!(fy27 > dec!(0) && fy27 < dec!(60));
        // Each year is rounded to paise, so the sum can be a paisa off.
        let total = terms.maturity_value() - dec!(100000);
        assert!((fy25 + fy26 + fy27 - total).abs() <= dec!(0.02));
        assert_eq!(terms.interest_in_financial_year(2028), dec!(0));
        // Closed early: nothing after, and no value from that day.
        terms.closed_on = Some(d("2025-10-01"));
        assert_eq!(terms.value_on(d("2025-10-01")), None);
        assert_eq!(terms.interest_in_financial_year(2026), dec!(0));
    }

    #[test]
    fn reads_terms_from_metadata() {
        let metadata = serde_json::json!({
            "sub_type": "fixed_deposit",
            "fd_principal": "50000", "fd_rate_pct": "6.5", "fd_start_date": "2025-01-15",
            "fd_maturity_date": "2026-01-15", "fd_compounding": "monthly",
            "fd_payout": "cumulative", "fd_closed_on": ""
        });
        let terms = FixedDepositTerms::from_metadata(Some(&metadata)).unwrap();
        assert_eq!(terms.compounding, FdCompounding::Monthly);
        assert!(fixed_deposit_value(Some(&metadata), d("2025-06-01")).unwrap() > dec!(50000));
        assert_eq!(
            fixed_deposit_value(Some(&metadata), d("2024-06-01")),
            Some(dec!(0))
        );
        assert_eq!(fixed_deposit_value(None, d("2025-06-01")), None);
        assert!(FixedDepositTerms::from_metadata(Some(&serde_json::json!({}))).is_none());
        let mut other = metadata.clone();
        other["sub_type"] = serde_json::json!("art");
        assert!(FixedDepositTerms::from_metadata(Some(&other)).is_none());
    }
}
