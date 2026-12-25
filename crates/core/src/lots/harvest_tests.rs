use super::*;
use rust_decimal_macros::dec;

fn lot(id: &str, open_date: &str, qty: &str, cost: &str) -> LotRecord {
    serde_json::from_value(serde_json::json!({
        "id": id, "accountId": "acc", "assetId": "infy", "openDate": open_date,
        "openActivityId": format!("buy-{id}"), "originalQuantity": qty,
        "remainingQuantity": qty, "costPerUnit": "0", "originalCostBasis": cost,
        "remainingCostBasis": cost, "originalCostBasisBase": cost,
        "remainingCostBasisBase": cost, "feeAllocated": "0", "feeAllocatedBase": "0",
        "taxAllocated": "0", "taxAllocatedBase": "0", "currency": "INR",
        "baseCurrency": "INR", "fxRateToBase": "1", "fxRateToAccount": null,
        "accountCurrency": null, "costBasisMethod": "FIFO", "splitRatio": "1",
        "isClosed": false, "closeDate": null, "closeActivityId": null,
        "createdAt": "", "updatedAt": ""
    }))
    .expect("valid lot")
}

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").expect("valid date")
}

fn valued(lots: &[LotRecord], price: Decimal, today: &str) -> Vec<IndianHarvestLot> {
    lots.iter()
        .filter_map(|l| {
            value_harvest_lot(
                l,
                IndianAssetTaxClassification::EquityListed,
                None,
                price,
                day(today),
            )
        })
        .collect()
}

#[test]
fn a_lot_is_long_term_after_twelve_months_and_says_when_it_turns() {
    let lots = valued(
        &[
            lot("old", "2024-06-01", "10", "1000"),
            lot("new", "2025-06-01", "10", "1500"),
        ],
        dec!(200),
        "2026-01-15",
    );
    assert_eq!(lots[0].holding_period, HoldingPeriodCategory::LongTerm);
    assert_eq!(lots[0].tax_section, IndianTaxSection::Sec112a);
    assert_eq!(lots[0].gain, dec!(1000));
    assert_eq!(lots[0].long_term_from, None);
    assert_eq!(lots[1].holding_period, HoldingPeriodCategory::ShortTerm);
    // Held for more than 12 months: from the day after the anniversary.
    assert_eq!(lots[1].long_term_from, Some(day("2026-06-02")));
}

#[test]
fn stt_on_the_purchase_is_not_cost() {
    let mut l = lot("a", "2024-01-01", "10", "1010");
    l.tax_allocated_base = "10".into();
    let v = valued(&[l], dec!(100), "2026-01-15");
    assert_eq!(v[0].cost, dec!(1000));
}

#[test]
fn grandfathering_raises_the_cost_of_pre_2018_shares() {
    let l = lot("a", "2015-01-01", "10", "500");
    let v = value_harvest_lot(
        &l,
        IndianAssetTaxClassification::EquityListed,
        Some(dec!(80)),
        dec!(100),
        day("2026-01-15"),
    )
    .expect("valued");
    assert_eq!(v.cost, dec!(800));
    assert_eq!(v.gain, dec!(200));
}

#[test]
fn a_gain_sale_stops_at_the_room_in_whole_shares() {
    // Gain 100 per share in the old lot; room 450 → 4 shares.
    let lots = valued(
        &[lot("old", "2024-01-01", "10", "1000")],
        dec!(200),
        "2026-01-15",
    );
    let sale = suggest_gain_sale(&lots, dec!(450), false).expect("a sale");
    assert_eq!(sale.quantity, dec!(4));
    assert_eq!(sale.long_term_gain, dec!(400));
    assert_eq!(sale.short_term_gain, dec!(0));
}

#[test]
fn a_gain_sale_never_reaches_short_term_lots() {
    let lots = valued(
        &[
            lot("old", "2024-01-01", "5", "500"),
            lot("new", "2025-12-01", "5", "500"),
        ],
        dec!(200),
        "2026-01-15",
    );
    let sale = suggest_gain_sale(&lots, dec!(100000), false).expect("a sale");
    assert_eq!(sale.quantity, dec!(5));
    assert_eq!(sale.long_term_gain, dec!(500));
}

