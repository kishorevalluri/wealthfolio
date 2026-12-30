//! Tax harvesting before the financial year ends (31 March).
//!
//! Two things are worth doing before 31 March:
//!
//! - **Booking long-term gains** on listed equity and equity funds up to the
//!   Section 112A exemption (₹1.25 lakh from FY 2024-25). The gain is tax-free
//!   and buying back raises the cost, which lowers tax on a later sale.
//! - **Booking losses** to set off gains already made this year (Section 70),
//!   or to carry forward for eight years (Section 74).
//!
//! Sales of demat holdings go first-in, first-out, so a suggestion walks each
//! holding's open lots oldest first and stops where the next lot would turn
//! the sale into something else (a short-term gain, or a smaller loss).
//!
//! Values are estimates at the latest price, before brokerage and other
//! charges on the sale.

use std::collections::HashMap;

use chrono::{Months, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use super::{
    calculate_grandfathered_cost_basis, classify_asset_for_indian_tax, compute_indian_tax_summary,
    determine_holding_period_category, determine_tax_section, extract_fmv_2018, financial_year_of,
    merger_lot_fmv_2018, sec_112a_exemption_for_fy, HoldingPeriodCategory,
    IndianAssetTaxClassification, IndianTaxSection, IndianTaxYearSummary, LotFmv2018, LotRecord,
    LotRepositoryTrait,
};
use crate::accounts::AccountServiceTrait;
use crate::activities::ActivityServiceTrait;
use crate::assets::{Asset, AssetServiceTrait};
use crate::errors::Result;
use crate::quotes::QuoteServiceTrait;

/// One open lot, valued at the latest price.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndianHarvestLot {
    pub lot_id: String,
    pub open_date: NaiveDate,
    /// Units held now (after splits).
    pub quantity: Decimal,
    /// Cost for tax: actual cost without STT, or the 31 Jan 2018 value where
    /// grandfathering gives more.
    pub cost: Decimal,
    pub value: Decimal,
    pub gain: Decimal,
    pub holding_period: HoldingPeriodCategory,
    pub tax_section: IndianTaxSection,
    /// The first day a sale would be long-term, for a lot that is short-term
    /// today and can become long-term.
    pub long_term_from: Option<NaiveDate>,
}

/// A sale suggestion for one holding: sell `quantity` units (oldest first).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndianHarvestSale {
    pub quantity: Decimal,
    pub value: Decimal,
    pub short_term_gain: Decimal,
    pub long_term_gain: Decimal,
}

impl IndianHarvestSale {
    pub fn gain(&self) -> Decimal {
        self.short_term_gain + self.long_term_gain
    }
}

/// One asset in one account, with its open lots oldest first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndianHarvestHolding {
    pub account_id: String,
    pub asset_id: String,
    pub name: String,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    pub classification: IndianAssetTaxClassification,
    pub price: Decimal,
    pub price_date: NaiveDate,
    pub quantity: Decimal,
    pub cost: Decimal,
    pub value: Decimal,
    pub short_term_gain: Decimal,
    pub long_term_gain: Decimal,
    /// Whether units can be sold in fractions (fund units).
    pub fractional: bool,
    /// The most long-term Section 112A gain that a sale of the oldest units
    /// books without going past the room left (see
    /// [`IndianHarvestPlan::gain_room`]) or into short-term lots.
    pub gain_sale: Option<IndianHarvestSale>,
    /// The oldest units to sell to book the largest loss.
    pub loss_sale: Option<IndianHarvestSale>,
    /// Units that turn long-term before the year ends: selling them after
    /// that day moves their gain from short-term to long-term.
    pub turning_long_term: Vec<IndianHarvestLot>,
    pub lots: Vec<IndianHarvestLot>,
}

/// The holdings worth selling before the financial year ends, and why.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndianHarvestPlan {
    /// Financial year start (2025 = FY 2025-26).
    pub fy_start_year: i32,
    pub as_of: Option<NaiveDate>,
    pub year_end: Option<NaiveDate>,
    /// Section 112A exemption for the year.
    pub exemption_limit: Decimal,
    /// Exemption already used by this year's sales.
    pub exemption_used: Decimal,
    pub exemption_left: Decimal,
    /// Losses (this year's unabsorbed and brought forward) that a new gain
    /// is set off against before the exemption.
    pub losses_available: Decimal,
    /// Long-term Section 112A gain that can still be booked tax-free:
    /// `exemption_left + losses_available`.
    pub gain_room: Decimal,
    /// Short-term gain of the year still taxable after set-off. A booked
    /// short-term loss reduces it; a long-term loss does not.
    pub taxable_short_term_gain: Decimal,
    /// Long-term gain of the year still taxable after set-off and the
    /// exemption. Any booked loss reduces it.
    pub taxable_long_term_gain: Decimal,
    /// Suggested sales that together use `gain_room`, largest first.
    pub gain_plan: Vec<IndianHarvestPlanSale>,
    /// Long-term gain booked by `gain_plan`.
    pub gain_plan_total: Decimal,
    pub holdings: Vec<IndianHarvestHolding>,
    pub warnings: Vec<String>,
}

