use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use rust_decimal_macros::dec;
use serde_json::json;

use super::nse::parse_nse_actions;
use super::*;
use crate::accounts::{Account, TrackingMode};
use crate::activities::Activity;
use crate::assets::Asset;

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn account(id: &str) -> Account {
    Account {
        id: id.into(),
        name: format!("Broker {id}"),
        currency: "INR".into(),
        is_active: true,
        tracking_mode: TrackingMode::Transactions,
        ..Account::default()
    }
}

fn asset(id: &str, symbol: &str) -> Asset {
    serde_json::from_value(json!({
        "id": id, "kind": "INVESTMENT", "name": format!("{symbol} Ltd"),
        "quoteMode": "MANUAL", "quoteCcy": "INR", "instrumentType": "EQUITY",
        "instrumentSymbol": symbol, "instrumentExchangeMic": "XNSE",
        "createdAt": "2020-01-01T00:00:00", "updatedAt": "2020-01-01T00:00:00"
    }))
    .unwrap()
}

fn act(account: &str, asset: &str, ty: &str, date: &str, qty: &str, price: &str) -> Activity {
    let mut value = json!({
        "id": format!("{account}-{asset}-{ty}-{date}-{qty}"), "accountId": account,
        "assetId": asset, "activityType": ty, "status": "POSTED",
        "activityDate": format!("{date}T00:00:00Z"), "currency": "INR",
        "createdAt": "2020-01-01T00:00:00Z", "updatedAt": "2020-01-01T00:00:00Z"
    });
    if ty == "SPLIT" {
        value["amount"] = json!(qty);
    } else {
        value["quantity"] = json!(qty);
        value["unitPrice"] = json!(price);
        value["amount"] =
            json!((qty.parse::<f64>().unwrap() * price.parse::<f64>().unwrap()).to_string());
    }
    serde_json::from_value(value).unwrap()
}

fn action(symbol: &str, subject: &str, ex: &str) -> ExchangeAction {
    ExchangeAction {
        symbol: symbol.into(),
        isin: None,
        company: None,
        subject: subject.into(),
        ex_date: d(ex),
        record_date: Some(d(ex)),
    }
}

#[test]
fn reads_nse_subjects() {
    assert_eq!(
        parse_subject("Bonus 1:1"),
        ActionKind::Bonus {
            new: dec!(1),
            held: dec!(1)
        }
    );
    assert_eq!(
        parse_subject("Bonus 2:5"),
        ActionKind::Bonus {
            new: dec!(2),
            held: dec!(5)
        }
    );
    assert_eq!(
        parse_subject(
            "Face Value Split (Sub-Division) - From Rs 10/- Per Share To Rs 2/- Per Share"
        ),
        ActionKind::Split { ratio: dec!(5) }
    );
    assert_eq!(
        parse_subject(
            "Face Value Split (Sub-Division) - From Re 1/- Per Share To Re 0.50/- Per Share"
        ),
        ActionKind::Split { ratio: dec!(2) }
    );
    assert_eq!(
        parse_subject("Consolidation Of Shares From Rs 1/- Per Share To Rs 10/- Per Share"),
        ActionKind::Split { ratio: dec!(0.1) }
    );
    assert_eq!(parse_subject("Demerger"), ActionKind::NeedsReview);
    assert_eq!(
        parse_subject("Scheme Of Arrangement"),
        ActionKind::NeedsReview
    );
    assert_eq!(
        parse_subject("Interim Dividend - Rs 7 Per Share"),
        ActionKind::Dividend { per_share: dec!(7) }
    );
    assert_eq!(parse_subject("Annual General Meeting"), ActionKind::Ignored);
    assert_eq!(parse_subject("Buyback"), ActionKind::Ignored);
}