#[test]
fn fund_units_can_be_sold_in_fractions() {
    let lots: Vec<IndianHarvestLot> = [lot("old", "2024-01-01", "10", "1000")]
        .iter()
        .filter_map(|l| {
            value_harvest_lot(
                l,
                IndianAssetTaxClassification::EquityMf,
                None,
                dec!(130),
                day("2026-01-15"),
            )
        })
        .collect();
    // 30 per unit; room 100 → 3.333 units.
    let sale = suggest_gain_sale(&lots, dec!(100), true).expect("a sale");
    assert_eq!(sale.quantity, dec!(3.333));
}

#[test]
fn no_gain_sale_without_room() {
    let lots = valued(
        &[lot("old", "2024-01-01", "10", "1000")],
        dec!(200),
        "2026-01-15",
    );
    assert_eq!(suggest_gain_sale(&lots, Decimal::ZERO, false), None);
}

#[test]
fn a_loss_sale_sells_up_to_the_lowest_running_gain() {
    // Oldest lot +100, then a -500 lot, then a +300 lot: sell the first two.
    let lots = valued(
        &[
            lot("a", "2024-01-01", "1", "100"),
            lot("b", "2024-06-01", "1", "700"),
            lot("c", "2025-12-01", "1", "-100"),
        ],
        dec!(200),
        "2026-01-15",
    );
    let sale = suggest_loss_sale(&lots, false).expect("a sale");
    assert_eq!(sale.quantity, dec!(2));
    assert_eq!(sale.gain(), dec!(-400));
}

#[test]
fn no_loss_sale_when_every_prefix_gains() {
    let lots = valued(
        &[lot("a", "2024-01-01", "1", "100")],
        dec!(200),
        "2026-01-15",
    );
    assert_eq!(suggest_loss_sale(&lots, false), None);
}

#[test]
fn the_plan_shares_the_room_largest_gain_first() {
    let holding = |name: &str, cost: &str| {
        let lots = valued(
            &[lot(name, "2024-01-01", "10", cost)],
            dec!(200),
            "2026-01-15",
        );
        IndianHarvestHolding {
            account_id: "acc".into(),
            asset_id: name.into(),
            name: name.into(),
            symbol: None,
            isin: None,
            classification: IndianAssetTaxClassification::EquityListed,
            price: dec!(200),
            price_date: day("2026-01-15"),
            quantity: dec!(10),
            cost: Decimal::ZERO,
            value: dec!(2000),
            short_term_gain: Decimal::ZERO,
            long_term_gain: Decimal::ZERO,
            fractional: false,
            gain_sale: suggest_gain_sale(&lots, dec!(1500), false),
            loss_sale: None,
            turning_long_term: vec![],
            lots,
        }
    };
    // Gains: small 500 (50/share), big 1500 (150/share). Room 1600.
    let plan = build_gain_plan(
        &[holding("small", "1500"), holding("big", "500")],
        dec!(1600),
    );
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].asset_id, "big");
    assert_eq!(plan[0].long_term_gain, dec!(1500));
    assert_eq!(plan[1].quantity, dec!(2));
    assert_eq!(plan[1].long_term_gain, dec!(100));
}

#[test]
fn a_loss_sale_of_whole_shares_counts_only_those_shares() {
    // 10.5 shares after a split, each at a loss of 100: sell 10, book 1,000.
    let mut l = lot("a", "2024-01-01", "10.5", "3150");
    l.split_ratio = "1".into();
    let lots = valued(&[l], dec!(200), "2026-01-15");
    let sale = suggest_loss_sale(&lots, false).expect("a sale");
    assert_eq!(sale.quantity, dec!(10));
    assert_eq!(sale.gain(), dec!(-1000));
    assert_eq!(sale.value, dec!(2000));
}

#[test]
fn a_loss_lot_before_a_gain_lot_with_no_limit_does_not_overflow() {
    // The oldest lot is at a loss (bought at 300), the next at a gain.
    let lots = valued(
        &[
            lot("dear", "2023-03-07", "3", "900"),
            lot("cheap", "2024-02-13", "7", "770"),
        ],
        dec!(170),
        "2026-01-15",
    );
    let sale = suggest_gain_sale(&lots, Decimal::MAX, false).expect("a sale");
    assert_eq!(sale.quantity, dec!(10));
    // −390 on the first lot, +420 on the second.
    assert_eq!(sale.long_term_gain, dec!(30));
}
