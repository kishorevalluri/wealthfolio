//! Corporate actions through the engine and into Indian capital gains: the
//! lots a split, a bonus issue and an amalgamation leave behind must carry
//! the purchase date and cost the Income-tax Act gives them, a demerger's
//! split of cost between the two companies included.

use std::collections::HashMap;

use chrono::NaiveDate;
use rust_decimal_macros::dec;

use super::{harness, request};
use crate::lots::{
    calculate_indian_capital_gains, is_lot_carried_on, merger_lot_fmv_2018,
    IndianAssetTaxClassification, IndianLossesBroughtForward, IndianTaxSection,
    IndianTaxYearSummary,
};
use crate::portfolio::coordinator::SilentObserver;
use crate::test_support::scenario::Scenario;

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

/// Runs the scenario and works out financial year `fy` across its accounts,
/// with every asset a listed share and `fmv` the 31 Jan 2018 prices. Lot
/// reliefs by a transfer or a conversion are left out, as the tax service
/// leaves them out.
async fn tax_year(
    yaml: &str,
    fmv: &[(&str, rust_decimal::Decimal)],
    fy: i32,
) -> IndianTaxYearSummary {
    let scenario: Scenario = serde_yaml::from_str(yaml).expect("scenario parses");
    let facts = scenario.facts();
    let accounts: Vec<String> = facts.accounts.iter().map(|a| a.id.clone()).collect();
    let carried_on: std::collections::HashSet<String> = facts
        .activities
        .iter()
        .filter(|a| is_lot_carried_on(a))
        .map(|a| a.id.clone())
        .collect();
    let classes: HashMap<String, IndianAssetTaxClassification> = facts
        .assets
        .iter()
        .map(|a| (a.id.clone(), IndianAssetTaxClassification::EquityListed))
        .collect();
    let activities = facts.activities.clone();
    let harness = harness(facts).await;
    let report = harness
        .coordinator
        .run_job(request(), &SilentObserver)
        .await
        .expect("job runs");
    assert!(report.failures.is_empty(), "{:?}", report.failures);

    let mut lots = Vec::new();
    let mut disposals = Vec::new();
    for account in &accounts {
        lots.extend(
            harness
                .lot_repo
                .get_all_lots_for_account(account)
                .await
                .expect("lots"),
        );
        disposals.extend(
            harness
                .lot_repo
                .get_lot_disposals_for_account(account)
                .await
                .expect("disposals"),
        );
    }
    let open_dates: HashMap<String, NaiveDate> = lots
        .iter()
        .map(|lot| {
            let day =
                NaiveDate::parse_from_str(&lot.open_date[..10], "%Y-%m-%d").expect("lot open date");
            (lot.id.clone(), day)
        })
        .collect();
    disposals.retain(|d| {
        let day =
            NaiveDate::parse_from_str(&d.disposal_date[..10], "%Y-%m-%d").expect("disposal date");
        day >= date(fy, 4, 1)
            && day <= date(fy + 1, 3, 31)
            && !carried_on.contains(&d.disposal_activity_id)
    });
    let fmv: HashMap<String, rust_decimal::Decimal> =
        fmv.iter().map(|(id, v)| (id.to_string(), *v)).collect();
    let lot_fmv = merger_lot_fmv_2018(&activities, &lots, &fmv);
    calculate_indian_capital_gains(
        &disposals,
        &open_dates,
        &classes,
        &fmv,
        &lot_fmv,
        &HashMap::new(),
        &HashMap::new(),
        IndianLossesBroughtForward::default(),
        fy,
    )
}

const SPLIT_BONUS_MERGER: &str = r#"
id: IN-CA-01
title: Split, bonus and amalgamation
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-06-30 }
accounts:
  - { id: demat, name: Demat, currency: INR }
assets:
  - { id: a, quote_ccy: INR }
  - { id: b, quote_ccy: INR }
activities:
  - { id: dep, account: demat, type: DEPOSIT, date: 2017-05-31, amount: 100000 }
  - { id: buy, account: demat, type: BUY, date: 2017-06-01, asset: a, quantity: 100, unit_price: 1000, amount: 100000 }
  - { id: split, account: demat, type: SPLIT, date: 2019-07-01, asset: a, quantity: 2 }
  - { id: bonus, account: demat, type: BUY, date: 2020-09-01, asset: a, quantity: 200, unit_price: 0, amount: 0 }
  - { id: out, account: demat, type: ADJUSTMENT, subtype: CONVERSION_OUT, date: 2023-03-01, asset: a, quantity: 400, source_group_id: merger }
  - { id: in, account: demat, type: ADJUSTMENT, subtype: CONVERSION_IN, date: 2023-03-01, asset: b, quantity: 100, source_group_id: merger }
  - { id: sell, account: demat, type: SELL, date: 2025-06-02, asset: b, quantity: 75, unit_price: 6000, amount: 450000 }