#[test]
fn reads_nse_reply_rows() {
    let body = json!([
        {"symbol": "EXAMPLE", "series": "EQ", "faceVal": "10", "subject": "Bonus 1:1",
         "exDate": "26-Nov-2025", "recDate": "26-Nov-2025", "comp": "Example Ltd", "isin": "INE000A01011"},
        {"symbol": "EXAMPLE", "series": "EQ", "subject": "Dividend - Rs 5", "exDate": "-", "recDate": "-"},
        {"symbol": "EXAMPLE", "series": "N1", "subject": "Interest Payment", "exDate": "01-Jan-2026"}
    ]);
    let rows = parse_nse_actions(&body, "EXAMPLE");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ex_date, d("2025-11-26"));
    assert_eq!(rows[0].record_date, Some(d("2025-11-26")));
    assert_eq!(rows[0].isin.as_deref(), Some("INE000A01011"));
    assert_eq!(rows[0].company.as_deref(), Some("Example Ltd"));
    assert!(parse_nse_actions(&json!({"data": []}), "X").is_empty());
}

#[test]
fn proposes_missing_bonuses_and_splits_for_shares_held_at_the_ex_date() {
    let accounts = vec![account("z")];
    let assets = vec![
        asset("amc", "AMC"),
        asset("bld", "BLD"),
        asset("old", "OLD"),
    ];
    let activities = vec![
        act("z", "amc", "BUY", "2024-01-10", "12", "3000"),
        act("z", "amc", "BUY", "2024-06-10", "5", "3700"),
        // Bought on the ex-date: not entitled.
        act("z", "amc", "BUY", "2025-11-26", "3", "2600"),
        act("z", "bld", "BUY", "2026-02-01", "70", "800"),
        // Sold out before its bonus.
        act("z", "old", "BUY", "2020-01-01", "10", "100"),
        act("z", "old", "SELL", "2021-01-01", "10", "120"),
    ];
    let actions = HashMap::from([
        (
            "AMC".to_string(),
            vec![action("AMC", "Bonus 1:1", "2025-11-26")],
        ),
        (
            "BLD".to_string(),
            vec![
                action(
                    "BLD",
                    "Face Value Split (Sub-Division) - From Rs 10/- Per Share To Rs 2/- Per Share",
                    "2026-10-08",
                ),
                action("BLD", "Final Dividend - Rs 2", "2026-08-01"),
                // Not yet happened.
                action("BLD", "Bonus 1:2", "2027-01-15"),
            ],
        ),
        (
            "OLD".to_string(),
            vec![action("OLD", "Bonus 1:1", "2022-01-01")],
        ),
    ]);
    let (proposals, recorded) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(recorded, 0);
    assert_eq!(proposals.len(), 2, "{proposals:#?}");
    assert_eq!(proposals[0].kind, ProposalKind::Bonus);
    assert_eq!(proposals[0].symbol, "AMC");
    assert_eq!(proposals[0].held_quantity, dec!(17));
    assert_eq!(proposals[0].bonus_quantity, Some(dec!(17)));
    assert_eq!(proposals[1].kind, ProposalKind::Split);
    assert_eq!(proposals[1].split_ratio, Some(dec!(5)));
    assert_eq!(proposals[1].held_quantity, dec!(70));

    let symbols = symbols_to_check(&accounts, &assets, &activities, d("2026-11-23"), None);
    assert_eq!(symbols, vec!["AMC".to_string(), "BLD".to_string()]);
}

#[test]
fn skips_actions_already_recorded() {
    let accounts = vec![account("z")];
    let assets = vec![asset("amc", "AMC"), asset("bld", "BLD"), asset("cv", "CV")];
    let activities = vec![
        act("z", "amc", "BUY", "2024-01-10", "17", "3000"),
        act("z", "amc", "BUY", "2025-11-27", "17", "0"),
        act("z", "bld", "BUY", "2026-02-01", "70", "800"),
        act("z", "bld", "SPLIT", "2026-10-08", "5", "0"),
        act("z", "cv", "BUY", "2025-01-01", "10", "100"),
    ];
    let mut conversion = act("z", "cv", "ADJUSTMENT", "2026-03-02", "10", "0");
    conversion.subtype = Some("CONVERSION_OUT".into());
    let mut activities = activities;
    activities.push(conversion);
    let actions = HashMap::from([
        (
            "AMC".to_string(),
            vec![action("AMC", "Bonus 1:1", "2025-11-26")],
        ),
        (
            "BLD".to_string(),
            vec![action(
                "BLD",
                "Face Value Split - From Rs 10/- To Rs 2/-",
                "2026-10-08",
            )],
        ),
        (
            "CV".to_string(),
            vec![action(
                "CV",
                "Face Value Split - From Rs 10/- To Rs 1/-",
                "2026-03-02",
            )],
        ),
    ]);
    let (proposals, recorded) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert!(proposals.is_empty(), "{proposals:#?}");
    assert_eq!(recorded, 3);
}

