//! Fills in missing 31 Jan 2018 values (Section 55(2)(ac) grandfathering)
//! from the price history already stored for each asset.
//!
//! The value is the highest price on 31 Jan 2018 for listed shares and
//! business trust units, and the NAV that day for fund units. When there was
//! no trade that day, the last trading day before is used, as the section
//! says. No prices are fetched: only stored quotes are read.

use std::collections::{BTreeSet, HashMap};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::{
    asset_splits, classify_asset_for_indian_tax, extract_fmv_2018, merger_lot_fmv_2018,
    splits_after, IndianAssetTaxClassification, LotRecord, LotRepositoryTrait,
};
use crate::activities::{
    Activity, ActivityServiceTrait, NewActivity, ACTIVITY_SUBTYPE_BONUS,
    ACTIVITY_SUBTYPE_SPIN_OFF_IN, ACTIVITY_SUBTYPE_SPIN_OFF_OUT, ACTIVITY_TYPE_BUY,
    ACTIVITY_TYPE_SPLIT,
};
use crate::assets::{Asset, AssetServiceTrait};
use crate::errors::Result;
use crate::quotes::{constants::DATA_SOURCE_NSE_BHAVCOPY, Quote, QuoteServiceTrait};

/// Metadata key the asset page writes the value under.
pub const FMV_2018_METADATA_KEY: &str = "fmv20180131";