/// One line of the combined gain-booking plan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndianHarvestPlanSale {
    pub account_id: String,
    pub asset_id: String,
    pub name: String,
    pub quantity: Decimal,
    pub value: Decimal,
    pub long_term_gain: Decimal,
}

/// Today's date in India, which decides the financial year and holding periods.
pub fn indian_today() -> NaiveDate {
    chrono::Utc::now()
        .with_timezone(&chrono_tz::Asia::Kolkata)
        .date_naive()
}

fn decimal(value: &str) -> Decimal {
    value.trim().parse().unwrap_or(Decimal::ZERO)
}

fn parse_day(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value.get(..10)?, "%Y-%m-%d").ok()
}

fn is_fractional(classification: IndianAssetTaxClassification) -> bool {
    matches!(
        classification,
        IndianAssetTaxClassification::EquityMf
            | IndianAssetTaxClassification::DebtMf
            | IndianAssetTaxClassification::NonEquityFund
    )
}

/// Units a sale can be placed for: whole shares, or fund units to three
/// decimals, rounded down.
fn tradable(quantity: Decimal, fractional: bool) -> Decimal {
    let places = if fractional { 3 } else { 0 };
    quantity.round_dp_with_strategy(places, RoundingStrategy::ToZero)
}

/// The first day a sale of a lot bought on `open_date` is long-term, if it
/// can become long-term at all after `today`.
fn long_term_from(
    open_date: NaiveDate,
    today: NaiveDate,
    classification: IndianAssetTaxClassification,
) -> Option<NaiveDate> {
    [12u32, 24, 36].into_iter().find_map(|months| {
        let day = open_date
            .checked_add_months(Months::new(months))?
            .succ_opt()?;
        (day > today
            && determine_holding_period_category(open_date, day, classification)
                == HoldingPeriodCategory::LongTerm)
            .then_some(day)
    })
}

/// Values one open lot at `price` as if sold on `today`.
pub fn value_harvest_lot(
    lot: &LotRecord,
    classification: IndianAssetTaxClassification,
    fmv_2018_per_unit: Option<Decimal>,
    price: Decimal,
    today: NaiveDate,
) -> Option<IndianHarvestLot> {
    let open_date = parse_day(&lot.open_date)?;
    let remaining = decimal(&lot.remaining_quantity);
    if remaining <= Decimal::ZERO {
        return None;
    }
    let split = Some(decimal(&lot.split_ratio))
        .filter(|r| *r > Decimal::ZERO)
        .unwrap_or(Decimal::ONE);
    let quantity = remaining * split;
    let original = decimal(&lot.original_quantity);
    // STT paid on the purchase is not part of the cost (Section 48).
    let purchase_tax = if original > Decimal::ZERO {
        decimal(&lot.tax_allocated_base) * remaining / original
    } else {
        Decimal::ZERO
    };
    let actual_cost = decimal(&lot.remaining_cost_basis_base) - purchase_tax;
    let value = quantity * price;
    let tax_section = determine_tax_section(open_date, today, classification);
    let cost = if tax_section == IndianTaxSection::Sec112a {
        calculate_grandfathered_cost_basis(
            open_date,
            actual_cost,
            fmv_2018_per_unit.map(|fmv| fmv * quantity),
            value,
        )
    } else {
        actual_cost
    };
    let holding_period = determine_holding_period_category(open_date, today, classification);
    Some(IndianHarvestLot {
        lot_id: lot.id.clone(),
        open_date,
        quantity,
        cost,
        value,
        gain: value - cost,
        holding_period,
        tax_section,
        long_term_from: (holding_period == HoldingPeriodCategory::ShortTerm)
            .then(|| long_term_from(open_date, today, classification))
            .flatten(),
    })
}