#[test]
fn flags_demergers_and_leaves_holdings_mode_accounts_alone() {
    let mut holdings_account = account("h");
    holdings_account.tracking_mode = TrackingMode::Holdings;
    let accounts = vec![account("z"), holdings_account];
    let assets = vec![asset("par", "PAR")];
    let activities = vec![
        act("z", "par", "BUY", "2024-01-10", "8", "1000"),
        act("h", "par", "BUY", "2024-01-10", "8", "1000"),
    ];
    let actions = HashMap::from([(
        "PAR".to_string(),
        vec![action(
            "PAR",
            "Scheme Of Arrangement (Demerger)",
            "2025-05-01",
        )],
    )]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].kind, ProposalKind::Review);
    assert_eq!(proposals[0].account_id, "z");
    assert_eq!(proposals[0].held_quantity, dec!(8));
}

#[test]
fn bonus_fractions_are_dropped() {
    let accounts = vec![account("z")];
    let assets = vec![asset("frac", "FRAC")];
    let activities = vec![act("z", "frac", "BUY", "2024-01-10", "7", "100")];
    let actions = HashMap::from([(
        "FRAC".to_string(),
        vec![action("FRAC", "Bonus 1:2", "2025-01-01")],
    )]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(proposals[0].bonus_quantity, Some(dec!(3)));
}

/// NSE's reply for HDFCAMC as a browser received it on 23 Nov 2026 (public
/// market data, trimmed to four rows).
const NSE_HDFCAMC_REPLY: &str = r#"[
{"bcEndDate":"-","bcStartDate":"-","caBroadcastDate":null,"comp":"HDFC Asset Management Company Limited","exDate":"05-Jun-2026","faceVal":"5","ind":"-","isin":"INE127D01025","ndEndDate":"-","ndStartDate":"-","recDate":"05-Jun-2026","series":"EQ","subject":"Dividend - Rs 54 Per Share","symbol":"HDFCAMC"},
{"bcEndDate":"-","bcStartDate":"-","caBroadcastDate":null,"comp":"HDFC Asset Management Company Limited","exDate":"26-Nov-2025","faceVal":"5","ind":"-","isin":"INE127D01025","ndEndDate":"-","ndStartDate":"-","recDate":"26-Nov-2025","series":"EQ","subject":"Bonus 1:1","symbol":"HDFCAMC"},
{"bcEndDate":"29-Jun-2022","bcStartDate":"11-Jun-2022","caBroadcastDate":null,"comp":"HDFC Asset Management Company Limited","exDate":"09-Jun-2022","faceVal":"5","ind":"-","isin":"INE127D01025","ndEndDate":"-","ndStartDate":"-","recDate":"-","series":"EQ","subject":"Annual General Meeting/Dividend - Rs 42 Per Share","symbol":"HDFCAMC"},
{"bcEndDate":"-","bcStartDate":"-","caBroadcastDate":null,"comp":"HDFC Asset Management Company Limited","exDate":"06-Mar-2019","faceVal":"5","ind":"-","isin":"INE127D01025","ndEndDate":"-","ndStartDate":"-","recDate":"07-Mar-2019","series":"EQ","subject":" Interim Dividend - Rs 12 Per Share","symbol":"HDFCAMC"}
]"#;

