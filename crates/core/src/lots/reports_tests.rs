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
fn the_workbook_has_its_sheets() {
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

fn sheet_xml(buf: &[u8], n: usize) -> String {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(buf)).expect("a zip");
    let mut s = String::new();
    zip.by_name(&format!("xl/worksheets/sheet{n}.xml"))
        .expect("the sheet")
        .read_to_string(&mut s)
        .expect("text");
    let mut shared = String::new();
    if let Ok(mut f) = zip.by_name("xl/sharedStrings.xml") {
        f.read_to_string(&mut shared).expect("text");
    }
    s + &shared
}

#[test]
fn the_workings_sheet_shows_each_step_with_formulas() {
    let calc: super::super::IndianCapitalGainCalculation =
        serde_json::from_value(serde_json::json!({
            "disposalId": "d1", "lotId": "l1", "assetId": "INFY",
            "classification": "equity_listed", "taxSection": "sec112a",
            "acquisitionDate": "2017-01-05", "disposalDate": "2026-03-12",
            "holdingPeriod": "long_term", "actualCost": "27020", "deemedCost": "34500",
            "proceeds": "48000", "grossGain": "13476", "taxableGain": "13476",
            "applicableTaxRate": "0.125", "estimatedTax": "0", "assetName": "Infosys",
            "assetSymbol": null, "isin": "INE009A01021", "quantity": "30",
            "salePricePerUnit": "1600", "costPerUnit": "900", "fmvPerUnit2018": "1150",
            "transferExpenses": "24",
            "workings": {"saleActivityId": "s1", "accountId": "a", "costBasisMethod": "FIFO",
                "longTermAfterMonths": 12, "costRule": "grandfathered",
                "saleStt": "48", "purchaseStt": "27"}
        }))
        .expect("a calculation");
    let walk = super::super::IndianTaxWalkRow {
        section: Some(super::super::IndianTaxSection::Sec112a),
        long_term: true,
        rate: Decimal::new(125, 3),
        gains: Decimal::new(13476, 0),
        exemption: Decimal::new(13476, 0),
        ..Default::default()
    };
    let report = IndianReport {
        fy_start_year: 2026,
        tax: IndianTaxYearSummary {
            fy_start_year: 2026,
            calculations: vec![calc],
            tax_walk: vec![walk],
            ..Default::default()
        },
        ..Default::default()
    };
    let bytes = build_indian_report_workbook(&report).expect("a workbook");
    let xml = sheet_xml(&bytes, 4);
    assert!(xml.contains("Workings") || xml.contains("Capital gains workings"));
    // Gain is a formula: sale value − cost for tax − charges.
    assert!(xml.contains("J4-Q4-R4"), "{xml}");
    assert!(xml.contains("Sec 90 (was 55(2)(ac))"));
    assert!(xml.contains("Sec 198 (was 112A)"));
    assert!(xml.contains("MAX(0,B"));
}