/// The first `quantity` units of `lots`, oldest first.
fn take_oldest(lots: &[IndianHarvestLot], quantity: Decimal) -> IndianHarvestSale {
    let mut sale = IndianHarvestSale::default();
    let mut left = quantity;
    for lot in lots {
        if left <= Decimal::ZERO {
            break;
        }
        let units = left.min(lot.quantity);
        add_units(&mut sale, lot, units);
        left -= units;
    }
    sale
}

fn add_units(sale: &mut IndianHarvestSale, lot: &IndianHarvestLot, units: Decimal) {
    if lot.quantity.is_zero() {
        return;
    }
    let share = units / lot.quantity;
    sale.quantity += units;
    sale.value += lot.value * share;
    match lot.holding_period {
        HoldingPeriodCategory::ShortTerm => sale.short_term_gain += lot.gain * share,
        HoldingPeriodCategory::LongTerm => sale.long_term_gain += lot.gain * share,
    }
}

/// The oldest units to sell to book long-term Section 112A gain up to
/// `room`. Stops at the first lot that isn't a long-term 112A lot, since
/// selling further would book a short-term gain. A long-term lot at a loss
/// on the way is sold too: its loss is netted against the other lots' gain
/// in the year's long-term gain, so the net is what counts against the room.
pub fn suggest_gain_sale(
    lots: &[IndianHarvestLot],
    room: Decimal,
    fractional: bool,
) -> Option<IndianHarvestSale> {
    let mut sale = IndianHarvestSale::default();
    // Compared, not subtracted: with `room` at Decimal::MAX (no limit), the
    // room left after a loss lot would overflow.
    let room_left = |sale: &IndianHarvestSale| {
        room.checked_sub(sale.long_term_gain)
            .unwrap_or(Decimal::MAX)
    };
    for lot in lots {
        if sale.long_term_gain >= room {
            break;
        }
        if lot.tax_section != IndianTaxSection::Sec112a || lot.quantity <= Decimal::ZERO {
            break;
        }
        let per_unit = lot.gain / lot.quantity;
        let left = room_left(&sale);
        let units = if per_unit <= Decimal::ZERO || lot.gain <= left {
            lot.quantity
        } else {
            tradable(left / per_unit, fractional).min(lot.quantity)
        };
        add_units(&mut sale, lot, units);
        if units < lot.quantity {
            break;
        }
    }
    // Whole lots taken can leave a fraction only a fund sale can place.
    let sale = take_oldest(lots, tradable(sale.quantity, fractional));
    (sale.quantity > Decimal::ZERO && sale.long_term_gain > Decimal::ZERO).then_some(sale)
}

/// The oldest units to sell to book the largest loss: the point, after whole
/// lots, where the running gain is lowest.
pub fn suggest_loss_sale(lots: &[IndianHarvestLot], fractional: bool) -> Option<IndianHarvestSale> {
    let mut running = IndianHarvestSale::default();
    let mut best: Option<IndianHarvestSale> = None;
    for lot in lots {
        add_units(&mut running, lot, lot.quantity);
        if running.gain() < Decimal::ZERO && best.as_ref().is_none_or(|b| running.gain() < b.gain())
        {
            best = Some(running.clone());
        }
    }
    // A fraction of a share left by a split cannot be sold on the exchange.
    let sale = take_oldest(lots, tradable(best?.quantity, fractional));
    (sale.quantity > Decimal::ZERO && sale.gain() < Decimal::ZERO).then_some(sale)
}

/// Splits the room across holdings, the largest available gain first, so the
/// exemption is used with as few sales as possible.
pub fn build_gain_plan(
    holdings: &[IndianHarvestHolding],
    room: Decimal,
) -> Vec<IndianHarvestPlanSale> {
    let mut candidates: Vec<&IndianHarvestHolding> =
        holdings.iter().filter(|h| h.gain_sale.is_some()).collect();
    candidates.sort_by(|a, b| {
        let gain = |h: &IndianHarvestHolding| {
            suggest_gain_sale(&h.lots, Decimal::MAX, h.fractional)
                .map(|s| s.long_term_gain)
                .unwrap_or_default()
        };
        gain(b).cmp(&gain(a)).then_with(|| a.name.cmp(&b.name))
    });
    let mut left = room;
    let mut plan = Vec::new();
    for holding in candidates {
        if left <= Decimal::ZERO {
            break;
        }
        let Some(sale) = suggest_gain_sale(&holding.lots, left, holding.fractional) else {
            continue;
        };
        left -= sale.long_term_gain;
        plan.push(IndianHarvestPlanSale {
            account_id: holding.account_id.clone(),
            asset_id: holding.asset_id.clone(),
            name: holding.name.clone(),
            quantity: sale.quantity,
            value: sale.value,
            long_term_gain: sale.long_term_gain,
        });
    }
    plan
}

