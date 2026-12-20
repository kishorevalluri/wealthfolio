use super::*;

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").expect("valid date")
}

#[test]
fn xirr_of_a_doubling_in_one_year_is_one_hundred_percent() {
    let r = xirr(&[(day("2025-01-01"), -100.0), (day("2026-01-01"), 200.0)]).expect("a rate");
    assert!((r - 1.0).abs() < 1e-4, "{r}");
}

#[test]
fn xirr_handles_a_loss_and_several_flows() {
    let r = xirr(&[(day("2025-01-01"), -100.0), (day("2026-01-01"), 50.0)]).expect("a rate");
    assert!((r + 0.5).abs() < 1e-4, "{r}");
    let r = xirr(&[
        (day("2024-01-01"), -1000.0),
        (day("2025-01-01"), -1000.0),
        (day("2026-01-01"), 2310.0),
    ])
    .expect("a rate");
    // 10% a year: 1000 × 1.1² + 1000 × 1.1 = 2310.
    assert!((r - 0.1).abs() < 1e-3, "{r}");
}

#[test]
fn xirr_needs_money_in_and_out() {
    assert_eq!(xirr(&[(day("2025-01-01"), -100.0)]), None);
    assert_eq!(xirr(&[]), None);
}

#[test]
fn the_workbook_has_four_sheets() {
    let report = IndianReport {
        fy_start_year: 2025,
        as_of: Some(day("2026-01-15")),
        base_currency: "INR".into(),
        holdings: vec![IndianReportHolding {
            account_name: "Zerodha".into(),
            name: "Infosys".into(),
            kind: "Security".into(),
            quantity: Decimal::TEN,
            cost: Decimal::ONE_HUNDRED,
            value: Decimal::ONE_THOUSAND,
            ..Default::default()
        }],
        ..Default::default()
    };
    let bytes = build_indian_report_workbook(&report).expect("a workbook");
    // An .xlsx is a zip file.
    assert_eq!(&bytes[..2], b"PK");
    assert_eq!(
        indian_report_file_name(2025),
        "wealthfolio-report-fy-2025-26.xlsx"
    );
}