#[test]
fn reads_a_real_nse_reply_and_proposes_its_bonus() {
    let body: serde_json::Value = serde_json::from_str(NSE_HDFCAMC_REPLY).unwrap();
    let rows = parse_nse_actions(&body, "HDFCAMC");
    assert_eq!(rows.len(), 4);
    let bonus = rows.iter().find(|r| r.subject == "Bonus 1:1").unwrap();
    assert_eq!(bonus.ex_date, d("2025-11-26"));
    assert_eq!(bonus.record_date, Some(d("2025-11-26")));
    assert_eq!(rows[2].record_date, None);

    let accounts = vec![account("z")];
    let assets = vec![asset("amc", "HDFCAMC")];
    let mut activities = vec![
        act("z", "amc", "BUY", "2024-01-10", "17", "3000"),
        act("z", "amc", "BUY", "2025-12-24", "1", "2669.6"),
    ];
    let actions = HashMap::from([("HDFCAMC".to_string(), rows)]);
    let (proposals, recorded) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(recorded, 0);
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].bonus_quantity, Some(dec!(17)));
    assert_eq!(proposals[0].activity_date, d("2025-11-26"));

    // Once the bonus is in, nothing is proposed.
    activities.push(act("z", "amc", "BUY", "2025-11-27", "17", "0"));
    let (proposals, recorded) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert!(proposals.is_empty());
    assert_eq!(recorded, 1);
}

#[test]
fn reads_dividend_subjects() {
    for (subject, rate) in [
        ("Dividend - Rs 54 Per Share", dec!(54)),
        (
            "Annual General Meeting/Dividend - Rs 42 Per Share",
            dec!(42),
        ),
        (" Annual General Meeting/Dividend - Rs 28 Per Sh", dec!(28)),
        ("Final Dividend - Re 0.50 Per Share", dec!(0.5)),
        (
            "Interim Dividend - Rs 5 Per Share / Special Dividend - Rs 3 Per Share",
            dec!(8),
        ),
    ] {
        assert_eq!(
            parse_subject(subject),
            ActionKind::Dividend { per_share: rate },
            "{subject}"
        );
    }
    assert_eq!(parse_subject("Dividend"), ActionKind::Ignored);
}

#[test]
fn proposes_dividends_from_a_date_including_shares_sold_since() {
    let body: serde_json::Value = serde_json::from_str(NSE_HDFCAMC_REPLY).unwrap();
    let mut rows = parse_nse_actions(&body, "HDFCAMC");
    rows.push(action(
        "HDFCAMC",
        "Dividend - Rs 90 Per Share",
        "2025-06-06",
    ));
    let accounts = vec![account("z")];
    let assets = vec![asset("amc", "HDFCAMC"), asset("gone", "GONE")];
    let mut activities = vec![
        act("z", "amc", "BUY", "2024-01-10", "17", "3000"),
        act("z", "amc", "BUY", "2025-11-27", "17", "0"),
        act("z", "gone", "BUY", "2024-01-10", "10", "100"),
        act("z", "gone", "SELL", "2025-09-01", "10", "120"),
    ];
    let actions = HashMap::from([
        ("HDFCAMC".to_string(), rows),
        (
            "GONE".to_string(),
            vec![action(
                "GONE",
                "Final Dividend - Rs 2.5 Per Share",
                "2025-07-01",
            )],
        ),
    ]);
    let since = Some(d("2025-04-01"));
    let today = d("2026-11-23");
    assert_eq!(
        symbols_to_check(&accounts, &assets, &activities, today, since),
        vec!["GONE".to_string(), "HDFCAMC".to_string()]
    );
    assert_eq!(
        symbols_to_check(&accounts, &assets, &activities, today, None),
        vec!["HDFCAMC".to_string()]
    );
    let (proposals, _) =
        propose_corporate_actions(&accounts, &assets, &activities, &actions, today, since);
    let dividends: Vec<_> = proposals
        .iter()
        .filter(|p| p.kind == ProposalKind::Dividend)
        .map(|p| (p.symbol.as_str(), p.activity_date, p.dividend_amount))
        .collect();
    assert_eq!(
        dividends,
        vec![
            ("HDFCAMC", d("2025-06-06"), Some(dec!(1530))),
            ("GONE", d("2025-07-01"), Some(dec!(25))),
            ("HDFCAMC", d("2026-06-05"), Some(dec!(1836))),
        ]
    );
    // Without a start date no dividends are proposed.
    let (proposals, _) =
        propose_corporate_actions(&accounts, &assets, &activities, &actions, today, None);
    assert!(proposals.iter().all(|p| p.kind != ProposalKind::Dividend));

    // A dividend recorded on its payment date counts as recorded.
    let mut paid = act("z", "amc", "DIVIDEND", "2026-07-02", "0", "0");
    paid.quantity = None;
    paid.amount = Some(dec!(1836));
    activities.push(paid);
    let (proposals, _) =
        propose_corporate_actions(&accounts, &assets, &activities, &actions, today, since);
    assert!(!proposals.iter().any(|p| p.activity_date == d("2026-06-05")));
}