/// What happened to each asset that needed a 31 Jan 2018 value.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Fmv2018FillResult {
    pub filled: Vec<Fmv2018Filled>,
    /// Assets still without a value, with the reason.
    pub skipped: Vec<Fmv2018Skipped>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Fmv2018Filled {
    pub asset_id: String,
    pub name: String,
    pub value: Decimal,
    /// The trading day the value is from.
    pub price_date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Fmv2018Skipped {
    pub asset_id: String,
    pub name: String,
    pub reason: String,
}

fn cutoff() -> NaiveDate {
    NaiveDate::from_ymd_opt(2018, 1, 31).expect("hard-coded date is valid")
}

fn grandfathered(classification: IndianAssetTaxClassification) -> bool {
    matches!(
        classification,
        IndianAssetTaxClassification::EquityListed
            | IndianAssetTaxClassification::EquityMf
            | IndianAssetTaxClassification::ReitInvIt
    )
}

/// The value to use from one stored quote: the day's high for shares and
/// trust units, the NAV (close) for funds.
pub fn fmv_from_quote(
    classification: IndianAssetTaxClassification,
    high: Decimal,
    close: Decimal,
) -> Option<Decimal> {
    let value = match classification {
        IndianAssetTaxClassification::EquityMf => close,
        _ if high > Decimal::ZERO => high,
        _ => close,
    };
    (value > Decimal::ZERO).then_some(value)
}

/// True when the asset's metadata already holds the key, whatever its
/// value. Such assets are left alone, even when the value can't be read.
fn has_fmv_key(asset: &Asset) -> bool {
    asset
        .metadata
        .as_ref()
        .and_then(|m| m.get(FMV_2018_METADATA_KEY))
        .is_some()
}

/// A corporate action after 31 Jan 2018 that providers fold into stored
/// prices (splits, bonus issues) or that changes what one share is
/// (demergers). The stored price for that day is then not the value per
/// share held at the time.
fn rescaled_after_cutoff(activity: &Activity) -> bool {
    if activity.activity_date.date_naive() <= cutoff() {
        return false;
    }
    if activity.effective_type().trim() == ACTIVITY_TYPE_SPLIT {
        return true;
    }
    let subtype = NewActivity::canonicalize_subtype(activity.subtype.as_deref());
    if matches!(
        subtype.as_deref(),
        Some(ACTIVITY_SUBTYPE_BONUS | ACTIVITY_SUBTYPE_SPIN_OFF_OUT | ACTIVITY_SUBTYPE_SPIN_OFF_IN)
    ) {
        return true;
    }
    // Bonus shares imported from statements are BUYs at no cost.
    activity.effective_type().trim() == ACTIVITY_TYPE_BUY
        && activity.unit_price.is_some_and(|p| p.is_zero())
}

/// What a run would do: values to write, and assets left without one.
#[derive(Debug, Default, PartialEq)]
pub struct Fmv2018FillPlan {
    pub fill: Vec<Fmv2018Filled>,
    pub skipped: Vec<Fmv2018Skipped>,
}

/// Assets that need a 31 Jan 2018 value and have no `fmv20180131` key.
///
/// Assets considered: those of any lot (open or closed, every account)
/// bought on or before 31 Jan 2018, since a past or a future sale of them
/// is grandfathered, plus the old assets of lots a merger carried in.
pub fn fmv_2018_candidates(
    assets: &[Asset],
    lots: &[LotRecord],
    activities: &[Activity],
) -> BTreeSet<String> {
    let by_id: HashMap<&str, &Asset> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let asset_fmv: HashMap<String, Decimal> = assets
        .iter()
        .filter_map(|a| Some((a.id.clone(), extract_fmv_2018(a)?)))
        .collect();

    let mut needed: BTreeSet<String> = lots
        .iter()
        .filter(|lot| {
            lot.open_date
                .get(..10)
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .is_some_and(|d| d <= cutoff())
        })
        .map(|lot| lot.asset_id.clone())
        .collect();
    for carried in merger_lot_fmv_2018(activities, lots, &asset_fmv).into_values() {
        if carried.fmv_per_unit.is_none() {
            needed.insert(carried.source_asset_id);
        }
    }
    needed.retain(|id| {
        by_id
            .get(id.as_str())
            .is_some_and(|a| !has_fmv_key(a) && grandfathered(classify_asset_for_indian_tax(a)))
    });
    needed
}

/// Decides, for each candidate, the value to write or why there is none.
/// `quotes` holds the last stored quote on or before 31 Jan 2018 by asset.
pub fn plan_fmv_2018_fill(
    assets: &[Asset],
    lots: &[LotRecord],
    activities: &[Activity],
    quotes: &HashMap<String, Quote>,
) -> Fmv2018FillPlan {
    let by_id: HashMap<&str, &Asset> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let needed = fmv_2018_candidates(assets, lots, activities);

    let rescaled: BTreeSet<&str> = activities
        .iter()
        .filter(|a| rescaled_after_cutoff(a))
        .filter_map(|a| a.asset_id.as_deref())
        .collect();

    let splits = asset_splits(activities);

    let mut plan = Fmv2018FillPlan::default();
    for id in needed {
        let Some(asset) = by_id.get(id.as_str()) else {
            continue;
        };
        let name = asset.name.clone().unwrap_or_else(|| id.clone());
        let skip = |reason: &str| Fmv2018Skipped {
            asset_id: id.clone(),
            name: name.clone(),
            reason: reason.to_string(),
        };
        let Some(quote) = quotes.get(&id) else {
            plan.skipped
                .push(skip("no stored price on or before 31 Jan 2018"));
            continue;
        };
        // NSE's daily price files are as traded, so their 31 Jan 2018 price
        // is the value of a share as then held, whatever happened after; it
        // is stored per unit after the asset's splits, like every value (a
        // bonus issue adds new lots and leaves the old shares' value as is,
        // and a demerger's split of value is worked out per lot). Other
        // providers fold later splits, bonuses and demergers in.
        let as_traded = quote.data_source == DATA_SOURCE_NSE_BHAVCOPY;
        if rescaled.contains(id.as_str()) && !as_traded {
            plan.skipped.push(skip(
                "split, bonus or demerger after 31 Jan 2018: enter the value per original share by hand",
            ));
            continue;
        }
        if !quote.currency.trim().eq_ignore_ascii_case("INR") {
            plan.skipped.push(skip("the stored price is not in rupees"));
            continue;
        }
        let day = quote.timestamp.date_naive();
        if (cutoff() - day).num_days() > 10 {
            plan.skipped.push(skip(
                "the nearest stored price is more than 10 days before 31 Jan 2018",
            ));
            continue;
        }
        let classification = classify_asset_for_indian_tax(asset);
        let Some(value) = fmv_from_quote(classification, quote.high, quote.close) else {
            plan.skipped.push(skip("the stored price is zero"));
            continue;
        };
        let value = if as_traded {
            (value / splits_after(&splits, &id, cutoff())).round_dp(4)
        } else {
            value
        };
        plan.fill.push(Fmv2018Filled {
            asset_id: id.clone(),
            name,
            value,
            price_date: day,
        });
    }
    plan
}

/// Sets the 31 Jan 2018 value of every asset that needs one and has none.
/// An asset that already has the key is never changed. A failed write is
/// reported as skipped and the run goes on.
pub async fn fill_missing_fmv_2018(
    lots_repo: &dyn LotRepositoryTrait,
    asset_service: &dyn AssetServiceTrait,
    activity_service: &dyn ActivityServiceTrait,
    quote_service: &dyn QuoteServiceTrait,
) -> Result<Fmv2018FillResult> {
    let assets = asset_service.get_assets()?;
    let lots = lots_repo.get_all_lots().await?;
    let activities = activity_service.get_activities()?;
    let ids: Vec<String> = fmv_2018_candidates(&assets, &lots, &activities)
        .into_iter()
        .collect();
    let quotes = quote_service.get_latest_quotes_as_of(&ids, cutoff())?;
    let plan = plan_fmv_2018_fill(&assets, &lots, &activities, &quotes);

    let mut result = Fmv2018FillResult {
        filled: Vec::new(),
        skipped: plan.skipped,
    };
    for item in plan.fill {
        // Re-read so edits made since the run started are kept, and only
        // this one key is added.
        let written = async {
            let asset = asset_service.get_asset_by_id(&item.asset_id)?;
            if has_fmv_key(&asset) {
                return Ok::<bool, crate::errors::Error>(false);
            }
            let mut metadata = match asset.metadata {
                Some(serde_json::Value::Object(map)) => map,
                None | Some(serde_json::Value::Null) => serde_json::Map::new(),
                Some(_) => return Ok(false),
            };
            metadata.insert(
                FMV_2018_METADATA_KEY.to_string(),
                serde_json::Value::String(item.value.normalize().to_string()),
            );
            asset_service
                .update_asset_metadata(&item.asset_id, serde_json::Value::Object(metadata))
                .await?;
            Ok(true)
        }
        .await;
        match written {
            Ok(true) => result.filled.push(item),
            Ok(false) => result.skipped.push(Fmv2018Skipped {
                asset_id: item.asset_id,
                name: item.name,
                reason: "the asset's details changed during the run; not overwritten".into(),
            }),
            Err(err) => result.skipped.push(Fmv2018Skipped {
                asset_id: item.asset_id,
                name: item.name,
                reason: format!("could not save: {err}"),
            }),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use rust_decimal_macros::dec;

    fn asset(id: &str, metadata: serde_json::Value) -> Asset {
        let mut meta = serde_json::json!({ "taxClassification": "equity_listed" });
        if let (Some(base), Some(extra)) = (meta.as_object_mut(), metadata.as_object()) {
            base.extend(extra.clone());
        }
        Asset {
            id: id.to_string(),
            name: Some(id.to_uppercase()),
            metadata: Some(meta),
            ..Default::default()
        }
    }

    fn lot(asset_id: &str, open_date: &str) -> LotRecord {
        serde_json::from_value(serde_json::json!({
            "id": format!("{asset_id}-{open_date}"), "accountId": "acc", "assetId": asset_id,
            "openDate": open_date, "openActivityId": null, "originalQuantity": "10",
            "remainingQuantity": "10", "costPerUnit": "100", "originalCostBasis": "1000",
            "remainingCostBasis": "1000", "originalCostBasisBase": "1000",
            "remainingCostBasisBase": "1000", "feeAllocated": "0", "feeAllocatedBase": "0",
            "taxAllocated": "0", "taxAllocatedBase": "0", "currency": "INR",
            "baseCurrency": "INR", "fxRateToBase": "1", "fxRateToAccount": null,
            "accountCurrency": null, "costBasisMethod": "FIFO", "splitRatio": "1",
            "isClosed": false, "closeDate": null, "closeActivityId": null,
            "createdAt": "", "updatedAt": ""
        }))
        .expect("test lot")
    }

    fn activity(asset_id: &str, kind: &str, subtype: Option<&str>, date: &str) -> Activity {
        let mut a: Activity = serde_json::from_value(serde_json::json!({
            "id": format!("{asset_id}-{kind}-{date}"), "accountId": "acc",
            "assetId": asset_id, "activityType": kind, "status": "POSTED",
            "activityDate": format!("{date}T00:00:00Z"), "currency": "INR",
            "isUserModified": false, "needsReview": false,
            "createdAt": "2025-01-01T00:00:00Z", "updatedAt": "2025-01-01T00:00:00Z",
        }))
        .expect("test activity");
        a.subtype = subtype.map(str::to_string);
        a
    }

    fn quote(asset_id: &str, day: u32, high: Decimal, currency: &str) -> (String, Quote) {
        (
            asset_id.to_string(),
            Quote {
                asset_id: asset_id.to_string(),
                timestamp: Utc.with_ymd_and_hms(2018, 1, day, 0, 0, 0).unwrap(),
                high,
                close: high - dec!(10),
                currency: currency.to_string(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn plans_only_assets_held_on_31_jan_2018_without_the_key() {
        let assets = vec![
            asset("old", serde_json::json!({})),
            asset("new", serde_json::json!({})),
            // Present but unreadable: still left alone.
            asset("blank", serde_json::json!({ "fmv20180131": "" })),
            asset("set", serde_json::json!({ "fmv20180131": "500" })),
        ];
        let lots = vec![
            lot("old", "2017-06-01"),
            lot("new", "2019-06-01"),
            lot("blank", "2017-06-01"),
            lot("set", "2017-06-01"),
        ];
        let quotes: HashMap<_, _> = [
            quote("old", 31, dec!(120), "INR"),
            quote("new", 31, dec!(120), "INR"),
            quote("blank", 31, dec!(120), "INR"),
        ]
        .into();
        let plan = plan_fmv_2018_fill(&assets, &lots, &[], &quotes);
        assert_eq!(plan.fill.len(), 1);
        assert_eq!(plan.fill[0].asset_id, "old");
        assert_eq!(plan.fill[0].value, dec!(120));
        assert!(plan.skipped.is_empty());
    }

    #[test]
    fn skips_rescaled_stale_foreign_and_unpriced_assets() {
        let ids = [
            "split",
            "bonus",
            "zero_buy",
            "demerged",
            "stale",
            "usd",
            "none",
            "early_split",
        ];
        let assets: Vec<_> = ids
            .iter()
            .map(|id| asset(id, serde_json::json!({})))
            .collect();
        let lots: Vec<_> = ids.iter().map(|id| lot(id, "2017-06-01")).collect();
        let activities = vec![
            activity("split", "SPLIT", None, "2019-01-01"),
            activity("bonus", "BUY", Some("BONUS"), "2020-01-01"),
            activity("zero_buy", "BUY", None, "2020-01-01"),
            activity("demerged", "ADJUSTMENT", Some("SPIN_OFF_OUT"), "2021-01-01"),
            // A split before the cutoff is already in the price that day.
            activity("early_split", "SPLIT", None, "2017-01-01"),
        ];
        let mut activities = activities;
        if let Some(buy) = activities.get_mut(2) {
            buy.unit_price = Some(Decimal::ZERO);
        }
        let quotes: HashMap<_, _> = [
            quote("split", 31, dec!(120), "INR"),
            quote("bonus", 31, dec!(120), "INR"),
            quote("zero_buy", 31, dec!(120), "INR"),
            quote("demerged", 31, dec!(120), "INR"),
            quote("stale", 5, dec!(120), "INR"),
            quote("usd", 31, dec!(120), "USD"),
            quote("early_split", 30, dec!(120), "INR"),
        ]
        .into();
        let plan = plan_fmv_2018_fill(&assets, &lots, &activities, &quotes);
        let filled: Vec<_> = plan.fill.iter().map(|f| f.asset_id.as_str()).collect();
        assert_eq!(filled, vec!["early_split"]);
        let skipped: HashMap<_, _> = plan
            .skipped
            .iter()
            .map(|s| (s.asset_id.as_str(), s.reason.as_str()))
            .collect();
        for id in ["split", "bonus", "zero_buy", "demerged"] {
            assert!(skipped[id].starts_with("split, bonus or demerger"), "{id}");
        }
        assert!(skipped["stale"].contains("10 days"));
        assert!(skipped["usd"].contains("rupees"));
        assert!(skipped["none"].starts_with("no stored price"));
    }

    // NSE's daily price files are as traded: a share's 31 Jan 2018 price
    // there is the value of a share as then held, even after a later split,
    // bonus or demerger.
    #[test]
    fn as_traded_nse_prices_fill_rescaled_assets() {
        let assets = vec![
            asset("split", serde_json::json!({})),
            asset("demerged", serde_json::json!({})),
        ];
        let lots = vec![lot("split", "2017-06-01"), lot("demerged", "2017-06-01")];
        let mut split = activity("split", "SPLIT", None, "2019-01-01");
        split.quantity = Some(dec!(2));
        let activities = vec![
            split,
            activity("demerged", "ADJUSTMENT", Some("SPIN_OFF_OUT"), "2021-01-01"),
        ];
        let nse = |id: &str| {
            let (key, mut q) = quote(id, 31, dec!(120), "INR");
            q.data_source = DATA_SOURCE_NSE_BHAVCOPY.to_string();
            (key, q)
        };
        let quotes: HashMap<_, _> = [nse("split"), nse("demerged")].into();
        let plan = plan_fmv_2018_fill(&assets, &lots, &activities, &quotes);
        let filled: Vec<_> = plan
            .fill
            .iter()
            .map(|f| (f.asset_id.as_str(), f.value))
            .collect();
        // The value is per unit after the asset's splits: 120 a share as
        // traded is 60 a share after the 2 for 1 split. A demerger's split
        // of value is worked out per lot, so the parent keeps its whole value.
        assert_eq!(filled, vec![("demerged", dec!(120)), ("split", dec!(60))]);
        assert!(plan.skipped.is_empty());
    }

    #[test]
    fn shares_use_the_days_high_and_funds_the_nav() {
        assert_eq!(
            fmv_from_quote(
                IndianAssetTaxClassification::EquityListed,
                dec!(105),
                dec!(100)
            ),
            Some(dec!(105))
        );
        assert_eq!(
            fmv_from_quote(IndianAssetTaxClassification::EquityMf, dec!(105), dec!(100)),
            Some(dec!(100))
        );
        // A provider with no high: the close.
        assert_eq!(
            fmv_from_quote(IndianAssetTaxClassification::ReitInvIt, dec!(0), dec!(100)),
            Some(dec!(100))
        );
        assert_eq!(
            fmv_from_quote(IndianAssetTaxClassification::EquityMf, dec!(0), dec!(0)),
            None
        );
    }
}
