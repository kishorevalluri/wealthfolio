//! Portfolio and tax report for one financial year: holdings with unrealised
//! gains and return a year (XIRR), the year's capital gains, and its
//! dividends and interest. It is downloaded as an Excel workbook, and the
//! same data is shown on a page to print or save as PDF.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet};
use serde::{Deserialize, Serialize};

use super::{
    compute_indian_harvest_plan, compute_indian_tax_summary, IndianTaxYearSummary, LotRecord,
    LotRepositoryTrait,
};
use crate::accounts::Account;
use crate::activities::ActivityServiceTrait;
use crate::assets::AssetServiceTrait;
use crate::errors::{Error, Result};
use crate::portfolio::holdings::{HoldingType, HoldingsServiceTrait};
use crate::quotes::QuoteServiceTrait;

/// One holding of one account, valued now.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndianReportHolding {
    pub account_id: String,
    pub account_name: String,
    pub asset_id: String,
    pub name: String,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    /// "Security", "Cash" or "Alternative".
    pub kind: String,
    pub quantity: Decimal,
    /// Cost of the units held, as bought (with charges).
    pub cost: Decimal,
    pub value: Decimal,
    pub unrealised_gain: Decimal,
    /// Unrealised gain for tax, split by holding period (rupee lots of
    /// transactions-mode accounts only).
    pub short_term_gain: Option<Decimal>,
    pub long_term_gain: Option<Decimal>,
    /// Return a year on the units held, from their purchase dates and costs.
    pub xirr: Option<Decimal>,
    /// Share of the total value.
    pub weight: Decimal,
}

/// Everything the report shows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndianReport {
    pub fy_start_year: i32,
    pub as_of: Option<NaiveDate>,
    pub base_currency: String,
    pub holdings: Vec<IndianReportHolding>,
    pub total_cost: Decimal,
    pub total_value: Decimal,
    pub total_unrealised_gain: Decimal,
    pub total_short_term_gain: Decimal,
    pub total_long_term_gain: Decimal,
    /// Return a year on every unit held in transactions-mode accounts.
    pub xirr: Option<Decimal>,
    pub tax: IndianTaxYearSummary,
}

fn decimal(value: &str) -> Decimal {
    value.trim().parse().unwrap_or(Decimal::ZERO)
}

/// Annual rate `r` at which the dated flows are worth nothing today
/// (outflows negative). `None` when there is no sign change or no answer
/// between -99% and +1,000,000% a year.
pub fn xirr(flows: &[(NaiveDate, f64)]) -> Option<f64> {
    let first = flows.iter().map(|(d, _)| *d).min()?;
    let has_in = flows.iter().any(|(_, a)| *a > 0.0);
    let has_out = flows.iter().any(|(_, a)| *a < 0.0);
    if !has_in || !has_out {
        return None;
    }
    let npv = |rate: f64| -> f64 {
        flows
            .iter()
            .map(|(d, a)| {
                let years = (*d - first).num_days() as f64 / 365.0;
                a / (1.0 + rate).powf(years)
            })
            .sum()
    };
    let (mut lo, mut hi) = (-0.99_f64, 10_000.0_f64);
    let (mut f_lo, f_hi) = (npv(lo), npv(hi));
    if !f_lo.is_finite() || !f_hi.is_finite() || f_lo.signum() == f_hi.signum() {
        return None;
    }
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        let f_mid = npv(mid);
        if f_mid.abs() < 1e-9 || (hi - lo) < 1e-10 {
            return Some(mid);
        }
        if f_mid.signum() == f_lo.signum() {
            lo = mid;
            f_lo = f_mid;
        } else {
            hi = mid;
        }
    }
    Some((lo + hi) / 2.0)
}