fn with_isin(mut asset: Asset, isin: &str) -> Asset {
    asset.metadata = Some(json!({"identifiers": {"isin": isin}}));
    asset
}

fn conversion_out(account: &str, asset: &str, date: &str, qty: &str) -> Activity {
    let mut a = act(account, asset, "ADJUSTMENT", date, qty, "0");
    a.subtype = Some("CONVERSION_OUT".into());
    a
}

#[test]
fn proposes_hdfc_merger_from_the_built_in_list() {
    // 15 HDFC Ltd held on the 13 Jul 2023 record date, as a manual asset
    // (delisted, no exchange); HDFC Bank shares sold later.
    let mut hdfc = with_isin(asset("hdfc", "HDFC"), "INE001A01036");
    hdfc.instrument_exchange_mic = None;
    let bank = with_isin(asset("bank", "HDFCBANK"), "INE040A01034");
    let activities = vec![
        act("z", "hdfc", "BUY", "2022-03-01", "10", "2000"),
        act("z", "hdfc", "BUY", "2023-05-01", "5", "2500"),
        // Bought on the record date: settles after it.
        act("z", "hdfc", "BUY", "2023-07-13", "1", "2700"),
        act("z", "bank", "SELL", "2023-09-01", "25", "1500"),
    ];
    let (proposals, recorded) = propose_known_mergers(
        &[account("z")],
        &[hdfc.clone(), bank],
        &activities,
        d("2026-12-25"),
    );
    assert_eq!(recorded, 0);
    assert_eq!(proposals.len(), 1);
    let p = &proposals[0];
    assert_eq!(p.kind, ProposalKind::Merger);
    assert_eq!(p.asset_id, "hdfc");
    assert_eq!(p.activity_date, d("2023-07-13"));
    assert_eq!(p.held_quantity, dec!(15));
    // 15 × 42/25 = 25.2: 25 shares and 0.2 paid in cash.
    assert_eq!(p.to_quantity, Some(dec!(25)));
    assert_eq!(p.cash_fraction, Some(dec!(0.2)));
    assert_eq!(p.to_symbol.as_deref(), Some("HDFCBANK"));
    assert_eq!(p.to_asset_id.as_deref(), Some("bank"));

    // Once the conversion is in, nothing is proposed.
    let mut done = activities.clone();
    done.push(conversion_out("z", "hdfc", "2023-07-17", "15"));
    let (proposals, recorded) =
        propose_known_mergers(&[account("z")], &[hdfc], &done, d("2026-12-25"));
    assert!(proposals.is_empty());
    assert_eq!(recorded, 1);
}

#[test]
fn no_merger_proposal_when_sold_before_the_record_date() {
    // Cigniti's record date is 16 May 2026; the shares were sold two days before.
    let cigniti = with_isin(asset("cig", "CIGNITITEC"), "INE675C01017");
    let activities = vec![
        act("d", "cig", "BUY", "2024-11-01", "10", "1500"),
        act("d", "cig", "SELL", "2026-05-14", "10", "1200"),
    ];
    let (proposals, _) =
        propose_known_mergers(&[account("d")], &[cigniti], &activities, d("2026-12-25"));
    assert!(proposals.is_empty());
}

#[test]
fn known_merger_replaces_the_nse_review_proposal() {
    let idfc = asset("idfc", "IDFC");
    let activities = vec![act("z", "idfc", "BUY", "2024-01-10", "100", "110")];
    let mut actions = HashMap::new();
    actions.insert(
        "IDFC".to_string(),
        vec![action("IDFC", "Scheme Of Amalgamation", "2024-10-10")],
    );
    let (proposals, _) = propose_corporate_actions(
        &[account("z")],
        &[idfc],
        &activities,
        &actions,
        d("2026-12-25"),
        None,
    );
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].kind, ProposalKind::Merger);
    assert_eq!(proposals[0].to_quantity, Some(dec!(155)));
    assert_eq!(proposals[0].cash_fraction, None);
}

