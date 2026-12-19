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
    classify_asset_for_indian_tax, extract_fmv_2018, merger_lot_fmv_2018,
    IndianAssetTaxClassification, LotRepositoryTrait,
};
use crate::activities::{ActivityServiceTrait, ACTIVITY_TYPE_SPLIT};
use crate::assets::AssetServiceTrait;
use crate::errors::Result;
use crate::quotes::QuoteServiceTrait;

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

/// Sets the 31 Jan 2018 value of every asset that needs one and has none:
/// assets of lots bought on or before that day, and the old assets of lots
/// a merger carried in. Values already set are never changed.
pub async fn fill_missing_fmv_2018(
    lots_repo: &dyn LotRepositoryTrait,
    asset_service: &dyn AssetServiceTrait,
    activity_service: &dyn ActivityServiceTrait,
    quote_service: &dyn QuoteServiceTrait,
) -> Result<Fmv2018FillResult> {
    let assets = asset_service.get_assets()?;
    let by_id: HashMap<&str, _> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let asset_fmv: HashMap<String, Decimal> = assets
        .iter()
        .filter_map(|a| Some((a.id.clone(), extract_fmv_2018(a)?)))
        .collect();

    let lots = lots_repo.get_all_lots().await?;
    let activities = activity_service.get_activities()?;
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
    for carried in merger_lot_fmv_2018(&activities, &lots, &asset_fmv).into_values() {
        if carried.fmv_per_unit.is_none() {
            needed.insert(carried.source_asset_id);
        }
    }
    needed.retain(|id| {
        !asset_fmv.contains_key(id)
            && by_id
                .get(id.as_str())
                .is_some_and(|a| grandfathered(classify_asset_for_indian_tax(a)))
    });

    let split_after: BTreeSet<&str> = activities
        .iter()
        .filter(|a| {
            a.effective_type().trim() == ACTIVITY_TYPE_SPLIT
                && a.activity_date.date_naive() > cutoff()
        })
        .filter_map(|a| a.asset_id.as_deref())
        .collect();

    let ids: Vec<String> = needed.iter().cloned().collect();
    let quotes = quote_service.get_latest_quotes_as_of(&ids, cutoff())?;
    let mut result = Fmv2018FillResult::default();
    for id in ids {
        let Some(asset) = by_id.get(id.as_str()) else {
            continue;
        };
        let name = asset.name.clone().unwrap_or_else(|| id.clone());
        let skip = |reason: &str| Fmv2018Skipped {
            asset_id: id.clone(),
            name: name.clone(),
            reason: reason.to_string(),
        };
        if split_after.contains(id.as_str()) {
            // Stored prices are split-adjusted; the value per unit held then
            // is not, so this needs a person to check.
            result.skipped.push(skip(
                "split after 31 Jan 2018: enter the value per original share by hand",
            ));
            continue;
        }
        let classification = classify_asset_for_indian_tax(asset);
        let Some(quote) = quotes.get(&id) else {
            result
                .skipped
                .push(skip("no stored price on or before 31 Jan 2018"));
            continue;
        };
        let day = quote.timestamp.date_naive();
        if (cutoff() - day).num_days() > 10 {
            result.skipped.push(skip(
                "the nearest stored price is more than 10 days before 31 Jan 2018",
            ));
            continue;
        }
        let Some(value) = fmv_from_quote(classification, quote.high, quote.close) else {
            result.skipped.push(skip("the stored price is zero"));
            continue;
        };
        let mut metadata = asset
            .metadata
            .clone()
            .filter(|m| m.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Some(map) = metadata.as_object_mut() {
            map.insert(
                FMV_2018_METADATA_KEY.to_string(),
                serde_json::Value::String(value.normalize().to_string()),
            );
        }
        asset_service.update_asset_metadata(&id, metadata).await?;
        result.filled.push(Fmv2018Filled {
            asset_id: id.clone(),
            name,
            value,
            price_date: day,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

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