/// XIRR of open lots: each lot's cost on its purchase day, and the value of
/// all of them today. Lots carry their purchase date and cost through
/// transfers and mergers, so this works where trade history does not.
pub fn lots_xirr(lots: &[&LotRecord], price: Decimal, today: NaiveDate) -> Option<Decimal> {
    let mut flows = Vec::new();
    let mut value = Decimal::ZERO;
    for lot in lots {
        let open = NaiveDate::parse_from_str(lot.open_date.get(..10)?, "%Y-%m-%d").ok()?;
        let split = Some(decimal(&lot.split_ratio))
            .filter(|r| *r > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        value += decimal(&lot.remaining_quantity) * split * price;
        flows.push((open, -decimal(&lot.remaining_cost_basis_base).to_f64()?));
    }
    // A lot bought today has no time to earn a return.
    if flows.iter().all(|(d, _)| *d >= today) {
        return None;
    }
    flows.push((today, value.to_f64()?));
    xirr(&flows).and_then(|r| Decimal::try_from(r).ok().map(|d| d.round_dp(4)))
}

/// Builds the report for `accounts` and the financial year starting in
/// `fy_start_year`. Holdings are valued today, whatever the year.
#[allow(clippy::too_many_arguments)]
pub async fn compute_indian_report(
    holdings_service: &dyn HoldingsServiceTrait,
    lots_repo: &dyn LotRepositoryTrait,
    asset_service: &dyn AssetServiceTrait,
    activity_service: &dyn ActivityServiceTrait,
    quote_service: &dyn QuoteServiceTrait,
    accounts: &[Account],
    base_currency: &str,
    fy_start_year: i32,
    today: NaiveDate,
) -> Result<IndianReport> {
    let account_ids: Vec<String> = accounts.iter().map(|a| a.id.clone()).collect();
    let mut report = IndianReport {
        fy_start_year,
        as_of: Some(today),
        base_currency: base_currency.to_string(),
        ..Default::default()
    };
    if account_ids.is_empty() {
        return Ok(report);
    }
    report.tax = compute_indian_tax_summary(
        lots_repo,
        asset_service,
        activity_service,
        &account_ids,
        fy_start_year,
    )
    .await?;
    let plan = compute_indian_harvest_plan(
        lots_repo,
        asset_service,
        activity_service,
        quote_service,
        &account_ids,
        today,
    )
    .await?;
    let tax_view: HashMap<(&str, &str), _> = plan
        .holdings
        .iter()
        .map(|h| ((h.account_id.as_str(), h.asset_id.as_str()), h))
        .collect();

    let mut open_lots: Vec<LotRecord> = Vec::new();
    for id in &account_ids {
        open_lots.extend(lots_repo.get_open_lots_for_account(id).await?);
    }
    let mut lots_by_holding: HashMap<(&str, &str), Vec<&LotRecord>> = HashMap::new();
    for lot in &open_lots {
        lots_by_holding
            .entry((lot.account_id.as_str(), lot.asset_id.as_str()))
            .or_default()
            .push(lot);
    }

    let assets = asset_service.get_assets()?;
    let isins: HashMap<&str, String> = assets
        .iter()
        .filter_map(|a| {
            let isin = a
                .metadata
                .as_ref()?
                .get("identifiers")?
                .get("isin")?
                .as_str()?
                .trim()
                .to_string();
            (!isin.is_empty()).then_some((a.id.as_str(), isin))
        })
        .collect();

    // Every open lot priced, for the portfolio's XIRR.
    let mut all_flows: Vec<(NaiveDate, f64)> = Vec::new();
    let mut all_value = 0.0;
    for account in accounts {
        for holding in holdings_service
            .get_holdings(&account.id, base_currency)
            .await?
        {
            if holding.is_closed
                || holding.quantity.is_zero() && holding.market_value.base.is_zero()
            {
                continue;
            }
            let (asset_id, name, symbol, kind) = match (&holding.holding_type, &holding.instrument)
            {
                (HoldingType::Cash, _) => (
                    holding.id.clone(),
                    format!("Cash ({})", holding.local_currency),
                    None,
                    "Cash",
                ),
                (kind, Some(i)) => (
                    i.id.clone(),
                    i.name.clone().unwrap_or_else(|| i.symbol.clone()),
                    Some(i.symbol.clone()),
                    if *kind == HoldingType::AlternativeAsset {
                        "Alternative"
                    } else {
                        "Security"
                    },
                ),
                (_, None) => continue,
            };
            let cost = holding
                .cost_basis
                .as_ref()
                .map(|c| c.base)
                .unwrap_or(holding.market_value.base);
            let key = (account.id.as_str(), asset_id.as_str());
            let tax = tax_view.get(&key);
            let xirr = match (lots_by_holding.get(&key), tax) {
                (Some(lots), Some(t)) => {
                    for lot in lots {
                        if let (Some(open), Some(amount)) = (
                            lot.open_date
                                .get(..10)
                                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
                            decimal(&lot.remaining_cost_basis_base).to_f64(),
                        ) {
                            all_flows.push((open, -amount));
                        }
                    }
                    all_value += t.value.to_f64().unwrap_or_default();
                    lots_xirr(lots, t.price, today)
                }
                _ => None,
            };
            report.holdings.push(IndianReportHolding {
                account_id: account.id.clone(),
                account_name: account.name.clone(),
                isin: isins.get(asset_id.as_str()).cloned(),
                asset_id: asset_id.clone(),
                name,
                symbol,
                kind: kind.to_string(),
                quantity: holding.quantity,
                cost,
                value: holding.market_value.base,
                unrealised_gain: holding.market_value.base - cost,
                short_term_gain: tax.map(|t| t.short_term_gain),
                long_term_gain: tax.map(|t| t.long_term_gain),
                xirr,
                weight: Decimal::ZERO,
            });
        }
    }
    report.holdings.sort_by(|a, b| {
        b.value
            .cmp(&a.value)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.account_name.cmp(&b.account_name))
    });
    report.total_cost = report.holdings.iter().map(|h| h.cost).sum();
    report.total_value = report.holdings.iter().map(|h| h.value).sum();
    report.total_unrealised_gain = report.total_value - report.total_cost;
    report.total_short_term_gain = report
        .holdings
        .iter()
        .filter_map(|h| h.short_term_gain)
        .sum();
    report.total_long_term_gain = report
        .holdings
        .iter()
        .filter_map(|h| h.long_term_gain)
        .sum();
    if !report.total_value.is_zero() {
        let total = report.total_value;
        for h in &mut report.holdings {
            h.weight = (h.value / total).round_dp(4);
        }
    }
    if all_flows.iter().any(|(d, _)| *d < today) {
        all_flows.push((today, all_value));
        report.xirr =
            xirr(&all_flows).and_then(|r| Decimal::try_from(r).ok().map(|d| d.round_dp(4)));
    }
    Ok(report)
}