#[test]
fn a_merger_entered_as_a_transfer_is_not_proposed_again() {
    let hdfc = with_isin(asset("hdfc", "HDFC"), "INE001A01036");
    let activities = vec![
        act("z", "hdfc", "BUY", "2022-03-01", "10", "2000"),
        act("z", "hdfc", "TRANSFER_OUT", "2023-07-20", "10", "0"),
    ];
    let (proposals, recorded) =
        propose_known_mergers(&[account("z")], &[hdfc], &activities, d("2026-12-25"));
    assert!(proposals.is_empty());
    assert_eq!(recorded, 1);
}

#[test]
fn a_holding_worth_less_than_one_new_share_is_flagged_for_review() {
    // 3 Inox Leisure × 3/10 = 0.9 PVR: all paid in cash.
    let inox = with_isin(asset("inox", "INOXLEISUR"), "INE312H01016");
    let activities = vec![act("z", "inox", "BUY", "2022-01-01", "3", "500")];
    let (proposals, _) =
        propose_known_mergers(&[account("z")], &[inox], &activities, d("2026-12-25"));
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].kind, ProposalKind::Review);
    assert_eq!(proposals[0].to_quantity, None);
    assert_eq!(proposals[0].cash_fraction, Some(dec!(0.9)));
}

#[test]
fn a_small_sale_after_the_record_date_is_not_the_merger() {
    // 0.2 of a share sold for cash is not the 15 shares converting.
    let hdfc = with_isin(asset("hdfc", "HDFC"), "INE001A01036");
    let activities = vec![
        act("z", "hdfc", "BUY", "2022-03-01", "15", "2000"),
        act("z", "hdfc", "SELL", "2023-08-01", "0.2", "1600"),
    ];
    let (proposals, recorded) =
        propose_known_mergers(&[account("z")], &[hdfc], &activities, d("2026-12-25"));
    assert_eq!(recorded, 0);
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].held_quantity, dec!(15));
}

#[test]
fn under_t_plus_two_a_buy_on_the_ex_date_does_not_count() {
    // GSK Consumer: record date Fri 17 Apr 2020, ex-date Thu 16 Apr.
    let gsk = with_isin(asset("gsk", "GSKCONS"), "INE264A01014");
    let activities = vec![
        act("z", "gsk", "BUY", "2020-01-10", "2", "8000"),
        act("z", "gsk", "BUY", "2020-04-16", "1", "8000"),
    ];
    let (proposals, _) =
        propose_known_mergers(&[account("z")], &[gsk], &activities, d("2026-12-25"));
    assert_eq!(proposals[0].held_quantity, dec!(2));
    assert_eq!(proposals[0].to_quantity, Some(dec!(8)));
    assert_eq!(proposals[0].cash_fraction, Some(dec!(0.78)));
}

fn bse_asset(id: &str, symbol: &str, isin: Option<&str>) -> Asset {
    let mut asset = asset(id, symbol);
    asset.instrument_exchange_mic = Some("XBOM".into());
    asset.metadata = isin.map(|isin| json!({"identifiers": {"isin": isin}}));
    asset
}

#[test]
fn checks_sold_shares_that_look_short_of_purchases() {
    let accounts = vec![account("z")];
    let assets = vec![asset("short", "SHORT"), asset("done", "DONE")];
    let activities = vec![
        act("z", "short", "BUY", "2023-01-10", "10", "100"),
        act("z", "short", "SELL", "2024-02-01", "12", "120"),
        act("z", "done", "BUY", "2023-01-10", "10", "100"),
        act("z", "done", "SELL", "2024-02-01", "10", "120"),
    ];
    let symbols = symbols_to_check(&accounts, &assets, &activities, d("2026-11-23"), None);
    assert_eq!(symbols, ["SHORT"]);
}

