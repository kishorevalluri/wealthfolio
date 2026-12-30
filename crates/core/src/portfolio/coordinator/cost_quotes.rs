//! Prices for the days before a security's first quote.
//!
//! Shares held between allotment (or a demerger) and listing, and funds older
//! than the price feed's history, have no quote for those days, so the days
//! have no value. Until the first quote the holding is worth what was paid for
//! it, so its cost per unit is saved as a quote of its own source. Those
//! quotes are worked out afresh on every market sync: an edited or deleted
//! buy changes or removes them, and a real quote for the day replaces them.
//!
//! Units received at no cost are priced at nil only when they came from a
//! demerger that moved none of the parent's cost: a mutual fund's segregated
//! portfolio (side pocket), which the fund carves out after writing the bond
//! down to nil, so the units are worth nothing until the fund publishes a NAV.
//! The mark is per asset: once such a demerger brought an asset in, any
//! holding of it without a cost is priced at nil. Other assets held without a
//! cost are left unpriced, for the user to see.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{NaiveDate, TimeZone, Utc};
use log::warn;
use rust_decimal::Decimal;

use crate::activities::{
    is_conversion_row, spin_off_cost_share, Activity, ActivityRepositoryTrait,
    ConversionPairResolution,
};
use crate::assets::{Asset, AssetRepositoryTrait};
use crate::errors::Result;
use crate::portfolio::snapshot::{Position, SnapshotServiceTrait};
use crate::quotes::{Quote, QuoteServiceTrait, DATA_SOURCE_COST};

/// One account's position in an asset from each keyframe on; `None` once it
/// is no longer held.
type History<'a> = BTreeMap<&'a str, BTreeMap<NaiveDate, Option<Position>>>;

/// What has to change for one asset.
#[derive(Debug)]
pub(super) struct CostQuoteChange {
    /// Accounts to revalue; empty when no account holds the asset any more.
    pub accounts: BTreeSet<String>,
    pub upserts: Vec<Quote>,
    /// Ids of quotes that no longer hold.
    pub deletes: Vec<String>,
}

fn cost_quote(asset_id: &str, date: NaiveDate, price: Decimal, currency: &str) -> Option<Quote> {
    let timestamp = Utc.from_utc_datetime(&date.and_hms_opt(12, 0, 0)?);
    Some(Quote {
        id: format!("{asset_id}_{}_{DATA_SOURCE_COST}", date.format("%Y-%m-%d")),
        asset_id: asset_id.to_string(),
        timestamp,
        open: price,
        high: price,
        low: price,
        close: price,
        adjclose: price,
        volume: Decimal::ZERO,
        currency: currency.to_string(),
        data_source: DATA_SOURCE_COST.to_string(),
        created_at: Utc::now(),
        notes: Some(if price.is_zero() {
            "Received at nil value (segregated portfolio), worth nothing until the first market price"
                .to_string()
        } else {
            "Purchase cost, used before the first market price".to_string()
        }),
    })
}

/// The cost quotes an asset should have: one on each day a holding of it
/// changes before `first_quote`. None at all when the cost per unit can't
/// stand for every holder: accounts that paid differently, a position without
/// a cost, an option multiplier, a short, or a cost in another currency than
/// the asset is quoted in. Days before a split are left out, since a quote of
/// that time would be read through the split. With `nil_cost` (units carved
/// out at nil, see the module notes) a holding without a cost is priced at
/// nil.
fn wanted_quotes(
    asset_id: &str,
    history: &History<'_>,
    first_quote: NaiveDate,
    last_split: Option<NaiveDate>,
    quote_ccy: &str,
    nil_cost: bool,
) -> Vec<Quote> {
    let days: BTreeSet<NaiveDate> = history
        .values()
        .flat_map(|h| h.keys().copied())
        .filter(|day| *day < first_quote)
        .collect();
    let mut wanted = Vec::new();
    for day in days {
        let mut quantity = Decimal::ZERO;
        let mut cost = Decimal::ZERO;
        let mut units: Vec<Decimal> = Vec::new();
        for account in history.values() {
            let Some((_, Some(position))) = account.range(..=day).next_back() else {
                continue;
            };
            if position.quantity.is_zero() {
                continue;
            }
            if position.is_alternative
                || position.contract_multiplier != Decimal::ONE
                || position.quantity < Decimal::ZERO
                || position.total_cost_basis < Decimal::ZERO
                || (position.total_cost_basis.is_zero() && !nil_cost)
                || position.currency != quote_ccy
            {
                return Vec::new();
            }
            let Some(unit) = position.total_cost_basis.checked_div(position.quantity) else {
                return Vec::new();
            };
            units.push(unit);
            quantity += position.quantity;
            cost += position.total_cost_basis;
        }
        let (Some(low), Some(high)) = (units.iter().min(), units.iter().max()) else {
            continue;
        };
        if *high - *low > *low * Decimal::new(1, 2) {
            return Vec::new();
        }
        if last_split.is_some_and(|split| split > day) {
            continue;
        }
        wanted.extend(
            cost.checked_div(quantity)
                .and_then(|price| cost_quote(asset_id, day, price.round_dp(6), quote_ccy)),
        );
    }
    wanted
}