// ── Excel workbook ────────────────────────────────────────────────────────────

fn xlsx_err(e: rust_xlsxwriter::XlsxError) -> Error {
    Error::Unexpected(format!("Could not build the report workbook: {e}"))
}

fn num(d: Decimal) -> f64 {
    d.to_f64().unwrap_or_default()
}

fn excel_date(d: NaiveDate) -> Result<ExcelDateTime> {
    let year = u16::try_from(d.year())
        .map_err(|_| Error::Unexpected(format!("Date {d} is outside Excel's range")))?;
    // month() and day() are at most 12 and 31.
    ExcelDateTime::from_ymd(year, d.month() as u8, d.day() as u8).map_err(xlsx_err)
}

struct Formats {
    title: Format,
    header: Format,
    money: Format,
    qty: Format,
    pct: Format,
    date: Format,
    bold_money: Format,
}

impl Formats {
    fn new() -> Self {
        let money = "[$₹-4009]#,##,##0.00;-[$₹-4009]#,##,##0.00";
        Self {
            title: Format::new().set_bold().set_font_size(14),
            header: Format::new().set_bold().set_text_wrap(),
            money: Format::new().set_num_format(money),
            qty: Format::new().set_num_format("#,##0.####"),
            pct: Format::new().set_num_format("0.00%"),
            date: Format::new().set_num_format("[$-14009]d\\ mmm\\ yyyy"),
            bold_money: Format::new().set_bold().set_num_format(money),
        }
    }
}

fn headers(ws: &mut Worksheet, row: u32, names: &[(&str, f64)], f: &Formats) -> Result<()> {
    for (col, (name, width)) in names.iter().enumerate() {
        let col = col as u16;
        ws.write_string_with_format(row, col, *name, &f.header)
            .map_err(xlsx_err)?;
        ws.set_column_width(col, *width).map_err(xlsx_err)?;
    }
    ws.set_freeze_panes(row + 1, 0).map_err(xlsx_err)?;
    Ok(())
}