quotes:
  - { asset: a, day: 2017-06-01, close: 1000 }
  - { asset: a, day: 2023-03-01, close: 1500 }
  - { asset: b, day: 2023-03-01, close: 6000 }
  - { asset: b, day: 2025-06-02, close: 6000 }
"#;

/// 100 shares of A bought in 2017 for ₹1,00,000. A splits 2 for 1 (200
/// shares), issues a 1:1 bonus in 2020 (400 shares), and in 2023 is
/// amalgamated into B at 1 B for 4 A (100 B). 75 B are sold in June 2025 at
/// ₹6,000.
///
/// FIFO takes the 50 B that came from the 2017 purchase, then 25 of the 50
/// bonus B. Section 2(42A) counts the amalgamating company's shares in the
/// holding period and Section 49(2) keeps their cost, so the first 50 are a
/// 2017 purchase at ₹1,00,000, grandfathered at A's 31 Jan 2018 price: B
/// did not hold them then. That price was ₹1,400 for a share of A as it then
/// was (₹700 after the split); one B stands for four A after the split, so
/// it is ₹2,800 a B. B's own price
/// that day plays no part. Bonus shares cost nil and run from allotment
/// (Section 55(2)(aa)(iiia)).
///
/// Like every 31 Jan 2018 value in the app, A's is entered per share as A's
/// shares stood after its split: ₹700.
#[tokio::test]
async fn split_bonus_and_amalgamation_keep_dates_and_cost() {
    let summary = tax_year(
        SPLIT_BONUS_MERGER,
        &[("a", dec!(700)), ("b", dec!(9999))],
        2025,
    )
    .await;

    assert_eq!(summary.calculations.len(), 2, "{:#?}", summary.calculations);
    let bought = &summary.calculations[0];
    assert_eq!(bought.acquisition_date, date(2017, 6, 1));
    assert_eq!(bought.quantity, dec!(50));
    assert_eq!(bought.actual_cost, dec!(100000));
    assert_eq!(bought.proceeds, dec!(300000));
    assert_eq!(bought.tax_section, IndianTaxSection::Sec112a);
    // max(1,00,000, min(2,800 x 50, 3,00,000)) = 1,40,000
    assert_eq!(bought.deemed_cost, dec!(140000));
    assert_eq!(bought.gross_gain, dec!(160000));

    let bonus = &summary.calculations[1];
    assert_eq!(bonus.acquisition_date, date(2020, 9, 1));
    assert_eq!(bonus.quantity, dec!(25));
    assert_eq!(bonus.actual_cost, dec!(0));
    assert_eq!(bonus.tax_section, IndianTaxSection::Sec112a);
    assert_eq!(bonus.gross_gain, dec!(150000));

    assert_eq!(summary.sec_112a_ltcg_gross, dec!(310000));
    assert_eq!(summary.sec_112a_exemption_applied, dec!(125000));
    assert_eq!(summary.sec_112a_ltcg_taxable, dec!(185000));
}

/// The amalgamation hands the lots to B at their cost and purchase date. It is
/// not a transfer (Section 47(vii)), so it is no sale in its own year.
#[tokio::test]
async fn an_amalgamation_is_not_reported_as_a_sale() {
    let summary = tax_year(SPLIT_BONUS_MERGER, &[], 2022).await;
    assert!(
        summary.calculations.is_empty(),
        "{:#?}",
        summary.calculations
    );
    assert_eq!(summary.stcg_total + summary.ltcg_total, dec!(0));
}

/// Shares moved from one demat account to another keep their purchase date
/// and cost, and the move is no sale. The later sale from the second account
/// is long-term from the first purchase.
#[tokio::test]
async fn a_move_between_demat_accounts_is_not_a_sale() {
    let transfer = r#"
id: IN-CA-02
title: Shares moved between demat accounts, then sold
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-06-30 }
accounts:
  - { id: zerodha, name: Zerodha, currency: INR }
  - { id: upstox, name: Upstox, currency: INR }
assets:
  - { id: a, quote_ccy: INR }