/// The difference between the cost quotes stored and those wanted.
fn difference(existing: &[Quote], wanted: Vec<Quote>) -> (Vec<Quote>, Vec<String>) {
    let stored: HashMap<&str, &Quote> = existing.iter().map(|q| (q.id.as_str(), q)).collect();
    let kept: BTreeSet<String> = wanted.iter().map(|q| q.id.clone()).collect();
    let upserts = wanted
        .into_iter()
        .filter(|q| {
            stored
                .get(q.id.as_str())
                .is_none_or(|old| old.close != q.close || old.currency != q.currency)
        })
        .collect();
    let deletes = existing
        .iter()
        .filter(|q| !kept.contains(&q.id))
        .map(|q| q.id.clone())
        .collect();
    (upserts, deletes)
}

/// Compares what is stored with what today's holdings call for. An account
/// whose history can't be read is skipped, and then nothing is deleted, since
/// its holdings might be what a stored quote stands for.
pub(super) fn plan_cost_quotes(
    snapshots: &dyn SnapshotServiceTrait,
    quotes: &dyn QuoteServiceTrait,
    assets: &dyn AssetRepositoryTrait,
    activities: &dyn ActivityRepositoryTrait,
    account_ids: &[String],
    timezone: chrono_tz::Tz,
) -> Result<Vec<CostQuoteChange>> {
    let mut histories: BTreeMap<String, History<'_>> = BTreeMap::new();
    let mut unread = false;
    for account_id in account_ids {
        let timeline = match snapshots.get_holdings_timeline(account_id, None, None) {
            Ok(timeline) => timeline,
            Err(error) => {
                warn!("Failed to read holdings of {account_id} for cost quotes: {error}");
                unread = true;
                continue;
            }
        };
        let mut held: BTreeSet<String> = BTreeSet::new();
        for snapshot in timeline.keyframes() {
            let date = snapshot.snapshot_date;
            let now: BTreeSet<String> = snapshot.positions.keys().cloned().collect();
            for gone in held.difference(&now) {
                if let Some(history) = histories.get_mut(gone) {
                    history
                        .entry(account_id.as_str())
                        .or_default()
                        .insert(date, None);
                }
            }
            for (asset_id, position) in &snapshot.positions {
                histories
                    .entry(asset_id.clone())
                    .or_default()
                    .entry(account_id.as_str())
                    .or_default()
                    .insert(date, Some(position.clone()));
            }
            held = now;
        }
    }

    let mut stored: BTreeMap<String, Vec<Quote>> = BTreeMap::new();
    for quote in quotes.get_quotes_by_source(DATA_SOURCE_COST)? {
        stored
            .entry(quote.asset_id.clone())
            .or_default()
            .push(quote);
    }

    let asset_ids: Vec<String> = histories.keys().cloned().collect();
    let bounds = quotes.get_quote_bounds_for_assets(&asset_ids)?;
    let mut candidates: BTreeSet<String> = stored.keys().cloned().collect();
    candidates.extend(histories.iter().filter_map(|(asset_id, history)| {
        let (first, _) = bounds.get(asset_id)?;
        history
            .values()
            .filter_map(|h| h.keys().next())
            .any(|day| day < first)
            .then(|| asset_id.clone())
    }));
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let candidate_ids: Vec<String> = candidates.iter().cloned().collect();
    let assets_by_id: HashMap<String, Asset> = assets
        .list_by_asset_ids(&candidate_ids)?
        .into_iter()
        .map(|a| (a.id.clone(), a))
        .collect();
    let mut splits: HashMap<String, NaiveDate> = HashMap::new();
    for split in activities.get_split_activities_by_asset_ids(&candidate_ids)? {
        if let Some(asset_id) = split.asset_id {
            let day = split.activity_date.date_naive();
            let last = splits.entry(asset_id).or_insert(day);
            *last = (*last).max(day);
        }
    }

    let nil_cost = nil_cost_assets(activities, account_ids, &candidates, &histories, timezone)?;

    let mut changes = Vec::new();
    for asset_id in candidates {
        // The first quote that is not one of ours. An asset with none is left
        // unpriced: that is a price feed problem the user should see.
        let first_quote = quotes
            .get_historical_quotes(&asset_id)?
            .iter()
            .filter(|q| q.data_source != DATA_SOURCE_COST)
            .map(|q| q.timestamp.date_naive())
            .min();
        let history = histories.get(&asset_id);
        let wanted = match (history, first_quote, assets_by_id.get(&asset_id)) {
            (Some(history), Some(first), Some(asset)) => wanted_quotes(
                &asset_id,
                history,
                first,
                splits.get(&asset_id).copied(),
                &asset.quote_ccy,
                nil_cost.contains(&asset_id),
            ),
            _ => Vec::new(),
        };
        let existing = stored.get(&asset_id).map(Vec::as_slice).unwrap_or_default();
        let (upserts, mut deletes) = difference(existing, wanted);
        if unread {
            deletes.clear();
        }
        if upserts.is_empty() && deletes.is_empty() {
            continue;
        }
        changes.push(CostQuoteChange {
            accounts: history
                .map(|h| h.keys().map(|a| a.to_string()).collect())
                .unwrap_or_default(),
            upserts,
            deletes,
        });
    }
    Ok(changes)
}