fn money_or_blank(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    v: Option<Decimal>,
    f: &Formats,
) -> Result<()> {
    if let Some(v) = v {
        ws.write_number_with_format(row, col, num(v), &f.money)
            .map_err(xlsx_err)?;
    }
    Ok(())
}

pub fn fy_label(fy: i32) -> String {
    format!("FY {}-{:02}", fy, (fy + 1) % 100)
}

/// File name of the report workbook.
pub fn indian_report_file_name(fy: i32) -> String {
    format!("wealthfolio-report-fy-{}-{:02}.xlsx", fy, (fy + 1) % 100)
}

fn write_summary(ws: &mut Worksheet, r: &IndianReport, f: &Formats) -> Result<()> {
    ws.set_name("Summary").map_err(xlsx_err)?;
    ws.set_column_width(0, 46).map_err(xlsx_err)?;
    ws.set_column_width(1, 20).map_err(xlsx_err)?;
    ws.write_string_with_format(
        0,
        0,
        format!("Portfolio and tax report, {}", fy_label(r.fy_start_year)),
        &f.title,
    )
    .map_err(xlsx_err)?;
    if let Some(day) = r.as_of {
        ws.write_string(1, 0, "Holdings valued on")
            .map_err(xlsx_err)?;
        ws.write_datetime_with_format(1, 1, excel_date(day)?, &f.date)
            .map_err(xlsx_err)?;
    }
    let t = &r.tax;
    let os = &t.other_sources;
    let rows: [(&str, Option<Decimal>); 19] = [
        ("Holdings", None),
        ("Cost of holdings", Some(r.total_cost)),
        ("Value of holdings", Some(r.total_value)),
        ("Unrealised gain", Some(r.total_unrealised_gain)),
        (
            "  of which short-term (for tax)",
            Some(r.total_short_term_gain),
        ),
        (
            "  of which long-term (for tax)",
            Some(r.total_long_term_gain),
        ),
        ("Capital gains of the year", None),
        ("Short-term capital gain", Some(t.stcg_total)),
        ("Long-term capital gain", Some(t.ltcg_total)),
        ("  Section 112A long-term gain", Some(t.sec_112a_ltcg_gross)),
        (
            "  Section 112A exemption used",
            Some(t.sec_112a_exemption_applied),
        ),
        ("Intraday (speculative) profit", Some(t.speculative_income)),
        (
            "Estimated tax on capital gains, with cess",
            Some(t.estimated_total_tax),
        ),
        (
            "Losses carried forward (short-term + long-term)",
            Some(t.stcl_carried_forward + t.ltcl_carried_forward),
        ),
        ("Income from other sources", None),
        ("Dividends (before TDS)", Some(os.dividends_gross)),
        ("TDS on dividends", Some(os.dividends_tds)),
        ("Interest (before TDS)", Some(os.interest_gross)),
        ("TDS on interest", Some(os.interest_tds)),
    ];
    let mut row = 3;
    for (label, value) in rows {
        match value {
            None => {
                row += 1;
                ws.write_string_with_format(row, 0, label, &f.header)
                    .map_err(xlsx_err)?;
            }
            Some(v) => {
                ws.write_string(row, 0, label).map_err(xlsx_err)?;
                ws.write_number_with_format(row, 1, num(v), &f.money)
                    .map_err(xlsx_err)?;
            }
        }
        row += 1;
    }
    if let Some(x) = r.xirr {
        ws.write_string(row, 0, "Return a year on units held (XIRR)")
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 1, num(x), &f.pct)
            .map_err(xlsx_err)?;
        row += 1;
    }
    row += 1;
    ws.write_string(
        row,
        0,
        "Estimates. Unrealised gains for tax use the cost without STT and the 31 Jan 2018 value for older shares; holdings-mode accounts have no lots, so no split or XIRR. Check with your chartered accountant before filing.",
    )
    .map_err(xlsx_err)?;
    Ok(())
}