activities:
  - { id: dep, account: zerodha, type: DEPOSIT, date: 2022-05-31, amount: 50000 }
  - { id: buy, account: zerodha, type: BUY, date: 2022-06-01, asset: a, quantity: 50, unit_price: 1000, amount: 50000 }
  - { id: out, account: zerodha, type: TRANSFER_OUT, date: 2024-01-10, asset: a, quantity: 50, unit_price: 1000, amount: 50000, source_group_id: move }
  - { id: in, account: upstox, type: TRANSFER_IN, date: 2024-01-10, asset: a, quantity: 50, unit_price: 1000, amount: 50000, source_group_id: move }
  - { id: sell, account: upstox, type: SELL, date: 2025-06-02, asset: a, quantity: 50, unit_price: 1500, amount: 75000 }
quotes:
  - { asset: a, day: 2022-06-01, close: 1000 }
  - { asset: a, day: 2024-01-10, close: 1200 }
  - { asset: a, day: 2025-06-02, close: 1500 }
"#;
    let moved = tax_year(transfer, &[], 2023).await;
    assert!(moved.calculations.is_empty(), "{:#?}", moved.calculations);

    let sold = tax_year(transfer, &[], 2025).await;
    assert_eq!(sold.calculations.len(), 1, "{:#?}", sold.calculations);
    let sale = &sold.calculations[0];
    assert_eq!(sale.acquisition_date, date(2022, 6, 1));
    assert_eq!(sale.actual_cost, dec!(50000));
    assert_eq!(sale.tax_section, IndianTaxSection::Sec112a);
    assert_eq!(sale.gross_gain, dec!(25000));
}

const DEMERGER: &str = r#"
id: IN-CA-03
title: Demerger, then both companies sold
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-06-30 }
accounts:
  - { id: demat, name: Demat, currency: INR }
assets:
  - { id: parent, quote_ccy: INR }
  - { id: child, quote_ccy: INR }
activities:
  - { id: dep, account: demat, type: DEPOSIT, date: 2022-05-31, amount: 100000 }
  - { id: buy, account: demat, type: BUY, date: 2022-06-01, asset: parent, quantity: 100, unit_price: 1000, amount: 100000 }
  - { id: out, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_OUT, date: 2024-05-02, asset: parent, quantity: 100, unit_price: 0.25, source_group_id: demerger }
  - { id: in, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_IN, date: 2024-05-02, asset: child, quantity: 50, source_group_id: demerger }
  - { id: sell-child, account: demat, type: SELL, date: 2025-06-02, asset: child, quantity: 50, unit_price: 800, amount: 40000 }
  - { id: sell-parent, account: demat, type: SELL, date: 2025-06-03, asset: parent, quantity: 100, unit_price: 900, amount: 90000 }
quotes:
  - { asset: parent, day: 2022-06-01, close: 1000 }
  - { asset: parent, day: 2024-05-02, close: 750 }
  - { asset: child, day: 2024-05-02, close: 500 }
  - { asset: child, day: 2025-06-02, close: 800 }
  - { asset: parent, day: 2025-06-03, close: 900 }
"#;

/// 100 shares of a parent bought in June 2022 for ₹1,00,000. In May 2024 the
/// company demerges a unit: one new share for every two held, with 25% of
/// the cost apportioned to the new shares. Sections 49(2C) and 49(2D) split
/// the cost ₹25,000 to the 50 new shares and ₹75,000 kept by the parent, and
/// Section 2(42A) runs both holdings from the 2022 purchase. The demerger is
/// no transfer (Section 47(vib)), so it is no sale in its own year; in June
/// 2025 both sales are long-term.
#[tokio::test]
async fn a_demerger_splits_cost_and_keeps_the_purchase_date() {
    let demerged = tax_year(DEMERGER, &[], 2024).await;
    assert!(
        demerged.calculations.is_empty(),
        "{:#?}",
        demerged.calculations
    );

    let sold = tax_year(DEMERGER, &[], 2025).await;
    assert_eq!(sold.calculations.len(), 2, "{:#?}", sold.calculations);
    let child = &sold.calculations[0];
    assert_eq!(child.quantity, dec!(50));
    assert_eq!(child.acquisition_date, date(2022, 6, 1));
    assert_eq!(child.actual_cost, dec!(25000));
    assert_eq!(child.tax_section, IndianTaxSection::Sec112a);
    assert_eq!(child.gross_gain, dec!(15000));

    let parent = &sold.calculations[1];
    assert_eq!(parent.quantity, dec!(100));
    assert_eq!(parent.acquisition_date, date(2022, 6, 1));
    assert_eq!(parent.actual_cost, dec!(75000));
    assert_eq!(parent.tax_section, IndianTaxSection::Sec112a);
    assert_eq!(parent.gross_gain, dec!(15000));

    assert_eq!(sold.sec_112a_ltcg_gross, dec!(30000));
}

