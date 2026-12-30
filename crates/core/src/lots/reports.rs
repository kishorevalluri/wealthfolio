//! Portfolio and tax report for one financial year: holdings with unrealised
//! gains and return a year (XIRR), the year's capital gains, and its
//! dividends and interest. It is downloaded as an Excel workbook, and the
//! same data is shown on a page to print or save as PDF.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_xlsxwriter::{ExcelDateTime, Format, Formula, Workbook, Worksheet};
use serde::{Deserialize, Serialize};

use super::{
    compute_indian_harvest_plan, compute_indian_tax_summary, IndianTaxYearSummary, LotRecord,
    LotRepositoryTrait,
};
use crate::accounts::{Account, AccountServiceTrait};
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
    account_service: &dyn AccountServiceTrait,
    quote_service: &dyn QuoteServiceTrait,
    accounts: &[Account],
    base_currency: &str,
    fy_start_year: i32,
    today: NaiveDate,
    earlier_losses: Option<&super::EarlierYearLosses>,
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
        account_service,
        &account_ids,
        fy_start_year,
        earlier_losses,
    )
    .await?;
    let plan = compute_indian_harvest_plan(
        lots_repo,
        asset_service,
        activity_service,
        account_service,
        quote_service,
        &account_ids,
        today,
        earlier_losses,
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
    let s112a = super::tax_export::section_label(super::IndianTaxSection::Sec112a, r.fy_start_year);
    let s112a_gain = format!("  {s112a} long-term gain");
    let s112a_used = format!("  {s112a} exemption used");
    let mut rows: Vec<(String, Option<Decimal>)> = [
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
        (s112a_gain.as_str(), Some(t.sec_112a_ltcg_gross)),
        (s112a_used.as_str(), Some(t.sec_112a_exemption_applied)),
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
    ]
    .into_iter()
    .map(|(label, value)| (label.to_string(), value))
    .collect();
    let pf = &t.provident_fund;
    if pf.has_epf || pf.has_ppf {
        let s80c = if r.fy_start_year >= super::INCOME_TAX_ACT_2025_FIRST_YEAR {
            "Section 123 (formerly 80C)"
        } else {
            "Section 80C"
        };
        rows.extend([
            (
                "EPF interest on contributions above the limit".to_string(),
                Some(pf.epf_taxable_interest),
            ),
            ("EPF and PPF".to_string(), None),
            ("PPF deposits".to_string(), Some(pf.ppf_deposits)),
            (
                "Your EPF and VPF contributions".to_string(),
                Some(pf.epf_employee_contributions),
            ),
            (
                format!("{s80c} (old regime, capped at 1.5 lakh)"),
                Some(pf.sec80c_capped),
            ),
            (
                "PPF interest, tax-free".to_string(),
                Some(pf.ppf_interest_exempt),
            ),
            (
                "EPF interest, tax-free".to_string(),
                Some(pf.epf_interest_exempt),
            ),
        ]);
    }
    let mut row = 3;
    for (label, value) in rows {
        let label = label.as_str();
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
            ("Section", 24.0),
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
        let section = super::tax_export::section_label(c.tax_section, r.fy_start_year);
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

/// The 2025 Act numbers for the sections the workings cite (section level
/// where no clause-level match is published), as on the tax page.
const WORKINGS_SECTIONS_2025: [(&str, &str); 12] = [
    ("2(42A)", "2(101)"),
    ("45", "67"),
    ("45(2A)", "67"),
    ("48", "72"),
    ("49(2)", "73"),
    ("50AA", "76"),
    ("55(2)(ac)", "90"),
    ("70", "108"),
    ("74", "111"),
    ("111A", "196"),
    ("112", "197"),
    ("112A", "198"),
];

/// "Sec 112A", or from FY 2026-27 "Sec 198 (was 112A)".
fn sec(old: &str, fy: i32) -> String {
    let renumbered = WORKINGS_SECTIONS_2025
        .iter()
        .find(|(o, _)| *o == old)
        .map(|(_, n)| *n);
    match renumbered {
        Some(n) if fy >= super::INCOME_TAX_ACT_2025_FIRST_YEAR => format!("Sec {n} (was {old})"),
        _ => format!("Sec {old}"),
    }
}

/// Whole calendar months from one date to another.
fn months_between(from: NaiveDate, to: NaiveDate) -> i64 {
    let months = (to.year() - from.year()) as i64 * 12 + to.month() as i64 - from.month() as i64;
    if to.day() < from.day() {
        months - 1
    } else {
        months
    }
}

fn gain_type(c: &super::IndianCapitalGainCalculation, fy: i32) -> String {
    use super::IndianTaxSection::*;
    let rate = c.applicable_tax_rate * Decimal::new(100, 0);
    let pct = format!("{}%", rate.normalize());
    match c.tax_section {
        Sec111a => format!(
            "Short-term, shares/equity funds, {pct}, {}",
            sec("111A", fy)
        ),
        Sec112a => format!("Long-term, shares/equity funds, {pct}, {}", sec("112A", fy)),
        Sec112 => format!("Long-term, other assets, {pct}, {}", sec("112", fy)),
        Sec50aa => format!("Short-term by rule, slab rate, {}", sec("50AA", fy)),
        Sec10_38 => "Long-term, exempt, Sec 10(38)".to_string(),
        SlabStcg => format!("Short-term, slab rate, {}", sec("2(42A)", fy)),
    }
}

fn cost_rule_text(c: &super::IndianCapitalGainCalculation, fy: i32) -> String {
    use super::IndianCostRule::*;
    let w = &c.workings;
    let merged = w
        .fmv_source_asset_name
        .as_ref()
        .map(|n| {
            format!(
                "; 31 Jan 2018 value of {n}, merged into this ({})",
                sec("49(2)", fy)
            )
        })
        .unwrap_or_default();
    let gf = sec("55(2)(ac)", fy);
    match w.cost_rule {
        Actual => format!("Price paid ({})", sec("48", fy)),
        Grandfathered => format!(
            "Bought by 31 Jan 2018: higher of price paid and 31 Jan 2018 value (capped at sale value); the 31 Jan 2018 value is used ({gf}){merged}"
        ),
        GrandfatheringActualHigher => format!(
            "Bought by 31 Jan 2018: higher of price paid and 31 Jan 2018 value (capped at sale value); price paid is higher ({gf}){merged}"
        ),
        GrandfatheringNoValue => format!(
            "Bought by 31 Jan 2018 but no 31 Jan 2018 value set, so price paid ({gf}){merged}"
        ),
        Indexed => format!(
            "Indexed: price paid × CII of sale year ÷ CII of purchase year ({}, second proviso)",
            sec("48", fy)
        ),
        NoIndexationTenPercent => {
            "Price paid; 10% without indexation was lower (Sec 112(1) proviso)".to_string()
        }
        BuybackDeemedDividend => "Buyback 1 Oct 2024–31 Mar 2026: payment taxed as dividend, sale value nil, cost is a capital loss (Sec 2(22)(f))".to_string(),
    }
}

fn matching_text(method: &str) -> String {
    match method.to_ascii_uppercase().as_str() {
        "FIFO_SAME_DAY" => "Same-day buys first, then oldest first (FIFO)".to_string(),
        "FIFO" | "" => "Oldest first (FIFO)".to_string(),
        other => format!("{other} (Indian rules expect FIFO)"),
    }
}

/// Column letter for a 0-based column below 26.
fn col_letter(col: u16) -> char {
    (b'A' + col as u8) as char
}

/// Every matched purchase behind each sale, with each step of its gain, and
/// the year's walk from gains to tax. Gain, taxable and tax cells are
/// formulas, so the sums can be checked in the sheet.
fn write_workings(ws: &mut Worksheet, r: &IndianReport, f: &Formats) -> Result<()> {
    let fy = r.fy_start_year;
    ws.set_name("Workings").map_err(xlsx_err)?;
    let wrap = Format::new().set_text_wrap();
    let cols: [(&str, f64); 20] = [
        ("Sold on", 12.0),
        ("Holding", 28.0),
        ("ISIN", 14.0),
        ("Units", 9.0),
        ("Which purchase was sold", 22.0),
        ("Bought on", 12.0),
        ("Months held", 8.0),
        ("Long-term if held more than (months)", 10.0),
        ("Type of gain", 30.0),
        ("Sale value (STT included)", 14.0),
        ("Price paid (buy brokerage in, STT out)", 14.0),
        ("STT on purchase (not part of cost)", 11.0),
        ("31 Jan 2018 value per unit", 11.0),
        ("How the cost for tax was set", 46.0),
        ("CII purchase year", 8.0),
        ("CII sale year", 8.0),
        ("Cost for tax", 14.0),
        ("", 0.0),
        ("STT on sale (not deductible)", 11.0),
        ("Gain = sale value − cost for tax − selling charges", 16.0),
    ];
    // Column 17 carries the section in its header text.
    let charges_header = format!("Selling charges, deducted ({})", sec("48", fy));
    ws.write_string_with_format(
        0,
        0,
        format!("Capital gains workings, {}", fy_label(fy)),
        &f.title,
    )
    .map_err(xlsx_err)?;
    let header_row = 2;
    for (col, (name, width)) in cols.iter().enumerate() {
        let col = col as u16;
        let name = if col == 17 {
            charges_header.as_str()
        } else {
            name
        };
        ws.write_string_with_format(header_row, col, name, &f.header)
            .map_err(xlsx_err)?;
        ws.set_column_width(col, if col == 17 { 12.0 } else { *width })
            .map_err(xlsx_err)?;
    }
    ws.set_freeze_panes(header_row + 1, 2).map_err(xlsx_err)?;

    let mut calcs: Vec<_> = r.tax.calculations.iter().collect();
    calcs.sort_by(|a, b| {
        (
            a.disposal_date,
            &a.asset_name,
            &a.workings.sale_activity_id,
            a.acquisition_date,
        )
            .cmp(&(
                b.disposal_date,
                &b.asset_name,
                &b.workings.sale_activity_id,
                b.acquisition_date,
            ))
    });
    let mut row = header_row + 1;
    for c in &calcs {
        let w = &c.workings;
        let excel_row = row + 1;
        ws.write_datetime_with_format(row, 0, excel_date(c.disposal_date)?, &f.date)
            .map_err(xlsx_err)?;
        ws.write_string(row, 1, &c.asset_name).map_err(xlsx_err)?;
        ws.write_string(row, 2, c.isin.as_deref().unwrap_or(""))
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 3, num(c.quantity), &f.qty)
            .map_err(xlsx_err)?;
        ws.write_string(
            row,
            4,
            format!(
                "{}, {}",
                matching_text(&w.cost_basis_method),
                sec("45(2A)", fy)
            ),
        )
        .map_err(xlsx_err)?;
        ws.write_datetime_with_format(row, 5, excel_date(c.acquisition_date)?, &f.date)
            .map_err(xlsx_err)?;
        ws.write_number(
            row,
            6,
            months_between(c.acquisition_date, c.disposal_date) as f64,
        )
        .map_err(xlsx_err)?;
        if c.tax_section == super::IndianTaxSection::Sec50aa {
            ws.write_string(row, 7, format!("Always short-term ({})", sec("50AA", fy)))
                .map_err(xlsx_err)?;
        } else {
            ws.write_number(row, 7, w.long_term_after_months as f64)
                .map_err(xlsx_err)?;
        }
        ws.write_string(row, 8, gain_type(c, fy))
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 9, num(c.proceeds), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 10, num(c.actual_cost), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 11, num(w.purchase_stt), &f.money)
            .map_err(xlsx_err)?;
        // The 31 Jan 2018 value only matters for units held on that day.
        let grandfathered =
            c.acquisition_date <= NaiveDate::from_ymd_opt(2018, 1, 31).expect("valid date");
        money_or_blank(
            ws,
            row,
            12,
            c.fmv_per_unit_2018.filter(|_| grandfathered),
            f,
        )?;
        ws.write_string_with_format(row, 13, cost_rule_text(c, fy), &wrap)
            .map_err(xlsx_err)?;
        if let Some(v) = w.cii_purchase {
            ws.write_number(row, 14, num(v)).map_err(xlsx_err)?;
        }
        if let Some(v) = w.cii_sale {
            ws.write_number(row, 15, num(v)).map_err(xlsx_err)?;
        }
        ws.write_number_with_format(row, 16, num(c.deemed_cost), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 17, num(c.transfer_expenses), &f.money)
            .map_err(xlsx_err)?;
        ws.write_number_with_format(row, 18, num(w.sale_stt), &f.money)
            .map_err(xlsx_err)?;
        let (sv, cost, ch) = (col_letter(9), col_letter(16), col_letter(17));
        ws.write_formula_with_format(
            row,
            19,
            Formula::new(format!(
                "={sv}{excel_row}-{cost}{excel_row}-{ch}{excel_row}"
            ))
            .set_result(num(c.gross_gain).to_string()),
            &f.money,
        )
        .map_err(xlsx_err)?;
        row += 1;
    }
    if calcs.is_empty() {
        ws.write_string(row, 0, "No sales in this financial year.")
            .map_err(xlsx_err)?;
        row += 1;
    }

    // ── How the tax adds up ──
    row += 2;
    ws.write_string_with_format(row, 0, "How the tax adds up", &f.title)
        .map_err(xlsx_err)?;
    row += 1;
    let walk_headers = [
        "Type of gain".to_string(),
        "Gains".to_string(),
        format!("Losses of this type ({})", sec("70", fy)),
        format!(
            "Loss left over, used against other gains ({})",
            sec("70", fy)
        ),
        format!("Short-term losses of other types ({})", sec("70", fy)),
        format!("Long-term losses of other types ({})", sec("70", fy)),
        format!("Earlier years' short-term losses ({})", sec("74", fy)),
        format!("Earlier years' long-term losses ({})", sec("74", fy)),
        format!("Yearly exemption ({})", sec("112A", fy)),
        "Taxable".to_string(),
        "Rate".to_string(),
        "Tax".to_string(),
    ];
    // The walk sits under the per-purchase table, so it reuses its column
    // widths; the long headers wrap.
    for (col, name) in walk_headers.iter().enumerate() {
        ws.write_string_with_format(row, col as u16, name, &f.header)
            .map_err(xlsx_err)?;
    }
    row += 1;
    let first_walk_row = row + 1;
    for w in &r.tax.tax_walk {
        let excel_row = row + 1;
        let label = match w.section {
            Some(super::IndianTaxSection::Sec111a) => {
                format!("Short-term, shares/equity funds, {}", sec("111A", fy))
            }
            Some(super::IndianTaxSection::Sec112a) => {
                format!("Long-term, shares/equity funds, {}", sec("112A", fy))
            }
            Some(super::IndianTaxSection::Sec112) => {
                format!("Long-term, other assets, {}", sec("112", fy))
            }
            _ => format!("Short-term at slab rate, {}", sec("2(42A)", fy)),
        };
        let label = if w.before_budget_2024 {
            format!("{label}, sold before 23 Jul 2024")
        } else {
            label
        };
        ws.write_string(row, 0, label).map_err(xlsx_err)?;
        for (col, v) in [
            (1, w.gains),
            (2, w.losses),
            (3, w.loss_passed_on),
            (4, w.st_loss_set_off),
            (5, w.lt_loss_set_off),
            (6, w.bf_st_loss_set_off),
            (7, w.bf_lt_loss_set_off),
            (8, w.exemption),
        ] {
            ws.write_number_with_format(row, col, num(v), &f.money)
                .map_err(xlsx_err)?;
        }
        // Taxable = gains − losses + loss passed on − set-offs − exemption.
        ws.write_formula_with_format(
            row,
            9,
            Formula::new(format!(
                "=MAX(0,B{excel_row}-C{excel_row}+D{excel_row}-E{excel_row}-F{excel_row}-G{excel_row}-H{excel_row}-I{excel_row})"
            ))
            .set_result(num(w.taxable).to_string()),
            &f.money,
        )
        .map_err(xlsx_err)?;
        if w.rate.is_zero() {
            ws.write_string(row, 10, "Slab").map_err(xlsx_err)?;
        } else {
            ws.write_number_with_format(row, 10, num(w.rate), &f.pct)
                .map_err(xlsx_err)?;
            ws.write_formula_with_format(
                row,
                11,
                Formula::new(format!("=J{excel_row}*K{excel_row}"))
                    .set_result(num(w.tax).to_string()),
                &f.money,
            )
            .map_err(xlsx_err)?;
        }
        row += 1;
    }
    if r.tax.tax_walk.is_empty() {
        ws.write_string(row, 0, "No capital gains this year.")
            .map_err(xlsx_err)?;
        row += 1;
    }
    let last_walk_row = row;
    row += 1;
    let tax_cell = format!("L{}", row + 1);
    ws.write_string(row, 0, "Tax at special rates")
        .map_err(xlsx_err)?;
    ws.write_formula_with_format(
        row,
        11,
        Formula::new(format!("=SUM(L{first_walk_row}:L{last_walk_row})"))
            .set_result(num(r.tax.estimated_stcg_tax + r.tax.estimated_ltcg_tax).to_string()),
        &f.money,
    )
    .map_err(xlsx_err)?;
    row += 1;
    let cess_cell = format!("L{}", row + 1);
    ws.write_string(row, 0, "Health and education cess, 4%")
        .map_err(xlsx_err)?;
    ws.write_formula_with_format(
        row,
        11,
        Formula::new(format!("={tax_cell}*4%"))
            .set_result(num(r.tax.health_education_cess).to_string()),
        &f.money,
    )
    .map_err(xlsx_err)?;
    row += 1;
    ws.write_string(
        row,
        0,
        "Estimated tax on capital gains, before surcharge and rebates",
    )
    .map_err(xlsx_err)?;
    ws.write_formula_with_format(
        row,
        11,
        Formula::new(format!("={tax_cell}+{cess_cell}"))
            .set_result(num(r.tax.estimated_total_tax).to_string()),
        &f.bold_money,
    )
    .map_err(xlsx_err)?;
    row += 2;
    ws.write_string(
        row,
        0,
        format!(
            "Short-term gains at slab rate are added to your income; surcharge depends on total income. Losses carried forward ({}): short-term {}, long-term {}.",
            sec("74", fy),
            r.tax.stcl_carried_forward.round_dp(2),
            r.tax.ltcl_carried_forward.round_dp(2)
        ),
    )
    .map_err(xlsx_err)?;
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
    write_workings(wb.add_worksheet(), report, &f)?;
    write_income(wb.add_worksheet(), report, &f)?;
    wb.save_to_buffer().map_err(xlsx_err)
}

#[cfg(test)]
#[path = "reports_tests.rs"]
mod tests;