fn write_holdings(ws: &mut Worksheet, r: &IndianReport, f: &Formats) -> Result<()> {
    ws.set_name("Holdings").map_err(xlsx_err)?;
    headers(
        ws,
        0,
        &[
            ("Account", 18.0),
            ("Holding", 34.0),
            ("Symbol", 14.0),
            ("ISIN", 14.0),
            ("Type", 11.0),
            ("Quantity", 12.0),
            ("Cost", 15.0),
            ("Value", 15.0),
            ("Unrealised gain", 15.0),
            ("Short-term gain (tax)", 15.0),
            ("Long-term gain (tax)", 15.0),
            ("XIRR", 9.0),
            ("Weight", 9.0),
        ],
        f,
    )?;
    let mut row = 1;
    for h in &r.holdings {
        ws.write_string(row, 0, &h.account_name).map_err(xlsx_err)?;
        ws.write_string(row, 1, &h.name).map_err(xlsx_err)?;
        ws.write_string(row, 2, h.symbol.as_deref().unwrap_or(""))
            .map_err(xlsx_err)?;
        ws.write_string(row, 3, h.isin.as_deref().unwrap_or(""))
            .map_err(xlsx_err)?;
        ws.write_string(row, 4, &h.kind).map_err(xlsx_err)?;
        if h.kind != "Cash" {
            ws.write_number_with_format(row, 5, num(h.quantity), &f.qty)
                .map_err(xlsx_err)?;
        }
        ws.write_number_with_format(row, 6, num(h.cost), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 7, num(h.value), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 8, num(h.unrealised_gain), &f.money)
            .map_err(xlsx_err)?;
        money_or_blank(ws, row, 9, h.short_term_gain, f)?;
        money_or_blank(ws, row, 10, h.long_term_gain, f)?;
        if let Some(x) = h.xirr {
            ws.write_number_with_format(row, 11, num(x), &f.pct)
                .map_err(xlsx_err)?;
        }
        ws.write_number_with_format(row, 12, num(h.weight), &f.pct)
            .map_err(xlsx_err)?;
        row += 1;
    }
    ws.write_string_with_format(row, 0, "Total", &f.header)
        .map_err(xlsx_err)?;
    for (col, v) in [
        (6, r.total_cost),
        (7, r.total_value),
        (8, r.total_unrealised_gain),
        (9, r.total_short_term_gain),
        (10, r.total_long_term_gain),
    ] {
        ws.write_number_with_format(row, col, num(v), &f.bold_money)
            .map_err(xlsx_err)?;
    }
    if let Some(x) = r.xirr {
        ws.write_number_with_format(row, 11, num(x), &f.pct)
            .map_err(xlsx_err)?;
    }
    Ok(())
}

fn write_gains(ws: &mut Worksheet, r: &IndianReport, f: &Formats) -> Result<()> {
    ws.set_name("Capital gains").map_err(xlsx_err)?;
    headers(
        ws,
        0,
        &[
            ("Holding", 34.0),
            ("ISIN", 14.0),
            ("Section", 10.0),
            ("Term", 11.0),
            ("Quantity", 11.0),
            ("Bought", 13.0),
            ("Sold", 13.0),
            ("Sale value", 15.0),
            ("Cost", 15.0),
            ("Cost for tax", 15.0),
            ("31 Jan 2018 value per unit", 13.0),
            ("Transfer expenses", 13.0),
            ("Gain", 15.0),
        ],
        f,
    )?;
    let mut calcs: Vec<_> = r.tax.calculations.iter().collect();
    calcs.sort_by(|a, b| (a.disposal_date, &a.asset_name).cmp(&(b.disposal_date, &b.asset_name)));
    let mut row = 1;
    for c in calcs {
        let section = match c.tax_section {
            super::IndianTaxSection::Sec111a => "111A",
            super::IndianTaxSection::Sec112a => "112A",
            super::IndianTaxSection::Sec112 => "112",
            super::IndianTaxSection::Sec50aa => "50AA",
            super::IndianTaxSection::SlabStcg => "Slab rate",
            super::IndianTaxSection::Sec10_38 => "10(38)",
        };
        let term = match c.holding_period {
            super::HoldingPeriodCategory::ShortTerm => "Short-term",
            super::HoldingPeriodCategory::LongTerm => "Long-term",
        };
        ws.write_string(row, 0, &c.asset_name).map_err(xlsx_err)?;
        ws.write_string(row, 1, c.isin.as_deref().unwrap_or(""))
            .map_err(xlsx_err)?;
        ws.write_string(row, 2, section).map_err(xlsx_err)?;
        ws.write_string(row, 3, term).map_err(xlsx_err)?;
        ws.write_number_with_format(row, 4, num(c.quantity), &f.qty)
            .map_err(xlsx_err)?;
        ws.write_datetime_with_format(row, 5, excel_date(c.acquisition_date)?, &f.date)
            .map_err(xlsx_err)?;
        ws.write_datetime_with_format(row, 6, excel_date(c.disposal_date)?, &f.date)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 7, num(c.proceeds), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 8, num(c.actual_cost), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 9, num(c.deemed_cost), &f.money)
            .map_err(xlsx_err)?;
        money_or_blank(ws, row, 10, c.fmv_per_unit_2018, f)?;
        ws.write_number_with_format(row, 11, num(c.transfer_expenses), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 12, num(c.gross_gain), &f.money)
            .map_err(xlsx_err)?;
        row += 1;
    }
    if row == 1 {
        ws.write_string(1, 0, "No sales in this financial year.")
            .map_err(xlsx_err)?;
    }
    Ok(())
}