/// The demerger above, of shares bought before 31 Jan 2018, with a split of
/// the parent in between. The parent's 31 Jan 2018 value is split between
/// the two companies in the same ratio as the cost: the new shares were not
/// listed on 31 Jan 2018, and the parent's own price that day was for a
/// share that still held the demerged business.
const DEMERGER_GRANDFATHERED: &str = r#"
id: IN-CA-04
title: Demerger of shares held on 31 Jan 2018
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-06-30 }
accounts:
  - { id: demat, name: Demat, currency: INR }
assets:
  - { id: parent, quote_ccy: INR }
  - { id: child, quote_ccy: INR }
activities:
  - { id: dep, account: demat, type: DEPOSIT, date: 2017-05-31, amount: 100000 }
  - { id: buy, account: demat, type: BUY, date: 2017-06-01, asset: parent, quantity: 50, unit_price: 2000, amount: 100000 }
  - { id: split, account: demat, type: SPLIT, date: 2019-07-01, asset: parent, quantity: 2 }
  - { id: out, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_OUT, date: 2024-05-02, asset: parent, quantity: 100, unit_price: 0.25, source_group_id: demerger }
  - { id: in, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_IN, date: 2024-05-02, asset: child, quantity: 50, source_group_id: demerger }
  - { id: sell-child, account: demat, type: SELL, date: 2025-06-02, asset: child, quantity: 50, unit_price: 800, amount: 40000 }
  - { id: sell-parent, account: demat, type: SELL, date: 2025-06-03, asset: parent, quantity: 100, unit_price: 1000, amount: 100000 }
quotes:
  - { asset: parent, day: 2017-06-01, close: 2000 }
  - { asset: parent, day: 2024-05-02, close: 750 }
  - { asset: child, day: 2024-05-02, close: 500 }
  - { asset: child, day: 2025-06-02, close: 800 }
  - { asset: parent, day: 2025-06-03, close: 1000 }
"#;

/// 50 parent shares bought in 2017 for ₹1,00,000, worth ₹2,400 each on 31
/// Jan 2018 (₹1,20,000). They split 2 for 1 (100 shares) and in 2024 the
/// parent demerges one new share for every two, 25% of the cost to the new
/// shares. The 31 Jan 2018 value splits the same way: ₹30,000 for the 50
/// new shares (₹600 each) and ₹90,000 kept by the 100 parent shares (₹900
/// each). The child's own price that day (none, it wasn't listed) plays no
/// part. The value is entered per share after the split: ₹1,200.
#[tokio::test]
async fn a_demerger_splits_the_31_jan_2018_value_like_the_cost() {
    let sold = tax_year(DEMERGER_GRANDFATHERED, &[("parent", dec!(1200))], 2025).await;
    assert_eq!(sold.calculations.len(), 2, "{:#?}", sold.calculations);

    let child = &sold.calculations[0];
    assert_eq!(child.acquisition_date, date(2017, 6, 1));
    assert_eq!(child.actual_cost, dec!(25000));
    // max(25,000, min(600 x 50, 40,000))
    assert_eq!(child.deemed_cost, dec!(30000));
    assert_eq!(child.gross_gain, dec!(10000));
    assert_eq!(child.workings.demerger_share, Some(dec!(0.25)));
    assert!(child.workings.demerger_received);
    assert_eq!(
        child.workings.fmv_source_asset_id.as_deref(),
        Some("parent")
    );

    let parent = &sold.calculations[1];
    assert_eq!(parent.acquisition_date, date(2017, 6, 1));
    assert_eq!(parent.actual_cost, dec!(75000));
    // max(75,000, min(900 x 100, 1,00,000)); the parent's whole value
    // (₹1,200 a share after the split) would wrongly make it 1,00,000.
    assert_eq!(parent.deemed_cost, dec!(90000));
    assert_eq!(parent.gross_gain, dec!(10000));
    assert_eq!(parent.workings.demerger_share, Some(dec!(0.75)));
    assert_eq!(parent.workings.fmv_source_asset_id, None);
}