/// The candidates held without a cost that arrived through a demerger moving
/// none of the parent's cost (a nil-valued segregated portfolio). Activities
/// are read only when some candidate is held at no cost.
fn nil_cost_assets(
    activities: &dyn ActivityRepositoryTrait,
    account_ids: &[String],
    candidates: &BTreeSet<String>,
    histories: &BTreeMap<String, History<'_>>,
    timezone: chrono_tz::Tz,
) -> Result<BTreeSet<String>> {
    let costless = |asset_id: &&String| {
        histories.get(*asset_id).is_some_and(|history| {
            history
                .values()
                .flat_map(|h| h.values())
                .flatten()
                .any(|p| p.quantity > Decimal::ZERO && p.total_cost_basis.is_zero())
        })
    };
    let wanted: BTreeSet<&String> = candidates.iter().filter(costless).collect();
    if wanted.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows: Vec<_> = activities
        .get_activities_by_account_ids(account_ids)?
        .into_iter()
        .filter(|a| a.is_posted() && is_conversion_row(a))
        .collect();
    Ok(nil_spin_off_assets(&rows, timezone)
        .into_iter()
        .filter(|asset_id| wanted.contains(asset_id))
        .collect())
}

/// Assets that arrived through a spin-off whose parent row moved no cost.
fn nil_spin_off_assets(rows: &[Activity], timezone: chrono_tz::Tz) -> BTreeSet<String> {
    ConversionPairResolution::from_activities(rows, timezone)
        .pairs()
        .iter()
        .filter(|pair| spin_off_cost_share(&pair.leaving).is_some_and(|share| share.is_zero()))
        .filter_map(|pair| pair.arriving.asset_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, m, d).expect("valid date")
    }

    fn position(quantity: Decimal, cost: Decimal) -> Option<Position> {
        Some(Position {
            asset_id: "SHARE-X".to_string(),
            quantity,
            total_cost_basis: cost,
            currency: "INR".to_string(),
            contract_multiplier: Decimal::ONE,
            ..Position::default()
        })
    }

    fn wanted(history: &History<'_>) -> Vec<(NaiveDate, Decimal)> {
        wanted_quotes("SHARE-X", history, day(3, 1), None, "INR", false)
            .into_iter()
            .map(|q| (q.timestamp.date_naive(), q.close))
            .collect()
    }

    #[test]
    fn a_holding_before_the_first_quote_is_priced_at_its_cost_of_the_day() {
        let history = History::from([(
            "a",
            BTreeMap::from([
                (day(1, 1), position(dec!(10), dec!(1005))),
                (day(2, 1), position(dec!(20), dec!(2205))),
                (day(4, 1), position(dec!(30), dec!(9000))),
            ]),
        )]);
        assert_eq!(
            wanted(&history),
            [(day(1, 1), dec!(100.5)), (day(2, 1), dec!(110.25))]
        );
    }

    #[test]
    fn accounts_that_paid_differently_get_no_cost_quote() {
        let mut history = History::from([
            (
                "a",
                BTreeMap::from([(day(1, 1), position(dec!(10), dec!(1000)))]),
            ),
            (
                "b",
                BTreeMap::from([(day(1, 1), position(dec!(5), dec!(750)))]),
            ),
        ]);
        assert!(wanted(&history).is_empty());
        history.insert(
            "b",
            BTreeMap::from([(day(1, 1), position(dec!(5), dec!(500)))]),
        );
        assert_eq!(wanted(&history), [(day(1, 1), dec!(100))]);
    }

    #[test]
    fn no_cost_no_quote_and_none_before_a_split() {
        let history = History::from([(
            "a",
            BTreeMap::from([(day(1, 1), position(dec!(10), Decimal::ZERO))]),
        )]);
        assert!(wanted(&history).is_empty());
        let history = History::from([(
            "a",
            BTreeMap::from([(day(1, 1), position(dec!(10), dec!(1000)))]),
        )]);
        let split = wanted_quotes(
            "SHARE-X",
            &history,
            day(3, 1),
            Some(day(2, 1)),
            "INR",
            false,
        );
        assert!(split.is_empty());
    }

    #[test]
    fn units_carved_out_at_nil_are_priced_at_nil() {
        let history = History::from([(
            "a",
            BTreeMap::from([(day(1, 1), position(dec!(40), Decimal::ZERO))]),
        )]);
        assert!(wanted(&history).is_empty());
        let nil = wanted_quotes("SHARE-X", &history, day(3, 1), None, "INR", true);
        assert_eq!(nil.len(), 1);
        assert_eq!(nil[0].close, Decimal::ZERO);
        // A holder who did pay something makes the nil price wrong for them.
        let mixed = History::from([
            (
                "a",
                BTreeMap::from([(day(1, 1), position(dec!(40), Decimal::ZERO))]),
            ),
            (
                "b",
                BTreeMap::from([(day(1, 1), position(dec!(5), dec!(50)))]),
            ),
        ]);
        assert!(wanted_quotes("SHARE-X", &mixed, day(3, 1), None, "INR", true).is_empty());
    }

    fn spin_off_row(
        id: &str,
        group: &str,
        subtype: &str,
        asset: &str,
        price: Option<Decimal>,
    ) -> Activity {
        let at = Utc.with_ymd_and_hms(2025, 1, 10, 10, 0, 0).unwrap();
        Activity {
            id: id.into(),
            account_id: "a".into(),
            asset_id: Some(asset.into()),
            activity_type: crate::activities::ACTIVITY_TYPE_ADJUSTMENT.into(),
            activity_type_override: None,
            source_type: None,
            subtype: Some(subtype.into()),
            status: crate::activities::ActivityStatus::Posted,
            activity_date: at,
            settlement_date: None,
            quantity: Some(dec!(40)),
            unit_price: price,
            amount: None,
            fee: None,
            tax: None,
            currency: "INR".into(),
            fx_rate: None,
            notes: None,
            metadata: None,
            source_system: None,
            source_record_id: None,
            source_group_id: Some(group.into()),
            idempotency_key: None,
            import_run_id: None,
            is_user_modified: false,
            needs_review: false,
            created_at: at,
            updated_at: at,
        }
    }

    #[test]
    fn only_a_spin_off_moving_no_cost_marks_its_new_units_nil() {
        let rows = vec![
            spin_off_row("o1", "g1", "SPIN_OFF_OUT", "FUND-MAIN", Some(Decimal::ZERO)),
            spin_off_row("i1", "g1", "SPIN_OFF_IN", "FUND-SEG", None),
            spin_off_row("o2", "g2", "SPIN_OFF_OUT", "SHARE-P", Some(dec!(0.2))),
            spin_off_row("i2", "g2", "SPIN_OFF_IN", "SHARE-C", None),
        ];
        assert_eq!(
            nil_spin_off_assets(&rows, chrono_tz::Asia::Kolkata),
            BTreeSet::from(["FUND-SEG".to_string()])
        );
    }

    #[test]
    fn an_edited_buy_replaces_its_quote_and_a_deleted_one_removes_it() {
        let old = cost_quote("SHARE-X", day(1, 1), dec!(10000), "INR").expect("quote");
        let new = cost_quote("SHARE-X", day(1, 1), dec!(100), "INR").expect("quote");
        let (upserts, deletes) = difference(std::slice::from_ref(&old), vec![new.clone()]);
        assert_eq!(upserts.len(), 1);
        assert!(deletes.is_empty());
        let (upserts, deletes) = difference(std::slice::from_ref(&new), vec![new.clone()]);
        assert!(upserts.is_empty() && deletes.is_empty());
        let (_, deletes) = difference(std::slice::from_ref(&old), Vec::new());
        assert_eq!(deletes, [old.id]);
    }
}