fn write_income(ws: &mut Worksheet, r: &IndianReport, f: &Formats) -> Result<()> {
    ws.set_name("Income").map_err(xlsx_err)?;
    headers(
        ws,
        0,
        &[
            ("Holding", 34.0),
            ("ISIN", 14.0),
            ("Date", 13.0),
            ("Dividend (before TDS)", 16.0),
            ("TDS", 13.0),
        ],
        f,
    )?;
    let mut row = 1;
    for asset in &r.tax.other_sources.dividends_by_asset {
        let name = if asset.name.is_empty() {
            asset.asset_id.as_str()
        } else {
            asset.name.as_str()
        };
        let payments: Vec<_> = asset.payments.iter().collect();
        if payments.is_empty() {
            ws.write_string(row, 0, name).map_err(xlsx_err)?;
            ws.write_string(row, 1, asset.isin.as_deref().unwrap_or(""))
                .map_err(xlsx_err)?;
            ws.write_number_with_format(row, 3, num(asset.gross), &f.money)
                .map_err(xlsx_err)?;
            ws.write_number_with_format(row, 4, num(asset.tds), &f.money)
                .map_err(xlsx_err)?;
            row += 1;
        }
        for p in payments {
            ws.write_string(row, 0, name).map_err(xlsx_err)?;
            ws.write_string(row, 1, asset.isin.as_deref().unwrap_or(""))
                .map_err(xlsx_err)?;
            ws.write_datetime_with_format(row, 2, excel_date(p.date)?, &f.date)
                .map_err(xlsx_err)?;
            ws.write_number_with_format(row, 3, num(p.gross), &f.money)
                .map_err(xlsx_err)?;
            ws.write_number_with_format(row, 4, num(p.tds), &f.money)
                .map_err(xlsx_err)?;
            row += 1;
        }
    }
    let os = &r.tax.other_sources;
    row += 1;
    for (label, gross, tds) in [
        ("Total dividends", os.dividends_gross, os.dividends_tds),
        ("Total interest", os.interest_gross, os.interest_tds),
    ] {
        ws.write_string_with_format(row, 0, label, &f.header)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 3, num(gross), &f.bold_money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 4, num(tds), &f.bold_money)
            .map_err(xlsx_err)?;
        row += 1;
    }
    Ok(())
}

/// The report as an Excel workbook: Summary, Holdings, Capital gains and
/// Income sheets.
pub fn build_indian_report_workbook(report: &IndianReport) -> Result<Vec<u8>> {
    let f = Formats::new();
    let mut wb = Workbook::new();
    write_summary(wb.add_worksheet(), report, &f)?;
    write_holdings(wb.add_worksheet(), report, &f)?;
    write_gains(wb.add_worksheet(), report, &f)?;
    write_income(wb.add_worksheet(), report, &f)?;
    wb.save_to_buffer().map_err(xlsx_err)
}

#[cfg(test)]
#[path = "reports_tests.rs"]
mod tests;