/// A demerger scenario: 100 parent shares bought in 2017 for ₹1,00,000,
/// worth ₹1,20,000 on 31 Jan 2018; in May 2024 the parent demerges one new
/// share for every two, 25% of the cost to the new shares. `then` adds the
/// rows after the demerger and the quotes they need.
fn demerger_then(id: &str, extra_assets: &str, then: &str) -> String {
    format!(
        r#"
id: {id}
title: Demerger, then more
policy: {{ base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-12-31 }}
accounts:
  - {{ id: demat, name: Demat, currency: INR }}
  - {{ id: other, name: Other demat, currency: INR }}
assets:
  - {{ id: parent, quote_ccy: INR }}
  - {{ id: child, quote_ccy: INR }}
{extra_assets}
activities:
  - {{ id: dep, account: demat, type: DEPOSIT, date: 2017-05-31, amount: 100000 }}
  - {{ id: buy, account: demat, type: BUY, date: 2017-06-01, asset: parent, quantity: 100, unit_price: 1000, amount: 100000 }}
  - {{ id: out, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_OUT, date: 2024-05-02, asset: parent, quantity: 100, unit_price: 0.25, source_group_id: demerger }}
  - {{ id: in, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_IN, date: 2024-05-02, asset: child, quantity: 50, source_group_id: demerger }}
{then}"#
    )
}

fn calculation<'a>(
    summary: &'a IndianTaxYearSummary,
    asset_id: &str,
) -> &'a crate::lots::IndianCapitalGainCalculation {
    summary
        .calculations
        .iter()
        .find(|c| c.asset_id == asset_id)
        .unwrap_or_else(|| panic!("no sale of {asset_id}: {:#?}", summary.calculations))
}

/// Both companies split after the demerger: the parent 2 for 1 (200 shares),
/// the new company 5 for 1 (250 shares). The parent's value per share after
/// its split is ₹600. The ₹1,20,000 still splits ₹30,000 to the new shares
/// and ₹90,000 to the parent's.
#[tokio::test]
async fn splits_after_a_demerger_keep_the_split_of_value() {
    let yaml = demerger_then(
        "IN-CA-05",
        "",
        r#"  - { id: split-p, account: demat, type: SPLIT, date: 2024-08-01, asset: parent, quantity: 2 }
  - { id: split-c, account: demat, type: SPLIT, date: 2024-09-02, asset: child, quantity: 5 }
  - { id: sell-c, account: demat, type: SELL, date: 2025-06-02, asset: child, quantity: 250, unit_price: 200, amount: 50000 }
  - { id: sell-p, account: demat, type: SELL, date: 2025-06-03, asset: parent, quantity: 200, unit_price: 600, amount: 120000 }
quotes:
  - { asset: parent, day: 2017-06-01, close: 1000 }
  - { asset: parent, day: 2024-05-02, close: 750 }
  - { asset: child, day: 2024-05-02, close: 500 }
  - { asset: child, day: 2025-06-02, close: 200 }
  - { asset: parent, day: 2025-06-03, close: 600 }
"#,
    );
    let sold = tax_year(&yaml, &[("parent", dec!(600))], 2025).await;
    let child = calculation(&sold, "child");
    assert_eq!(child.quantity, dec!(250));
    assert_eq!(child.deemed_cost, dec!(30000));
    let parent = calculation(&sold, "parent");
    assert_eq!(parent.quantity, dec!(200));
    assert_eq!(parent.deemed_cost, dec!(90000));
}

/// A second demerger in November 2024: 20% of the parent's remaining cost to
/// 40 shares of a second company. The second company carries 20% of the
/// parent's 75%, 15% of the ₹1,20,000 (₹18,000), and the parent keeps 60%
/// (₹72,000).
#[tokio::test]
async fn two_demergers_in_a_row_multiply_the_shares() {
    let yaml = demerger_then(
        "IN-CA-06",
        "  - { id: second, quote_ccy: INR }",
        r#"  - { id: out2, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_OUT, date: 2024-11-04, asset: parent, quantity: 100, unit_price: 0.2, source_group_id: demerger2 }
  - { id: in2, account: demat, type: ADJUSTMENT, subtype: SPIN_OFF_IN, date: 2024-11-04, asset: second, quantity: 40, source_group_id: demerger2 }
  - { id: sell-c, account: demat, type: SELL, date: 2025-06-02, asset: child, quantity: 50, unit_price: 800, amount: 40000 }
  - { id: sell-s, account: demat, type: SELL, date: 2025-06-02, asset: second, quantity: 40, unit_price: 1000, amount: 40000 }
  - { id: sell-p, account: demat, type: SELL, date: 2025-06-03, asset: parent, quantity: 100, unit_price: 1200, amount: 120000 }
quotes:
  - { asset: parent, day: 2017-06-01, close: 1000 }
  - { asset: parent, day: 2024-05-02, close: 750 }
  - { asset: child, day: 2024-05-02, close: 500 }
  - { asset: second, day: 2024-11-04, close: 400 }
  - { asset: child, day: 2025-06-02, close: 800 }
  - { asset: second, day: 2025-06-02, close: 1000 }
  - { asset: parent, day: 2025-06-03, close: 1200 }
"#,
    );
    let sold = tax_year(&yaml, &[("parent", dec!(1200))], 2025).await;
    let child = calculation(&sold, "child");
    assert_eq!(child.deemed_cost, dec!(30000));
    let second = calculation(&sold, "second");
    assert_eq!(second.actual_cost, dec!(15000));
    assert_eq!(second.deemed_cost, dec!(18000));
    assert_eq!(second.workings.demerger_share, Some(dec!(0.15)));
    assert!(second.workings.demerger_received);
    let parent = calculation(&sold, "parent");
    assert_eq!(parent.actual_cost, dec!(60000));
    assert_eq!(parent.deemed_cost, dec!(72000));
    assert_eq!(parent.workings.demerger_share, Some(dec!(0.60)));
    assert!(!parent.workings.demerger_received);
}