fn asset_isin(asset: &Asset) -> Option<String> {
    asset
        .metadata
        .as_ref()
        .and_then(|m| m.get("identifiers"))
        .and_then(|v| v.get("isin"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Taxable gains of the year after set-off: short-term (111A and slab) and
/// long-term (112A after the exemption, and 112).
fn taxable_gains(summary: &IndianTaxYearSummary) -> (Decimal, Decimal) {
    let mut short = summary.stcg_slab_net.max(Decimal::ZERO);
    let mut long = Decimal::ZERO;
    for gain in &summary.special_rate_gains {
        match gain.section {
            IndianTaxSection::Sec111a => short += gain.amount,
            IndianTaxSection::Sec112a | IndianTaxSection::Sec112 => long += gain.amount,
            _ => {}
        }
    }
    (short, long)
}

/// Works out the year's harvesting plan from the open lots of `account_ids`,
/// valued at each asset's latest price. Only rupee lots are included.
#[allow(clippy::too_many_arguments)]
pub async fn compute_indian_harvest_plan(
    lots_repo: &dyn LotRepositoryTrait,
    asset_service: &dyn AssetServiceTrait,
    activity_service: &dyn ActivityServiceTrait,
    account_service: &dyn AccountServiceTrait,
    quote_service: &dyn QuoteServiceTrait,
    account_ids: &[String],
    today: NaiveDate,
    earlier_losses: Option<&super::EarlierYearLosses>,
) -> Result<IndianHarvestPlan> {
    let fy = financial_year_of(today);
    let mut plan = IndianHarvestPlan {
        fy_start_year: fy,
        as_of: Some(today),
        year_end: NaiveDate::from_ymd_opt(fy + 1, 3, 31),
        exemption_limit: sec_112a_exemption_for_fy(fy),
        ..Default::default()
    };
    if account_ids.is_empty() {
        return Ok(plan);
    }

    let summary = compute_indian_tax_summary(
        lots_repo,
        asset_service,
        activity_service,
        account_service,
        account_ids,
        fy,
        earlier_losses,
    )
    .await?;
    plan.exemption_used = summary.sec_112a_exemption_applied;
    plan.exemption_left = (plan.exemption_limit - plan.exemption_used).max(Decimal::ZERO);
    plan.losses_available = summary.stcl_carried_forward + summary.ltcl_carried_forward;
    plan.gain_room = plan.exemption_left + plan.losses_available;
    (plan.taxable_short_term_gain, plan.taxable_long_term_gain) = taxable_gains(&summary);

    let mut open_lots: Vec<LotRecord> = Vec::new();
    for account_id in account_ids {
        open_lots.extend(lots_repo.get_open_lots_for_account(account_id).await?);
    }
    // Cost is in the base currency and value in the lot's: both must be rupees.
    open_lots.retain(|lot| {
        lot.currency.eq_ignore_ascii_case("INR") && lot.base_currency.eq_ignore_ascii_case("INR")
    });
    if open_lots.is_empty() {
        return Ok(plan);
    }

    let assets = asset_service.get_assets()?;
    let assets_by_id: HashMap<&str, &Asset> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let asset_fmv: HashMap<String, Decimal> = assets
        .iter()
        .filter_map(|a| Some((a.id.clone(), extract_fmv_2018(a)?)))
        .collect();
    let lot_fmv: HashMap<String, LotFmv2018> = merger_lot_fmv_2018(
        &activity_service.get_activities()?,
        &lots_repo.get_all_lots().await?,
        &asset_fmv,
    );

    let mut asset_ids: Vec<String> = open_lots.iter().map(|l| l.asset_id.clone()).collect();
    asset_ids.sort();
    asset_ids.dedup();
    let quotes = quote_service.get_latest_quotes(&asset_ids)?;

    let mut grouped: HashMap<(String, String), Vec<LotRecord>> = HashMap::new();
    for lot in open_lots {
        grouped
            .entry((lot.account_id.clone(), lot.asset_id.clone()))
            .or_default()
            .push(lot);
    }

    let mut unpriced: Vec<String> = Vec::new();
    let mut missing_fmv: Vec<String> = Vec::new();
    let mut stale: Vec<String> = Vec::new();
    for ((account_id, asset_id), mut lots) in grouped {
        let asset = assets_by_id.get(asset_id.as_str()).copied();
        // NPS units are not sold on a market and their debits are not capital
        // gains, so there is nothing to harvest.
        if asset.is_some_and(super::tax_service::is_nps_asset) {
            continue;
        }
        let name = asset
            .and_then(|a| a.name.clone())
            .unwrap_or_else(|| asset_id.clone());
        let Some(quote) = quotes.get(&asset_id).filter(|q| q.close > Decimal::ZERO) else {
            unpriced.push(name);
            continue;
        };
        let price_date = quote.timestamp.date_naive();
        if (today - price_date).num_days() > 7 {
            stale.push(name.clone());
        }
        let classification = asset
            .map(classify_asset_for_indian_tax)
            .unwrap_or(IndianAssetTaxClassification::OtherCapitalAsset);
        let fractional = is_fractional(classification);
        lots.sort_by(|a, b| a.open_date.cmp(&b.open_date).then(a.id.cmp(&b.id)));
        let valued: Vec<IndianHarvestLot> = lots
            .iter()
            .filter_map(|lot| {
                let fmv = match lot_fmv.get(&lot.id) {
                    Some(carried) => carried.fmv_per_unit,
                    None => asset_fmv.get(&asset_id).copied(),
                };
                let valued = value_harvest_lot(lot, classification, fmv, quote.close, today)?;
                if fmv.is_none()
                    && valued.tax_section == IndianTaxSection::Sec112a
                    && Some(valued.open_date) <= NaiveDate::from_ymd_opt(2018, 1, 31)
                    && !missing_fmv.contains(&name)
                {
                    missing_fmv.push(name.clone());
                }
                Some(valued)
            })
            .collect();
        if valued.is_empty() {
            continue;
        }
        let sum = |f: fn(&IndianHarvestLot) -> Decimal| valued.iter().map(f).sum::<Decimal>();
        let short_term_gain: Decimal = valued
            .iter()
            .filter(|l| l.holding_period == HoldingPeriodCategory::ShortTerm)
            .map(|l| l.gain)
            .sum();
        let long_term_gain: Decimal = valued
            .iter()
            .filter(|l| l.holding_period == HoldingPeriodCategory::LongTerm)
            .map(|l| l.gain)
            .sum();
        let turning_long_term = valued
            .iter()
            .filter(|l| l.long_term_from.is_some_and(|d| Some(d) <= plan.year_end))
            .cloned()
            .collect();
        plan.holdings.push(IndianHarvestHolding {
            account_id,
            name,
            symbol: asset.and_then(|a| {
                a.display_code
                    .clone()
                    .or_else(|| a.instrument_symbol.clone())
            }),
            isin: asset.and_then(asset_isin),
            asset_id,
            classification,
            price: quote.close,
            price_date,
            quantity: sum(|l| l.quantity),
            cost: sum(|l| l.cost),
            value: sum(|l| l.value),
            short_term_gain,
            long_term_gain,
            fractional,
            gain_sale: suggest_gain_sale(&valued, plan.gain_room, fractional),
            loss_sale: suggest_loss_sale(&valued, fractional),
            turning_long_term,
            lots: valued,
        });
    }
    plan.holdings
        .sort_by(|a, b| a.name.cmp(&b.name).then(a.account_id.cmp(&b.account_id)));
    plan.gain_plan = build_gain_plan(&plan.holdings, plan.gain_room);
    plan.gain_plan_total = plan.gain_plan.iter().map(|s| s.long_term_gain).sum();

    unpriced.sort();
    unpriced.dedup();
    if !unpriced.is_empty() {
        plan.warnings.push(format!(
            "No price yet for {}, so they are left out. Update prices and try again.",
            unpriced.join(", ")
        ));
    }
    stale.sort();
    stale.dedup();
    if !stale.is_empty() {
        plan.warnings.push(format!(
            "The latest price of {} is more than a week old.",
            stale.join(", ")
        ));
    }
    missing_fmv.sort();
    if !missing_fmv.is_empty() {
        plan.warnings.push(format!(
            "Units bought on or before 31 Jan 2018 have no 31 Jan 2018 value for {}, so their \
             long-term gain is overstated. Set the value on the asset's page.",
            missing_fmv.join(", ")
        ));
    }
    Ok(plan)
}

#[cfg(test)]
#[path = "harvest_tests.rs"]
mod tests;
