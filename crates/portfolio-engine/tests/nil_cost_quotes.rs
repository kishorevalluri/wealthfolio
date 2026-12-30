//! Units received at nil value (a fund's segregated portfolio) are priced by a
//! nil purchase-cost quote until their first market price: those days are
//! valued at nothing and complete, not unpriced.
#![allow(clippy::unwrap_used, clippy::panic, reason = "test code")]

mod support;

use rust_decimal_macros::dec;
use support::{Pipeline, Scenario};
use wealthfolio_portfolio_engine::model::{AccountId, ValueStatus};

const SIDE_POCKET: &str = r#"
id: NIL-COST-01
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-03-10 }
accounts:
  - { id: folio, currency: INR }
assets:
  - { id: main, quote_ccy: INR }
  - { id: pocket, quote_ccy: INR }
activities:
  - { id: dep, account: folio, type: DEPOSIT, date: 2025-01-01T04:00:00Z, amount: 1000 }
  - { id: buy, account: folio, type: BUY, date: 2025-01-01T05:00:00Z, asset: main, quantity: 100, unit_price: 10, amount: 1000 }
  - { id: out, account: folio, type: ADJUSTMENT, subtype: SPIN_OFF_OUT, date: 2025-02-03T05:00:00Z, asset: main, quantity: 100, unit_price: 0, source_group_id: pocket }
  - { id: in, account: folio, type: ADJUSTMENT, subtype: SPIN_OFF_IN, date: 2025-02-03T05:00:00Z, asset: pocket, quantity: 100, source_group_id: pocket }
quotes:
  - { asset: main, day: 2025-01-01, close: 10 }
  - { asset: main, day: 2025-02-03, close: 9 }
  - { asset: pocket, day: 2025-02-03, close: 0, source: COST }
  - { asset: pocket, day: 2025-03-03, close: 2, source: AMFI }
"#;

#[test]
fn nil_cost_units_are_valued_at_nothing_until_their_first_price() {
    let scenario: Scenario = serde_yaml::from_str(SIDE_POCKET).unwrap();
    let pipeline = Pipeline::from_scenario(&scenario);
    let series = &pipeline.series[&AccountId::new("folio".to_string())];
    let day = |d: &str| {
        let date = d.parse().unwrap();
        series.days.iter().find(|v| v.date == date).unwrap()
    };
    let before = day("2025-02-10");
    assert_eq!(before.value_status, ValueStatus::Complete);
    assert_eq!(before.investment_market_value, dec!(900));
    let priced = day("2025-03-04");
    assert_eq!(priced.value_status, ValueStatus::Complete);
    assert_eq!(priced.investment_market_value, dec!(1100));
    assert!(series
        .days
        .iter()
        .all(|v| v.value_status == ValueStatus::Complete));
}