/// After the demerger the parent's 100 shares move to another demat and are
/// sold there: they keep the ₹90,000 share of the value.
#[tokio::test]
async fn parent_shares_moved_after_a_demerger_keep_their_share_of_value() {
    let yaml = demerger_then(
        "IN-CA-07",
        "",
        r#"  - { id: move-out, account: demat, type: TRANSFER_OUT, date: 2024-08-01, asset: parent, quantity: 100, unit_price: 750, amount: 75000, source_group_id: move }
  - { id: move-in, account: other, type: TRANSFER_IN, date: 2024-08-01, asset: parent, quantity: 100, unit_price: 750, amount: 75000, source_group_id: move }
  - { id: sell-p, account: other, type: SELL, date: 2025-06-03, asset: parent, quantity: 100, unit_price: 1200, amount: 120000 }
quotes:
  - { asset: parent, day: 2017-06-01, close: 1000 }
  - { asset: parent, day: 2024-05-02, close: 750 }
  - { asset: child, day: 2024-05-02, close: 500 }
  - { asset: parent, day: 2025-06-03, close: 1200 }
"#,
    );
    let sold = tax_year(&yaml, &[("parent", dec!(1200))], 2025).await;
    let parent = calculation(&sold, "parent");
    assert_eq!(parent.actual_cost, dec!(75000));
    assert_eq!(parent.deemed_cost, dec!(90000));
}

/// After the demerger the parent merges into another company, one new share
/// for two: the 50 new shares carry the parent's ₹90,000.
#[tokio::test]
async fn a_merger_after_a_demerger_keeps_the_parents_share_of_value() {
    let yaml = demerger_then(
        "IN-CA-08",
        "  - { id: newco, quote_ccy: INR }",
        r#"  - { id: m-out, account: demat, type: ADJUSTMENT, subtype: CONVERSION_OUT, date: 2024-08-01, asset: parent, quantity: 100, source_group_id: merger }
  - { id: m-in, account: demat, type: ADJUSTMENT, subtype: CONVERSION_IN, date: 2024-08-01, asset: newco, quantity: 50, source_group_id: merger }
  - { id: sell-n, account: demat, type: SELL, date: 2025-06-03, asset: newco, quantity: 50, unit_price: 2400, amount: 120000 }
quotes:
  - { asset: parent, day: 2017-06-01, close: 1000 }
  - { asset: parent, day: 2024-05-02, close: 750 }
  - { asset: child, day: 2024-05-02, close: 500 }
  - { asset: newco, day: 2024-08-01, close: 1500 }
  - { asset: newco, day: 2025-06-03, close: 2400 }
"#,
    );
    let sold = tax_year(&yaml, &[("parent", dec!(1200))], 2025).await;
    let newco = calculation(&sold, "newco");
    assert_eq!(newco.actual_cost, dec!(75000));
    assert_eq!(newco.deemed_cost, dec!(90000));
    assert_eq!(newco.workings.demerger_share, Some(dec!(0.75)));
    assert!(!newco.workings.demerger_received);
    assert_eq!(
        newco.workings.fmv_source_asset_id.as_deref(),
        Some("parent")
    );
}

const FUND_MERGER: &str = r#"
id: IN-CA-MF-01
title: Fund scheme merged into another after 31 Jan 2018
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-06-30 }
accounts:
  - { id: folio, name: Folio, currency: INR }
assets:
  - { id: balanced, quote_ccy: INR }
  - { id: hybrid, quote_ccy: INR }