#[test]
fn takes_a_bse_listings_actions_only_from_the_same_company() {
    let accounts = vec![account("z")];
    let assets = vec![
        bse_asset("same", "1PAINT.BO", Some("INE000X01012")),
        bse_asset("other", "CLASH", Some("INE000Y01018")),
        bse_asset("unknown", "NOISIN", None),
        bse_asset("code", "500001", Some("INE000Z01015")),
    ];
    let activities: Vec<Activity> = assets
        .iter()
        .map(|a| act("z", &a.id, "BUY", "2023-01-10", "10", "100"))
        .collect();
    let symbols = symbols_to_check(&accounts, &assets, &activities, d("2026-11-23"), None);
    assert_eq!(symbols, ["1PAINT", "CLASH"]);
    let bonus = |symbol: &str, isin: &str| ExchangeAction {
        isin: Some(isin.into()),
        ..action(symbol, "Bonus 1:5", "2023-09-22")
    };
    let actions = HashMap::from([
        // A split renumbers the ISIN's serial: still the same company.
        ("1PAINT".to_string(), vec![bonus("1PAINT", "INE000X01020")]),
        ("CLASH".to_string(), vec![bonus("CLASH", "INE000W01011")]),
    ]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    let symbols: Vec<&str> = proposals.iter().map(|p| p.symbol.as_str()).collect();
    assert_eq!(symbols, ["1PAINT"]);
}

#[test]
fn bse_only_tickers_are_told_apart_from_nse_symbols() {
    let assets = vec![
        bse_asset("bse", "ONLYB.BSE", Some("INE000X01014")),
        bse_asset("both-b", "BOTH", Some("INE000Y01012")),
        asset("both-n", "BOTH"),
    ];
    assert_eq!(
        bse_only_symbols(&assets),
        HashSet::from(["ONLYB".to_string()])
    );
}

#[test]
fn later_actions_count_the_shares_from_earlier_unrecorded_ones() {
    let accounts = vec![account("z")];
    let assets = vec![asset("chn", "CHN")];
    let activities = vec![
        act("z", "chn", "BUY", "2019-03-11", "13", "410"),
        // Bought after the split: already in post-split shares.
        act("z", "chn", "BUY", "2021-02-03", "4", "95"),
    ];
    let actions = HashMap::from([(
        "CHN".to_string(),
        // NSE lists newest first.
        vec![
            action("CHN", "Final Dividend - Rs 3", "2022-07-14"),
            action("CHN", "Bonus 1:1", "2021-08-19"),
            action(
                "CHN",
                "Face Value Split (Sub-Division) - From Rs 10/- Per Share To Rs 2/- Per Share",
                "2020-11-05",
            ),
        ],
    )]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        Some(d("2022-04-01")),
    );
    assert_eq!(proposals.len(), 3, "{proposals:#?}");
    // 13 shares split 5 for 1.
    assert_eq!(proposals[0].kind, ProposalKind::Split);
    assert_eq!(proposals[0].held_quantity, dec!(13));
    // 65 from the split plus 4 bought after it.
    assert_eq!(proposals[1].kind, ProposalKind::Bonus);
    assert_eq!(proposals[1].held_quantity, dec!(69));
    assert_eq!(proposals[1].bonus_quantity, Some(dec!(69)));
    // The bonus shares earn the dividend too.
    assert_eq!(proposals[2].kind, ProposalKind::Dividend);
    assert_eq!(proposals[2].held_quantity, dec!(138));
    assert_eq!(proposals[2].dividend_amount, Some(dec!(414)));
}

#[test]
fn a_sale_from_before_the_first_statement_does_not_hide_later_shares() {
    let accounts = vec![account("z")];
    let assets = vec![asset("old", "OLDH")];
    let activities = vec![
        // Bought before the history starts: the sale has no recorded buy.
        act("z", "old", "SELL", "2018-05-09", "6", "910"),
        act("z", "old", "BUY", "2024-08-21", "7", "1330"),
    ];
    let actions = HashMap::from([(
        "OLDH".to_string(),
        vec![action("OLDH", "Bonus 3:1", "2025-03-17")],
    )]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(proposals.len(), 1, "{proposals:#?}");
    assert_eq!(proposals[0].held_quantity, dec!(7));
    assert_eq!(proposals[0].bonus_quantity, Some(dec!(21)));
}

#[test]
fn a_same_day_sale_listed_before_its_purchase_leaves_nothing_held() {
    let accounts = vec![account("z")];
    let assets = vec![asset("day", "DAYT")];
    let activities = vec![
        // An intraday round trip with no times: the sale sorts first.
        act("z", "day", "SELL", "2024-08-21", "9", "1340"),
        act("z", "day", "BUY", "2024-08-21", "9", "1330"),
    ];
    let actions = HashMap::from([(
        "DAYT".to_string(),
        vec![action("DAYT", "Bonus 1:1", "2025-03-17")],
    )]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert!(proposals.is_empty(), "{proposals:#?}");
}

#[test]
fn a_bonus_of_another_security_leaves_the_shares_alone() {
    // These add preference shares or debentures, not more equity shares.
    for subject in [
        "Scheme Of Arrangement - Bonus Ncrps 3:1",
        "Bonus Issue Of Non-Convertible Redeemable Preference Shares 2:7",
        "Bonus Debentures 1:1",
    ] {
        assert_eq!(parse_subject(subject), ActionKind::Ignored, "{subject}");
    }
    assert_eq!(
        parse_subject("Bonus 3:7"),
        ActionKind::Bonus {
            new: dec!(3),
            held: dec!(7)
        }
    );
}

#[test]
fn a_bonus_and_split_on_one_ex_date_apply_split_first_bonus_next_day() {
    let accounts = vec![account("z")];
    let assets = vec![asset("two", "TWOX")];
    let activities = vec![act("z", "two", "BUY", "2024-02-19", "11", "6200")];
    let actions = HashMap::from([(
        "TWOX".to_string(),
        vec![
            action("TWOX", "Bonus 4:1", "2025-04-09"),
            action(
                "TWOX",
                "Face Value Split (Sub-Division) - From Rs 2/- Per Share To Re 1/- Per Share",
                "2025-04-09",
            ),
        ],
    )]);
    let (proposals, _) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(proposals.len(), 2, "{proposals:#?}");
    let split = proposals
        .iter()
        .find(|p| p.kind == ProposalKind::Split)
        .unwrap();
    let bonus = proposals
        .iter()
        .find(|p| p.kind == ProposalKind::Bonus)
        .unwrap();
    assert_eq!(split.held_quantity, dec!(11));
    assert_eq!(split.activity_date, d("2025-04-09"));
    // 11 shares split to 22, then 4 for 1: 88 more, 110 in all.
    assert_eq!(bonus.held_quantity, dec!(22));
    assert_eq!(bonus.bonus_quantity, Some(dec!(88)));
    assert_eq!(bonus.activity_date, d("2025-04-10"));
}

#[test]
fn a_bonus_after_an_accepted_same_day_split_counts_the_split_shares() {
    let accounts = vec![account("z")];
    let assets = vec![asset("two", "TWOX")];
    let activities = vec![
        act("z", "two", "BUY", "2024-02-19", "11", "6200"),
        // The split card was accepted first: it is recorded on its ex-date.
        act("z", "two", "SPLIT", "2025-04-09", "2", "0"),
    ];
    let actions = HashMap::from([(
        "TWOX".to_string(),
        vec![
            action("TWOX", "Bonus 4:1", "2025-04-09"),
            action(
                "TWOX",
                "Face Value Split (Sub-Division) - From Rs 2/- Per Share To Re 1/- Per Share",
                "2025-04-09",
            ),
        ],
    )]);
    let (proposals, recorded) = propose_corporate_actions(
        &accounts,
        &assets,
        &activities,
        &actions,
        d("2026-11-23"),
        None,
    );
    assert_eq!(recorded, 1);
    assert_eq!(proposals.len(), 1, "{proposals:#?}");
    let bonus = &proposals[0];
    assert_eq!(bonus.kind, ProposalKind::Bonus);
    assert_eq!(bonus.held_quantity, dec!(22));
    assert_eq!(bonus.bonus_quantity, Some(dec!(88)));
    assert_eq!(bonus.activity_date, d("2025-04-10"));
}
