//! Prices for the days before a security's first quote.
//!
//! Shares held between allotment (or a demerger) and listing, and funds older
//! than the price feed's history, have no quote for those days, so the days
//! have no value. Until the first quote the holding is worth what was paid for
//! it: its cost per unit is saved as a quote on the day the holding starts.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;

use crate::errors::Result;
use crate::portfolio::snapshot::{Position, SnapshotServiceTrait};
use crate::quotes::{Quote, QuoteServiceTrait, DATA_SOURCE_BROKER};

/// The cost quote a holding needs on `date`, if the asset's first quote comes
/// later. An asset with no quote at all is left alone: that is a price feed
/// problem the user should see.
fn cost_quote(
    date: NaiveDate,
    position: &Position,
    first_quote: Option<NaiveDate>,
) -> Option<Quote> {
    if first_quote? <= date
        || position.is_alternative
        || position.contract_multiplier != Decimal::ONE
        || position.quantity <= Decimal::ZERO
        || position.total_cost_basis <= Decimal::ZERO
    {
        return None;
    }
    let price = position
        .total_cost_basis
        .checked_div(position.quantity)?
        .round_dp(6);
    let timestamp = Utc.from_utc_datetime(&date.and_hms_opt(12, 0, 0)?);
    Some(Quote {
        id: format!(
            "{}_{}_{DATA_SOURCE_BROKER}",
            position.asset_id,
            date.format("%Y-%m-%d")
        ),
        asset_id: position.asset_id.clone(),
        timestamp,
        open: price,
        high: price,
        low: price,
        close: price,
        adjclose: price,
        volume: Decimal::ZERO,
        currency: position.currency.clone(),
        data_source: DATA_SOURCE_BROKER.to_string(),
        created_at: Utc::now(),
        notes: Some("Purchase cost, used before the first market price".to_string()),
    })
}

/// Saves the missing cost quotes and returns the accounts holding an asset
/// that got one, whose history has to be revalued.
pub(super) async fn fill_cost_quotes(
    snapshots: &dyn SnapshotServiceTrait,
    quotes: &dyn QuoteServiceTrait,
    account_ids: &[String],
) -> Result<BTreeSet<String>> {
    // Every (date, account, position) where a holding keyframe starts.
    let mut held: Vec<(NaiveDate, &String, Position)> = Vec::new();
    for account_id in account_ids {
        let timeline = snapshots.get_holdings_timeline(account_id, None, None)?;
        for snapshot in timeline.keyframes() {
            held.extend(
                snapshot
                    .positions
                    .values()
                    .map(|p| (snapshot.snapshot_date, account_id, p.clone())),
            );
        }
    }
    if held.is_empty() {
        return Ok(BTreeSet::new());
    }
    let asset_ids: Vec<String> = held
        .iter()
        .map(|(_, _, p)| p.asset_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let bounds: HashMap<String, (NaiveDate, NaiveDate)> =
        quotes.get_quote_bounds_for_assets(&asset_ids)?;

    // Earliest first, one quote per asset and day.
    held.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    let mut needed: BTreeMap<(String, NaiveDate), Quote> = BTreeMap::new();
    let mut accounts = BTreeSet::new();
    for (date, account_id, position) in &held {
        let first = bounds.get(&position.asset_id).map(|(first, _)| *first);
        if let Some(quote) = cost_quote(*date, position, first) {
            accounts.insert((*account_id).clone());
            needed
                .entry((position.asset_id.clone(), *date))
                .or_insert(quote);
        }
    }
    if !needed.is_empty() {
        quotes
            .bulk_upsert_quotes(needed.into_values().collect())
            .await?;
    }
    Ok(accounts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, m, d).expect("valid date")
    }

    fn position(quantity: Decimal, cost: Decimal) -> Position {
        Position {
            asset_id: "SHARE-X".to_string(),
            quantity,
            total_cost_basis: cost,
            currency: "INR".to_string(),
            contract_multiplier: Decimal::ONE,
            ..Position::default()
        }
    }

    #[test]
    fn a_holding_before_the_first_quote_is_priced_at_cost() {
        let quote = cost_quote(day(1, 1), &position(dec!(10), dec!(1005)), Some(day(1, 8)))
            .expect("needs a quote");
        assert_eq!(quote.close, dec!(100.5));
        assert_eq!(quote.timestamp.date_naive(), day(1, 1));
        assert_eq!(quote.data_source, DATA_SOURCE_BROKER);
    }

    #[test]
    fn nothing_is_added_once_priced_or_without_a_cost_or_any_quote() {
        let held = position(dec!(10), dec!(1000));
        assert!(cost_quote(day(1, 8), &held, Some(day(1, 8))).is_none());
        assert!(cost_quote(day(1, 1), &held, None).is_none());
        let free = position(dec!(10), Decimal::ZERO);
        assert!(cost_quote(day(1, 1), &free, Some(day(1, 8))).is_none());
    }
}