activities:
  - { id: dep, account: folio, type: DEPOSIT, date: 2017-09-01, amount: 100000 }
  - { id: sip, account: folio, type: BUY, date: 2017-09-11, asset: balanced, quantity: 100, unit_price: 150, amount: 15000 }
  - { id: own, account: folio, type: BUY, date: 2017-10-09, asset: hybrid, quantity: 100, unit_price: 45, amount: 4500 }
  - { id: out, account: folio, type: ADJUSTMENT, subtype: CONVERSION_OUT, date: 2018-06-01, asset: balanced, quantity: 100, source_group_id: merger }
  - { id: in, account: folio, type: ADJUSTMENT, subtype: CONVERSION_IN, date: 2018-06-01, asset: hybrid, quantity: 300, source_group_id: merger }
  - { id: sell, account: folio, type: SELL, date: 2025-06-02, asset: hybrid, quantity: 400, unit_price: 120, amount: 48000 }
quotes:
  - { asset: balanced, day: 2017-09-11, close: 150 }
  - { asset: hybrid, day: 2017-10-09, close: 45 }
  - { asset: hybrid, day: 2018-06-01, close: 52 }
  - { asset: hybrid, day: 2025-06-02, close: 120 }
"#;

/// A scheme merger after 31 Jan 2018 (HDFC Balanced into HDFC Hybrid Equity
/// on 1 Jun 2018): 100 Balanced units bought in 2017 for ₹15,000 became 300
/// Hybrid units. On 31 Jan 2018 Balanced's NAV was ₹160 and Hybrid's ₹50.
/// The merged units' cost is the Balanced units' cost (Section 49(2AD)),
/// grandfathered at Balanced's NAV: ₹160 x 100 = ₹16,000, i.e. ₹53.33 a
/// Hybrid unit. Hybrid units bought directly in 2017 use Hybrid's own NAV.
#[tokio::test]
async fn a_fund_merger_grandfathers_at_the_old_schemes_nav() {
    let summary = tax_year(
        FUND_MERGER,
        &[("balanced", dec!(160)), ("hybrid", dec!(50))],
        2025,
    )
    .await;
    assert_eq!(summary.calculations.len(), 2, "{:#?}", summary.calculations);
    let merged = summary
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(300))
        .expect("merged units sold");
    assert_eq!(merged.acquisition_date, date(2017, 9, 11));
    assert_eq!(merged.actual_cost, dec!(15000));
    // max(15,000, min(16,000, 36,000))
    assert_eq!(merged.deemed_cost, dec!(16000));
    let own = summary
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(100))
        .expect("own units sold");
    // max(4,500, min(50 x 100, 12,000))
    assert_eq!(own.deemed_cost, dec!(5000));
    assert!(
        summary.warnings.iter().all(|w| !w.contains("31 Jan")),
        "{:?}",
        summary.warnings
    );

    // Without Balanced's NAV, the merged units are not grandfathered at
    // Hybrid's, and the warning names Balanced.
    let missing = tax_year(FUND_MERGER, &[("hybrid", dec!(50))], 2025).await;
    let merged = missing
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(300))
        .expect("merged units sold");
    assert_eq!(merged.deemed_cost, dec!(15000));
    assert!(
        missing.warnings.iter().any(|w| w.contains("balanced")),
        "{:?}",
        missing.warnings
    );
}

/// A merger on or before 31 Jan 2018: the new scheme held the units on that
/// day, so its own NAV applies.
#[tokio::test]
async fn a_merger_before_the_cutoff_uses_the_new_schemes_nav() {
    let before = FUND_MERGER.replace("2018-06-01", "2018-01-15");
    let summary = tax_year(
        &before,
        &[("balanced", dec!(160)), ("hybrid", dec!(50))],
        2025,
    )
    .await;
    let merged = summary
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(300))
        .expect("merged units sold");
    // max(15,000, min(50 x 300, 36,000))
    assert_eq!(merged.deemed_cost, dec!(15000));
    let summary = tax_year(
        &before,
        &[("balanced", dec!(160)), ("hybrid", dec!(60))],
        2025,
    )
    .await;
    let merged = summary
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(300))
        .expect("merged units sold");
    assert_eq!(merged.deemed_cost, dec!(18000));
}

/// A chain: A's ISIN changes in 2019 (A2, which did not exist on 31 Jan
/// 2018), and A2 is amalgamated into B in 2022 at 1 B for 2 A2. The B units
/// still stand for A's 2017 shares, so A's 31 Jan 2018 price grandfathers
/// them: ₹1,400 an A, ₹2,800 a B. A2 has no value of its own.
#[tokio::test]
async fn a_chain_of_conversions_goes_back_to_the_asset_held_on_31_jan_2018() {
    let chain = r#"
id: IN-CA-04
title: ISIN change, then amalgamation
policy: { base_currency: INR, timezone: Asia/Kolkata, as_of: 2025-06-30 }
accounts:
  - { id: demat, name: Demat, currency: INR }
assets:
  - { id: a, quote_ccy: INR }
  - { id: a2, quote_ccy: INR }
  - { id: b, quote_ccy: INR }
activities:
  - { id: dep, account: demat, type: DEPOSIT, date: 2017-05-31, amount: 100000 }
  - { id: buy, account: demat, type: BUY, date: 2017-06-01, asset: a, quantity: 100, unit_price: 1000, amount: 100000 }
  - { id: isin-out, account: demat, type: ADJUSTMENT, subtype: CONVERSION_OUT, date: 2019-03-01, asset: a, quantity: 100, source_group_id: isin }
  - { id: isin-in, account: demat, type: ADJUSTMENT, subtype: CONVERSION_IN, date: 2019-03-01, asset: a2, quantity: 100, source_group_id: isin }
  - { id: out, account: demat, type: ADJUSTMENT, subtype: CONVERSION_OUT, date: 2022-03-01, asset: a2, quantity: 100, source_group_id: merger }
  - { id: in, account: demat, type: ADJUSTMENT, subtype: CONVERSION_IN, date: 2022-03-01, asset: b, quantity: 50, source_group_id: merger }
  - { id: sell, account: demat, type: SELL, date: 2025-06-02, asset: b, quantity: 50, unit_price: 6000, amount: 300000 }
quotes:
  - { asset: a, day: 2017-06-01, close: 1000 }
  - { asset: a2, day: 2019-03-01, close: 1200 }
  - { asset: b, day: 2022-03-01, close: 5000 }
  - { asset: b, day: 2025-06-02, close: 6000 }
"#;
    let summary = tax_year(chain, &[("a", dec!(1400)), ("b", dec!(9999))], 2025).await;
    assert_eq!(summary.calculations.len(), 1, "{:#?}", summary.calculations);
    let sale = &summary.calculations[0];
    assert_eq!(sale.acquisition_date, date(2017, 6, 1));
    assert_eq!(sale.actual_cost, dec!(100000));
    // max(1,00,000, min(2,800 x 50, 3,00,000))
    assert_eq!(sale.deemed_cost, dec!(140000));
    assert!(
        summary.warnings.iter().all(|w| !w.contains("31 Jan")),
        "{:?}",
        summary.warnings
    );
}

/// Merged units moved to another folio keep the old scheme's NAV.
#[tokio::test]
async fn merged_units_moved_to_another_folio_keep_the_old_schemes_nav() {
    let moved = FUND_MERGER
        .replace(
            "  - { id: folio, name: Folio, currency: INR }",
            "  - { id: folio, name: Folio, currency: INR }\n  - { id: folio2, name: Folio 2, currency: INR }",
        )
        .replace(
            "  - { id: sell, account: folio, type: SELL, date: 2025-06-02, asset: hybrid, quantity: 400, unit_price: 120, amount: 48000 }",
            "  - { id: move-out, account: folio, type: TRANSFER_OUT, date: 2020-01-10, asset: hybrid, quantity: 400, unit_price: 60, amount: 24000, source_group_id: move }\n  - { id: move-in, account: folio2, type: TRANSFER_IN, date: 2020-01-10, asset: hybrid, quantity: 400, unit_price: 60, amount: 24000, source_group_id: move }\n  - { id: sell, account: folio2, type: SELL, date: 2025-06-02, asset: hybrid, quantity: 400, unit_price: 120, amount: 48000 }",
        )
        .replace(
            "  - { asset: hybrid, day: 2025-06-02, close: 120 }",
            "  - { asset: hybrid, day: 2020-01-10, close: 60 }\n  - { asset: hybrid, day: 2025-06-02, close: 120 }",
        );
    let summary = tax_year(
        &moved,
        &[("balanced", dec!(160)), ("hybrid", dec!(50))],
        2025,
    )
    .await;
    assert_eq!(summary.calculations.len(), 2, "{:#?}", summary.calculations);
    let merged = summary
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(300))
        .expect("merged units sold");
    assert_eq!(merged.acquisition_date, date(2017, 9, 11));
    assert_eq!(merged.deemed_cost, dec!(16000));
    let own = summary
        .calculations
        .iter()
        .find(|c| c.quantity == dec!(100))
        .expect("own units sold");
    assert_eq!(own.deemed_cost, dec!(5000));
}
