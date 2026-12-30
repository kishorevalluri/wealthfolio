use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::Value;

use super::{
    calculate_indian_capital_gains, summarize_other_sources, IndianAssetTaxClassification,
    IndianDisposalCharges, IndianLossCarriedForward, IndianLossesBroughtForward,
    IndianTaxAssetInfo, IndianTaxYearSummary, LotDisposal, LotFmv2018, LotRecord,
    LotRepositoryTrait,
};
use crate::accounts::{account_types, Account, AccountServiceTrait, TrackingMode};
use crate::activities::{
    is_conversion_row, spin_off_cost_share, Activity, ActivityServiceTrait,
    ConversionPairResolution, ACTIVITY_SUBTYPE_BUYBACK, ACTIVITY_SUBTYPE_POSITION_OPEN,
    ACTIVITY_TYPE_SELL, ACTIVITY_TYPE_SPLIT, ACTIVITY_TYPE_TRANSFER_IN, ACTIVITY_TYPE_TRANSFER_OUT,
};
use crate::assets::{Asset, AssetServiceTrait, InstrumentType};
use crate::errors::{Result, ValidationError};

/// The tax type set explicitly in the asset's metadata (`taxClassification`),
/// if any.
pub fn explicit_tax_classification(asset: &Asset) -> Option<IndianAssetTaxClassification> {
    let metadata = asset.metadata.as_ref()?;
    let s = metadata
        .get("taxClassification")
        .or_else(|| metadata.get("assetTaxClassification"))?
        .as_str()?;
    match s.to_lowercase().as_str() {
        "equity_listed" | "equitylisted" => Some(IndianAssetTaxClassification::EquityListed),
        "equity_mf" | "equitymf" => Some(IndianAssetTaxClassification::EquityMf),
        "reit_invit" | "reitinvit" => Some(IndianAssetTaxClassification::ReitInvIt),
        "debt_mf" | "debtmf" | "debt_mf_post_2023" | "debtmfpost2023" => {
            Some(IndianAssetTaxClassification::DebtMf)
        }
        "non_equity_etf" | "nonequityetf" => Some(IndianAssetTaxClassification::NonEquityEtf),
        "non_equity_fund" | "nonequityfund" => Some(IndianAssetTaxClassification::NonEquityFund),
        "unlisted_debenture_post_2024" | "unlisteddebenturepost2024" => {
            Some(IndianAssetTaxClassification::UnlistedDebenturePost2024)
        }
        "other_capital_asset" | "othercapitalasset" => {
            Some(IndianAssetTaxClassification::OtherCapitalAsset)
        }
        "gold_sgb" | "goldsgb" => Some(IndianAssetTaxClassification::GoldSgb),
        _ => None,
    }
}

/// Classifies an asset for Indian capital gains taxation based on its instrument type,
/// exchange MIC, and explicit metadata overrides.
pub fn classify_asset_for_indian_tax(asset: &Asset) -> IndianAssetTaxClassification {
    // 1. Explicit tax type in metadata wins
    if let Some(c) = explicit_tax_classification(asset) {
        return c;
    }
    // NPS units are not mutual fund units, whatever "pension fund" suggests.
    if is_nps_asset(asset) {
        return IndianAssetTaxClassification::OtherCapitalAsset;
    }

    // 2. Derive classification from instrument identity & metadata
    match asset.instrument_type {
        Some(InstrumentType::Equity) => {
            let name_lower = asset.name.as_deref().unwrap_or("").to_lowercase();
            let symbol_lower = asset
                .instrument_symbol
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            let mic = asset.instrument_exchange_mic.as_deref().unwrap_or("");

            if name_lower.contains("sovereign gold bond") || has_word(&name_lower, "sgb") {
                IndianAssetTaxClassification::GoldSgb
            } else if name_lower.contains("reit")
                || name_lower.contains("invit")
                || symbol_lower.contains("reit")
                || symbol_lower.contains("invit")
            {
                IndianAssetTaxClassification::ReitInvIt
            } else if mic == "AMFI"
                || mic == "MF"
                // A fund's ISIN starts INF. Yahoo lists Indian mutual funds by
                // Morningstar id on BSE with short names ("Mirae Asset Large &
                // Midcap Dir Gr") that never say "fund".
                || asset_isin(asset).is_some_and(|isin| isin.starts_with("INF"))
                || name_lower.contains("fund")
                || name_lower.contains("mutual")
                || name_lower.contains("etf")
                || name_lower.contains("bees")
            {
                // An exchange listing that isn't Yahoo's Morningstar fund id
                // (0P...) is an ETF, whatever its name says.
                let exchange_listed =
                    matches!(mic, "XNSE" | "XBOM") && !symbol_lower.starts_with("0p");
                guess_fund_classification(&name_lower, exchange_listed)
            } else {
                IndianAssetTaxClassification::EquityListed
            }
        }
        Some(InstrumentType::Metal) => IndianAssetTaxClassification::GoldSgb,
        Some(InstrumentType::Bond) => IndianAssetTaxClassification::OtherCapitalAsset,
        _ => IndianAssetTaxClassification::OtherCapitalAsset,
    }
}

/// An NPS scheme as the statement imports name it ("HDFC PENSION FUND
/// SCHEME C - TIER I", "SBI PENSION FUND SCHEME - CENTRAL GOVT"). Units
/// debited from NPS are switches, charges or withdrawals, which the NPS rules
/// tax (or exempt) outside capital gains, so these assets stay out of the
/// capital gains report.
pub fn is_nps_asset(asset: &Asset) -> bool {
    let name = asset
        .name
        .as_deref()
        .or(asset.instrument_symbol.as_deref())
        .unwrap_or("");
    // A mutual fund (an INF ISIN) is never an NPS scheme, whatever its name.
    let fund_isin = asset_isin(asset).is_some_and(|isin| isin.starts_with("INF"));
    !fund_isin && is_nps_scheme_name(name)
}

/// Whether a security name is an NPS scheme's, as the statement imports
/// write it (see `nps_scheme_name` in the CDSL parser), or as a statement
/// spells it when the reader can't normalise it ("...PENSIONFUND MANAGEMENT
/// LIMITEDSCHEME C - TIER I POP").
pub fn is_nps_scheme_name(name: &str) -> bool {
    let letters: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_uppercase();
    let Some(at) = letters.find("PENSIONFUND") else {
        return false;
    };
    let rest = &letters[at..];
    rest.contains("SCHEME")
        && (rest.contains("TIER") || rest.ends_with("GOVT") || rest.ends_with("CORPORATECG"))
}

/// The ISIN stored on an asset, upper-cased.
fn asset_isin(asset: &Asset) -> Option<String> {
    asset
        .metadata
        .as_ref()?
        .get("identifiers")?
        .get("isin")?
        .as_str()
        .map(|isin| isin.trim().to_uppercase())
        .filter(|isin| !isin.is_empty())
}

/// Words in a fund's name that mark it as a debt fund. "dbt" is Yahoo's
/// short name for debt ("Bandhan Bkg & PSU Dbt Dir Gr").
const DEBT_FUND_WORDS: [&str; 15] = [
    "dbt",
    "liquid",
    "1d rate",
    "overnight",
    "money market",
    "bharat bond",
    "gilt",
    "g-sec",
    "gsec",
    "sdl",
    "debt",
    "bond",
    "short term",
    "short duration",
    "ultra short",
];

/// Words in a fund's name that mark it as a gold, silver or international fund.
const NON_EQUITY_FUND_WORDS: [&str; 14] = [
    "gold",
    "silver",
    "nasdaq",
    "s&p",
    "hang seng",
    "msci",
    "nyse",
    "fang",
    "international",
    "overseas",
    "feeder",
    "u.s.",
    "japan",
    "taiwan",
];

fn has_word(name: &str, word: &str) -> bool {
    name.match_indices(word).any(|(at, _)| {
        let before = name[..at].chars().next_back();
        let after = name[at + word.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric()) && !after.is_some_and(|c| c.is_alphanumeric())
    })
}

/// A fund's tax type guessed from its name (lower case): debt, gold or
/// international (listed when an ETF), else equity. Only a guess, so the tax
/// summary asks for it to be checked.
fn guess_fund_classification(name: &str, exchange_listed: bool) -> IndianAssetTaxClassification {
    let listed = exchange_listed
        || has_word(name, "etf")
        || name.contains("bees")
        || name.contains("exchange traded");
    // "nasdaq" also inside run-together short names ("InvcEQQQNASDAQ100").
    if name.contains("nasdaq") || NON_EQUITY_FUND_WORDS.iter().any(|w| has_word(name, w)) {
        if listed {
            IndianAssetTaxClassification::NonEquityEtf
        } else {
            IndianAssetTaxClassification::NonEquityFund
        }
    } else if DEBT_FUND_WORDS.iter().any(|w| has_word(name, w)) {
        IndianAssetTaxClassification::DebtMf
    } else {
        IndianAssetTaxClassification::EquityMf
    }
}

/// Extracts grandfathering Fair Market Value (FMV) as of January 31, 2018 from asset metadata.
pub fn extract_fmv_2018(asset: &Asset) -> Option<Decimal> {
    let metadata = asset.metadata.as_ref()?;
    let fmv_val = metadata
        .get("fmv20180131")
        .or_else(|| metadata.get("fmv_2018_01_31"))
        .or_else(|| metadata.get("fmv2018"));

    match fmv_val {
        Some(Value::Number(n)) => n.to_string().parse::<Decimal>().ok(),
        Some(Value::String(s)) => Decimal::from_str(s).ok(),
        _ => None,
    }
}

/// Each asset's splits, by Indian day: the ratio of new units to old. A split
/// recorded in several accounts counts once.
pub fn asset_splits(activities: &[Activity]) -> HashMap<String, BTreeMap<NaiveDate, Decimal>> {
    let timezone = chrono_tz::Asia::Kolkata;
    let mut splits: HashMap<String, BTreeMap<NaiveDate, Decimal>> = HashMap::new();
    for split in activities
        .iter()
        .filter(|a| a.is_posted() && a.effective_type().trim() == ACTIVITY_TYPE_SPLIT)
    {
        let (Some(asset_id), Some(ratio)) = (
            split.asset_id.as_deref(),
            split
                .amount
                .map(|r| r.abs())
                .filter(|r| !r.is_zero())
                .or_else(|| split.quantity.map(|r| r.abs()))
                .filter(|r| !r.is_zero()),
        ) else {
            continue;
        };
        let day = split.activity_date.with_timezone(&timezone).date_naive();
        splits
            .entry(asset_id.to_string())
            .or_default()
            .insert(day, ratio);
    }
    splits
}

/// The product of an asset's split ratios after `day`: how many of today's
/// units one unit held at the end of `day` has become.
pub fn splits_after(
    splits: &HashMap<String, BTreeMap<NaiveDate, Decimal>>,
    asset_id: &str,
    day: NaiveDate,
) -> Decimal {
    splits
        .get(asset_id)
        .map(|by_day| {
            by_day
                .range((std::ops::Bound::Excluded(day), std::ops::Bound::Unbounded))
                .map(|(_, ratio)| *ratio)
                .product()
        })
        .unwrap_or(Decimal::ONE)
}

/// The 31 Jan 2018 value of each lot that a conversion dated after that day
/// (a fund scheme merger, an amalgamation, an ISIN change) carried into
/// another asset, keyed by lot id.
///
/// The lot's cost is the cost of the old units (Sections 49(2) and 49(2AD)),
/// and for old units held on 31 Jan 2018 Section 55(2)(ac) takes that cost
/// from the old asset's value that day. A conversion on or before 31 Jan
/// 2018 is left out: the new asset existed then, and its own value applies.
///
/// Every value here, like an asset's own `fmv20180131`, is per unit as the
/// asset's units stand after all of its splits (a 2 for 1 split halves it),
/// so it multiplies the units sold. Per unit of the new asset it is the old
/// value times the old units each new unit stands for: the conversion's
/// leaving units (grown by the old asset's later splits) over its arriving
/// units (grown by the new asset's later splits).
///
/// A demerger (Sections 49(2C) and 49(2D)) moves a share of the cost to the
/// new company's shares and the parent keeps the rest, so the parent's value
/// is split the same way: the new shares carry the share, the parent's kept
/// lots (reopened under the leaving row) the rest.
///
/// The value follows the lot, not the asset it left:
/// - a chain of conversions (an ISIN change, then a merger, or two demergers)
///   goes back to the asset that held the units on 31 Jan 2018. The old lot
///   is the one the conversion's leaving row closed with the same purchase
///   date (else any the leaving account held in the old asset with that
///   date); when that lot was itself carried in, its value is used.
/// - a carried lot moved to another account (TRANSFER_IN) keeps its value,
///   found the same way in the transfer's source account.
///
/// Only posted activities count. Pass every account's activities and lots, so
/// a conversion or transfer in an account outside the summary is still seen.
/// Days are Indian (Asia/Kolkata): the 31 Jan 2018 cutoff is an Indian date.
pub fn merger_lot_fmv_2018(
    activities: &[Activity],
    lots: &[LotRecord],
    asset_fmv_2018: &HashMap<String, Decimal>,
) -> HashMap<String, LotFmv2018> {
    let timezone = chrono_tz::Asia::Kolkata;
    let local_day =
        |activity: &Activity| activity.activity_date.with_timezone(&timezone).date_naive();
    let Some(cutoff) = NaiveDate::from_ymd_opt(2018, 1, 31) else {
        return HashMap::new();
    };
    let posted: Vec<Activity> = activities
        .iter()
        .filter(|a| a.is_posted())
        .cloned()
        .collect();
    let resolution = ConversionPairResolution::from_activities(&posted, timezone);
    let splits = asset_splits(&posted);

    // Arriving activity id -> where its units came from and how many old
    // units each new unit stands for.
    let mut conversions: HashMap<String, CarriedFrom> = HashMap::new();
    for pair in resolution.pairs() {
        let (leaving, arriving) = (&pair.leaving, &pair.arriving);
        let cost_share = spin_off_cost_share(leaving);
        let day = local_day(arriving);
        let (Some(from_asset), Some(out_qty), Some(in_qty)) = (
            leaving.asset_id.as_deref(),
            leaving.quantity.map(|q| q.abs()),
            arriving.quantity.map(|q| q.abs()),
        ) else {
            continue;
        };
        if day <= cutoff || out_qty.is_zero() || in_qty.is_zero() {
            continue;
        }
        let to_asset = arriving.asset_id.as_deref().unwrap_or_default();
        // Old units grow by the old asset's later splits, new units by the
        // new asset's, so both are counted in today's units.
        let out_now = out_qty * splits_after(&splits, from_asset, day);
        let in_now = in_qty * splits_after(&splits, to_asset, day);
        match cost_share {
            // A demerger (Sections 49(2C) and 49(2D)): the new company's
            // shares take `share` of the cost and the parent keeps the rest,
            // so the parent's 31 Jan 2018 value is split the same way
            // between them (Section 55(2)(ac) on the cost apportioned).
            // The parent's kept lots are reopened by the leaving row.
            Some(share) => {
                conversions.insert(
                    arriving.id.clone(),
                    CarriedFrom {
                        account_id: Some(leaving.account_id.clone()),
                        asset_id: from_asset.to_string(),
                        leaving_id: Some(leaving.id.clone()),
                        ratio: Some((out_now * share, in_now)),
                        demerger_share: Some(share),
                        demerger_received: Some(true),
                    },
                );
                conversions.insert(
                    leaving.id.clone(),
                    CarriedFrom {
                        account_id: Some(leaving.account_id.clone()),
                        asset_id: from_asset.to_string(),
                        leaving_id: Some(leaving.id.clone()),
                        ratio: Some((Decimal::ONE - share, Decimal::ONE)),
                        demerger_share: Some(Decimal::ONE - share),
                        demerger_received: Some(false),
                    },
                );
            }
            None => {
                conversions.insert(
                    arriving.id.clone(),
                    CarriedFrom {
                        account_id: Some(leaving.account_id.clone()),
                        asset_id: from_asset.to_string(),
                        leaving_id: Some(leaving.id.clone()),
                        ratio: Some((out_now, in_now)),
                        demerger_share: None,
                        demerger_received: None,
                    },
                );
            }
        }
    }
    // Moves into an account: the source account when the pair is known.
    for arriving in posted
        .iter()
        .filter(|a| a.effective_type().trim() == ACTIVITY_TYPE_TRANSFER_IN)
    {
        let (Some(asset_id), false) = (arriving.asset_id.as_deref(), arriving.quantity.is_none())
        else {
            continue;
        };
        let leaving = arriving.source_group_id.as_deref().and_then(|group| {
            posted.iter().find(|a| {
                a.source_group_id.as_deref() == Some(group)
                    && a.effective_type().trim() == ACTIVITY_TYPE_TRANSFER_OUT
                    && a.asset_id.as_deref() == Some(asset_id)
            })
        });
        conversions.insert(
            arriving.id.clone(),
            CarriedFrom {
                account_id: leaving.map(|a| a.account_id.clone()),
                asset_id: asset_id.to_string(),
                leaving_id: leaving.map(|a| a.id.clone()),
                ratio: None,
                demerger_share: None,
                demerger_received: None,
            },
        );
    }

    let open_day =
        |lot: &LotRecord| NaiveDate::parse_from_str(lot.open_date.get(..10)?, "%Y-%m-%d").ok();
    let resolver = CarriedResolver {
        conversions: &conversions,
        lots,
        asset_fmv_2018,
        cutoff,
        open_day: &open_day,
    };
    let mut memo: HashMap<&str, Option<LotFmv2018>> = HashMap::new();
    lots.iter()
        .filter_map(|lot| {
            let carried = resolver.resolve(lot, &mut memo, 0)?;
            Some((lot.id.clone(), carried))
        })
        .collect()
}

/// Where the units of a lot opened by a conversion or a move came from.
struct CarriedFrom {
    /// The account that gave up the units; `None` when a move's source is
    /// not known (any other account is searched).
    account_id: Option<String>,
    asset_id: String,
    /// The row that took the units out of the old lots, when known.
    leaving_id: Option<String>,
    /// Old units per new unit for a conversion, as numerator and denominator
    /// (dividing last keeps ₹160 x 100 / 300 x 300 at ₹16,000); `None` for a
    /// move (1 to 1, and the asset's own value is no fallback: the units did
    /// not change).
    ratio: Option<(Decimal, Decimal)>,
    /// A demerger's share of the cost and value the lot carries.
    demerger_share: Option<Decimal>,
    /// For a demerger: whether the lot is the new company's shares (else
    /// the parent's kept ones).
    demerger_received: Option<bool>,
}

struct CarriedResolver<'a, F: Fn(&LotRecord) -> Option<NaiveDate>> {
    conversions: &'a HashMap<String, CarriedFrom>,
    lots: &'a [LotRecord],
    asset_fmv_2018: &'a HashMap<String, Decimal>,
    cutoff: NaiveDate,
    open_day: &'a F,
}

impl<'a, F: Fn(&LotRecord) -> Option<NaiveDate>> CarriedResolver<'a, F> {
    /// The carried 31 Jan 2018 value of `lot`, or `None` when its asset's own
    /// value applies.
    fn resolve(
        &self,
        lot: &'a LotRecord,
        memo: &mut HashMap<&'a str, Option<LotFmv2018>>,
        depth: usize,
    ) -> Option<LotFmv2018> {
        if let Some(known) = memo.get(lot.id.as_str()) {
            return known.clone();
        }
        // Each step goes to an earlier lot; the bound only guards bad data.
        if depth > 32 {
            return None;
        }
        memo.insert(lot.id.as_str(), None);
        let result = self.compute(lot, memo, depth);
        memo.insert(lot.id.as_str(), result.clone());
        result
    }

    fn compute(
        &self,
        lot: &'a LotRecord,
        memo: &mut HashMap<&'a str, Option<LotFmv2018>>,
        depth: usize,
    ) -> Option<LotFmv2018> {
        let from = self.conversions.get(lot.open_activity_id.as_deref()?)?;
        let day = (self.open_day)(lot);
        // The lots the units left: same purchase date, in the old asset.
        // A lot reopened by the same row (a demerger's parent keeps its lots
        // under the leaving row) is a sibling, not where the units came from.
        let matching = |other: &&LotRecord| {
            other.id != lot.id
                && other.open_activity_id != lot.open_activity_id
                && other.asset_id == from.asset_id
                && match &from.account_id {
                    Some(account) => &other.account_id == account,
                    None => other.account_id != lot.account_id,
                }
                && (self.open_day)(other) == day
        };
        // Best are the lots the leaving row closed: after a demerger the
        // parent's old lot (closed) and its kept lot (reopened) share the
        // purchase date, and only one of them gave up these units.
        let closed_by_leaving: Vec<&'a LotRecord> = match &from.leaving_id {
            Some(leaving) => self
                .lots
                .iter()
                .filter(matching)
                .filter(|other| other.close_activity_id.as_deref() == Some(leaving.as_str()))
                .collect(),
            None => Vec::new(),
        };
        let mut sources: Box<dyn Iterator<Item = &'a LotRecord> + '_> =
            if closed_by_leaving.is_empty() {
                Box::new(self.lots.iter().filter(matching))
            } else {
                Box::new(closed_by_leaving.into_iter())
            };
        let carried: Vec<Option<LotFmv2018>> = match day {
            Some(day) if day <= self.cutoff => sources
                .by_ref()
                .map(|other| self.resolve(other, memo, depth + 1))
                .collect(),
            _ => Vec::new(),
        };
        // Only when every matching old lot agrees: a mix leaves it unknown.
        let inherited = match carried.split_first() {
            Some((first @ Some(_), rest)) if rest.iter().all(|c| c == first) => first.clone(),
            _ => None,
        };
        // Shares of two demergers in a row multiply.
        let share = |prev: Option<Decimal>| match (prev, from.demerger_share) {
            (Some(a), Some(b)) => Some(a * b),
            (a, b) => a.or(b),
        };
        match (inherited, from.ratio) {
            (Some(prev), Some(ratio)) => Some(LotFmv2018 {
                fmv_per_unit: prev.fmv_per_unit.map(|fmv| fmv * ratio.0 / ratio.1),
                demerger_share: share(prev.demerger_share),
                demerger_received: from.demerger_received.unwrap_or(prev.demerger_received),
                source_asset_id: prev.source_asset_id,
            }),
            (Some(prev), None) => Some(prev),
            (None, Some(ratio)) => Some(LotFmv2018 {
                fmv_per_unit: self
                    .asset_fmv_2018
                    .get(&from.asset_id)
                    .map(|fmv| *fmv * ratio.0 / ratio.1),
                source_asset_id: from.asset_id.clone(),
                demerger_share: share(None),
                demerger_received: from.demerger_received.unwrap_or(false),
            }),
            (None, None) => None,
        }
    }
}

/// Computes Indian Tax Summary for the specified accounts and financial year.
///
fn decimal(text: &str) -> Decimal {
    Decimal::from_str(text.trim()).unwrap_or(Decimal::ZERO)
}

/// The share of `amount` that belongs to `part` of `whole` units (at most all of it).
fn share(amount: Decimal, part: Decimal, whole: Decimal) -> Decimal {
    if whole.is_zero() {
        return Decimal::ZERO;
    }
    amount.abs() * (part.abs() / whole.abs()).min(Decimal::ONE)
}

/// Fee and tax of the sell trade, and tax of the buy trade, for the units one
/// disposal sold, in base currency.
fn disposal_charges(
    d: &LotDisposal,
    lot: Option<&LotRecord>,
    sell: Option<&Activity>,
) -> IndianDisposalCharges {
    let qty = decimal(&d.quantity);
    let fx = Some(decimal(&d.fx_rate_to_base))
        .filter(|r| !r.is_zero())
        .unwrap_or(Decimal::ONE);
    let (sale_fee, sale_tax) = match sell {
        Some(trade) => {
            let traded = trade.quantity.unwrap_or_default();
            (
                share(trade.fee.unwrap_or_default(), qty, traded) * fx,
                share(trade.tax.unwrap_or_default(), qty, traded) * fx,
            )
        }
        None => (Decimal::ZERO, Decimal::ZERO),
    };
    let purchase_tax = lot
        .map(|lot| {
            share(
                decimal(&lot.tax_allocated_base),
                qty,
                decimal(&lot.original_quantity),
            )
        })
        .unwrap_or_default();
    let buyback = sell.is_some_and(|trade| {
        trade
            .subtype
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(ACTIVITY_SUBTYPE_BUYBACK))
    });
    IndianDisposalCharges {
        sale_fee,
        sale_tax,
        purchase_tax,
        buyback,
    }
}

/// Whether the activity that relieved a lot was a transfer of it rather than
/// a sale. A transfer out to another account, and the leaving row of a
/// conversion (an amalgamation or an ISIN change), carry the lot on at its
/// cost and purchase date: no transfer under Section 47, so nothing to report.
/// Their relief rows have proceeds equal to cost, and would otherwise show as
/// sales at nil gain in the report and the ClearTax file.
pub fn is_lot_carried_on(activity: &Activity) -> bool {
    activity.effective_type().trim() == ACTIVITY_TYPE_TRANSFER_OUT || is_conversion_row(activity)
}

use super::earlier_losses::{EarlierYearLosses, LOSS_CARRY_YEARS};

/// Capital loss of one financial year not yet set off.
struct LossYear {
    year: i32,
    stcl: Decimal,
    ltcl: Decimal,
    /// Typed in from the user's return rather than worked out here.
    from_return: bool,
}

/// The year of the chain (which runs over the eight years before
/// `fy_start_year` and that year) whose losses brought forward are the ones
/// typed in from the return: the year after the return, or the chain's first
/// year when the return is older.
fn return_losses_seed_year(earlier: &EarlierYearLosses, fy_start_year: i32) -> i32 {
    (earlier.return_fy_start_year + 1).max(fy_start_year - LOSS_CARRY_YEARS)
}

/// The losses typed in from a return, as the chain's losses for the year
/// after it.
fn losses_from_return(earlier: &EarlierYearLosses) -> Vec<LossYear> {
    earlier
        .losses
        .iter()
        .filter(|l| !l.short_term.is_zero() || !l.long_term.is_zero())
        .map(|l| LossYear {
            year: l.loss_fy_start_year,
            stcl: l.short_term.max(Decimal::ZERO),
            ltcl: l.long_term.max(Decimal::ZERO),
            from_return: true,
        })
        .collect()
}

/// Takes the brought-forward losses `summary` set off from the oldest years
/// first, then adds `year`'s own unabsorbed loss.
fn carry_losses_forward(losses: &mut Vec<LossYear>, summary: &IndianTaxYearSummary, year: i32) {
    let mut st_used = summary.stcl_brought_forward_set_off;
    let mut lt_used = summary.ltcl_brought_forward_set_off;
    for loss in losses.iter_mut() {
        let st = st_used.min(loss.stcl);
        loss.stcl -= st;
        st_used -= st;
        let lt = lt_used.min(loss.ltcl);
        loss.ltcl -= lt;
        lt_used -= lt;
    }
    let st_left_before: Decimal = losses.iter().map(|l| l.stcl).sum();
    let lt_left_before: Decimal = losses.iter().map(|l| l.ltcl).sum();
    let stcl = (summary.stcl_carried_forward - st_left_before).max(Decimal::ZERO);
    let ltcl = (summary.ltcl_carried_forward - lt_left_before).max(Decimal::ZERO);
    losses.retain(|l| !l.stcl.is_zero() || !l.ltcl.is_zero());
    if !stcl.is_zero() || !ltcl.is_zero() {
        losses.push(LossYear {
            year,
            stcl,
            ltcl,
            from_return: false,
        });
    }
}

/// The EPF and PPF accounts whose rows the Rule 9D limit and the 80C sums
/// read. The limit is the person's, so an archived EPF account (an old
/// employer's, say) still counts: archived EPF and PPF accounts are added
/// when the scope is every active account, since a portfolio can't hold an
/// archived account and so can't say whose it is.
fn provident_fund_scope(
    account_service: &dyn AccountServiceTrait,
    activity_service: &dyn ActivityServiceTrait,
    scope_accounts: &[Account],
    activities: &[Activity],
) -> Result<(Vec<Account>, Vec<Activity>)> {
    let is_pf = |a: &Account| crate::provident_fund::provident_fund_kind(&a.account_type).is_some();
    let all_accounts = account_service.get_all_accounts()?;
    let scope_ids: HashSet<&str> = scope_accounts.iter().map(|a| a.id.as_str()).collect();
    let covers_all_active = all_accounts
        .iter()
        .filter(|a| !a.is_archived)
        .all(|a| scope_ids.contains(a.id.as_str()));
    let archived_pf: Vec<Account> = if covers_all_active {
        all_accounts
            .into_iter()
            .filter(|a| a.is_archived && is_pf(a) && !scope_ids.contains(a.id.as_str()))
            .collect()
    } else {
        Vec::new()
    };
    let mut accounts: Vec<Account> = scope_accounts
        .iter()
        .filter(|a| is_pf(a))
        .cloned()
        .collect();
    let pf_ids: HashSet<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
    let mut rows: Vec<Activity> = activities
        .iter()
        .filter(|a| pf_ids.contains(a.account_id.as_str()))
        .cloned()
        .collect();
    if !archived_pf.is_empty() {
        let ids: HashSet<&str> = archived_pf.iter().map(|a| a.id.as_str()).collect();
        rows.extend(
            activity_service
                .get_activities_including_archived_accounts()?
                .into_iter()
                .filter(|a| ids.contains(a.account_id.as_str())),
        );
        accounts.extend(archived_pf);
    }
    Ok((accounts, rows))
}

/// Activities outside EPF and PPF accounts. Their interest is exempt
/// (Section 10(11)/10(12)); the taxable part of EPF interest is worked out
/// separately (`summarize_provident_fund`).
fn without_provident_fund_rows(activities: &[Activity], accounts: &[Account]) -> Vec<Activity> {
    let provident: std::collections::HashSet<&str> = accounts
        .iter()
        .filter(|a| crate::provident_fund::provident_fund_kind(&a.account_type).is_some())
        .map(|a| a.id.as_str())
        .collect();
    activities
        .iter()
        .filter(|a| !provident.contains(a.account_id.as_str()))
        .cloned()
        .collect()
}

/// Accounts whose sales the lot engine matches with purchases, as the health
/// check counts them: active transactions-mode securities or crypto accounts.
fn lot_tracked_accounts(accounts: &[Account]) -> std::collections::HashSet<&str> {
    accounts
        .iter()
        .filter(|account| {
            account.is_active
                && !account.is_archived
                && account.tracking_mode == TrackingMode::Transactions
                && matches!(
                    account.account_type.as_str(),
                    account_types::SECURITIES | account_types::CRYPTOCURRENCY
                )
        })
        .map(|account| account.id.as_str())
        .collect()
}

/// Sales this financial year with units the lot engine had no purchase for.
/// Those units are in no capital gains row, so each share is named with the
/// units missing: a purchase, an ESOP allotment or a transfer in was never
/// recorded.
///
/// Only accounts the lot engine tracks count (`lot_accounts`): a holdings-mode
/// account has no lots at all and its own warning. A sale that opens a
/// position (writing an option) has no purchase by design.
fn sales_without_purchases(
    activities: &[Activity],
    disposals: &[LotDisposal],
    fy_start_year: i32,
    lot_accounts: &std::collections::HashSet<&str>,
    skip_assets: &std::collections::HashSet<&str>,
    asset_info: &HashMap<String, IndianTaxAssetInfo>,
) -> Vec<String> {
    let (Some(first_day), Some(last_day)) = (
        NaiveDate::from_ymd_opt(fy_start_year, 4, 1),
        NaiveDate::from_ymd_opt(fy_start_year + 1, 3, 31),
    ) else {
        return Vec::new();
    };
    let mut relieved: HashMap<&str, Decimal> = HashMap::new();
    for d in disposals {
        // Short lots record signed quantities; only the size counts here.
        let quantity = Decimal::from_str(&d.quantity).unwrap_or_default().abs();
        *relieved.entry(d.disposal_activity_id.as_str()).or_default() += quantity;
    }
    // Asset -> (units missing, sales with units missing), in first-seen order.
    let mut missing: Vec<(&str, Decimal, usize)> = Vec::new();
    for a in activities {
        let Some(asset_id) = a.asset_id.as_deref() else {
            continue;
        };
        // Indian financial years run on Indian time; times are stored in UTC.
        let date = (a.activity_date + chrono::Duration::minutes(330)).date_naive();
        let opens_position = a.subtype.as_deref().is_some_and(|s| {
            s.trim()
                .eq_ignore_ascii_case(ACTIVITY_SUBTYPE_POSITION_OPEN)
        });
        if !a.is_posted()
            || a.effective_type().trim() != ACTIVITY_TYPE_SELL
            || opens_position
            || !lot_accounts.contains(a.account_id.as_str())
            || date < first_day
            || date > last_day
            || skip_assets.contains(asset_id)
        {
            continue;
        }
        let sold = a.quantity.unwrap_or_default().abs();
        let gap = sold - relieved.get(a.id.as_str()).copied().unwrap_or_default();
        // A thousandth of a unit is rounding, not a missing purchase.
        if gap <= Decimal::new(1, 3) {
            continue;
        }
        match missing.iter_mut().find(|(id, _, _)| *id == asset_id) {
            Some(entry) => {
                entry.1 += gap;
                entry.2 += 1;
            }
            None => missing.push((asset_id, gap, 1)),
        }
    }
    missing
        .into_iter()
        .map(|(asset_id, units, sales)| {
            let name = asset_info
                .get(asset_id)
                .map(|info| match &info.symbol {
                    Some(symbol) if !info.name.is_empty() => format!("{} ({symbol})", info.name),
                    Some(symbol) => symbol.clone(),
                    None if !info.name.is_empty() => info.name.clone(),
                    None => asset_id.to_string(),
                })
                .unwrap_or_else(|| asset_id.to_string());
            format!("{name}: {} unit(s) in {sales} sale(s)", units.normalize())
        })
        .collect()
}

/// Disposals, under a method other than FIFO same-day, that relieved a lot
/// bought before the sale date while the account bought the same asset that
/// day: the exchange netted those trades, the lot engine did not.
fn same_day_sales_not_netted(disposals: &[LotDisposal], lots: &[LotRecord]) -> usize {
    let day = |date: &str| date.get(..10).map(str::to_string);
    let bought_on: std::collections::HashSet<(&str, &str, String)> = lots
        .iter()
        .filter(|lot| lot.open_activity_id.is_some())
        .filter_map(|lot| {
            Some((
                lot.account_id.as_str(),
                lot.asset_id.as_str(),
                day(&lot.open_date)?,
            ))
        })
        .collect();
    let opened: HashMap<&str, String> = lots
        .iter()
        .filter_map(|lot| Some((lot.id.as_str(), day(&lot.open_date)?)))
        .collect();
    let mut sales = std::collections::HashSet::new();
    for d in disposals {
        if d.cost_basis_method.eq_ignore_ascii_case("FIFO_SAME_DAY") {
            continue;
        }
        let Some(sold_on) = day(&d.disposal_date) else {
            continue;
        };
        let older = opened
            .get(d.lot_id.as_str())
            .is_some_and(|open| *open < sold_on);
        if older && bought_on.contains(&(d.account_id.as_str(), d.asset_id.as_str(), sold_on)) {
            sales.insert(d.disposal_activity_id.as_str());
        }
    }
    sales.len()
}

/// Financial year `fy_start_year` (e.g. 2024 for FY 2024-25) runs from April 1 of `fy_start_year`
/// to March 31 of `fy_start_year + 1`.
pub async fn compute_indian_tax_summary(
    lots_repo: &dyn LotRepositoryTrait,
    asset_service: &dyn AssetServiceTrait,
    activity_service: &dyn ActivityServiceTrait,
    account_service: &dyn AccountServiceTrait,
    account_ids: &[String],
    fy_start_year: i32,
    earlier_losses: Option<&EarlierYearLosses>,
) -> Result<IndianTaxYearSummary> {
    let empty = || IndianTaxYearSummary {
        fy_start_year,
        ..Default::default()
    };
    if account_ids.is_empty() {
        return Ok(empty());
    }

    // Retrieve all lot open dates
    let all_lots = lots_repo.get_all_lots().await?;
    let mut lot_open_dates = HashMap::new();
    for lot in &all_lots {
        if let Ok(date) = NaiveDate::parse_from_str(&lot.open_date[..10], "%Y-%m-%d") {
            lot_open_dates.insert(lot.id.clone(), date);
        }
    }
    let lots_by_id: HashMap<&str, &LotRecord> =
        all_lots.iter().map(|lot| (lot.id.as_str(), lot)).collect();

    // Retrieve assets to build classification and grandfathering FMV maps
    let assets = asset_service.get_assets()?;
    let nps_assets: std::collections::HashSet<&str> = assets
        .iter()
        .filter(|a| is_nps_asset(a))
        .map(|a| a.id.as_str())
        .collect();
    let mut nps_debits = 0usize;
    let mut asset_classifications = HashMap::new();
    let mut asset_fmv_2018 = HashMap::new();
    let mut asset_info_map = HashMap::new();

    for asset in &assets {
        let classification = classify_asset_for_indian_tax(asset);
        asset_classifications.insert(asset.id.clone(), classification);
        if let Some(fmv) = extract_fmv_2018(asset) {
            asset_fmv_2018.insert(asset.id.clone(), fmv);
        }

        let isin = asset
            .metadata
            .as_ref()
            .and_then(|m| m.get("identifiers"))
            .and_then(|v| v.as_object())
            .and_then(|ids| ids.get("isin"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        asset_info_map.insert(
            asset.id.clone(),
            IndianTaxAssetInfo {
                name: asset.name.clone().unwrap_or_default(),
                symbol: asset
                    .display_code
                    .clone()
                    .or_else(|| asset.instrument_symbol.clone()),
                isin,
            },
        );
    }

    let activities = activity_service.get_activities_by_account_ids(account_ids)?;
    // Every account: a merger or a move before the units reached these
    // accounts still decides their 31 Jan 2018 value.
    let lot_fmv_2018 = merger_lot_fmv_2018(
        &activity_service.get_activities()?,
        &all_lots,
        &asset_fmv_2018,
    );

    // Section 74: a loss is carried forward for eight years. Work through the
    // earlier years in order, so each year's unabsorbed loss reaches this one.
    // Losses typed in from a return replace the chain's own the year after
    // that return: the sales recorded here may not reach back that far.
    let first_year = fy_start_year - LOSS_CARRY_YEARS;
    let from_return = earlier_losses.filter(|e| e.return_fy_start_year < fy_start_year);
    let seed_year = from_return.map(|e| return_losses_seed_year(e, fy_start_year));
    let mut losses: Vec<LossYear> = Vec::new();
    let mut disposals = Vec::new();
    let mut summary = empty();
    for year in first_year..=fy_start_year {
        if let (Some(earlier), Some(seed)) = (from_return, seed_year) {
            if year == seed {
                losses = losses_from_return(earlier);
            }
        }
        let (Some(start_date_exclusive), Some(end_date_inclusive)) = (
            NaiveDate::from_ymd_opt(year, 3, 31),
            NaiveDate::from_ymd_opt(year + 1, 3, 31),
        ) else {
            return Err(ValidationError::InvalidInput(format!(
                "Financial year {fy_start_year} is out of range"
            ))
            .into());
        };
        disposals = lots_repo
            .get_lot_disposals_for_accounts_in_date_range(
                account_ids,
                start_date_exclusive,
                end_date_inclusive,
            )
            .await?;

        let mut sell_trades: HashMap<String, Option<Activity>> = HashMap::new();
        for d in &disposals {
            if !sell_trades.contains_key(&d.disposal_activity_id) {
                let trade = activity_service.get_activity(&d.disposal_activity_id).ok();
                sell_trades.insert(d.disposal_activity_id.clone(), trade);
            }
        }
        disposals.retain(|d| {
            !sell_trades
                .get(&d.disposal_activity_id)
                .and_then(Option::as_ref)
                .is_some_and(is_lot_carried_on)
        });
        let before = disposals.len();
        disposals.retain(|d| !nps_assets.contains(d.asset_id.as_str()));
        nps_debits = before - disposals.len();
        let charges: HashMap<String, IndianDisposalCharges> = disposals
            .iter()
            .map(|d| {
                let lot = lots_by_id.get(d.lot_id.as_str()).copied();
                let trade = sell_trades
                    .get(&d.disposal_activity_id)
                    .and_then(Option::as_ref);
                (d.id.clone(), disposal_charges(d, lot, trade))
            })
            .collect();

        losses.retain(|l| l.year >= year - LOSS_CARRY_YEARS);
        let brought_forward = IndianLossesBroughtForward {
            stcl: losses.iter().map(|l| l.stcl).sum(),
            ltcl: losses.iter().map(|l| l.ltcl).sum(),
        };
        summary = calculate_indian_capital_gains(
            &disposals,
            &lot_open_dates,
            &asset_classifications,
            &asset_fmv_2018,
            &lot_fmv_2018,
            &asset_info_map,
            &charges,
            brought_forward,
            year,
        );
        carry_losses_forward(&mut losses, &summary, year);
    }
    // What can still go to next year: drop the losses whose eighth year this is.
    losses.retain(|l| l.year > fy_start_year - LOSS_CARRY_YEARS);
    summary.stcl_carried_forward = losses.iter().map(|l| l.stcl).sum();
    summary.ltcl_carried_forward = losses.iter().map(|l| l.ltcl).sum();
    summary.losses_from_return_fy = from_return.map(|e| e.return_fy_start_year);
    summary.losses_by_year = losses
        .iter()
        .map(|l| IndianLossCarriedForward {
            loss_fy_start_year: l.year,
            short_term: l.stcl,
            long_term: l.ltcl,
            last_fy_start_year: l.year + LOSS_CARRY_YEARS,
            from_return: l.from_return,
        })
        .collect();
    let scope_accounts = account_service.get_accounts_by_ids(account_ids)?;
    let taxable_income_rows = without_provident_fund_rows(&activities, &scope_accounts);
    // India's tax dates: EPF/PPF rows are read as Indian calendar days.
    let (pf_accounts, pf_activities) = provident_fund_scope(
        account_service,
        activity_service,
        &scope_accounts,
        &activities,
    )?;
    let provident_fund = crate::provident_fund::summarize_provident_fund(
        &pf_accounts,
        &pf_activities,
        fy_start_year,
        chrono_tz::Asia::Kolkata,
    );
    let mut other_sources = summarize_other_sources(&taxable_income_rows, fy_start_year);
    for row in &mut other_sources.dividends_by_asset {
        if let Some(info) = asset_info_map.get(&row.asset_id) {
            row.name = info.name.clone();
            row.symbol = info.symbol.clone();
            row.isin = info.isin.clone();
        }
    }
    for asset in &assets {
        let Some(terms) =
            crate::assets::fixed_deposit::FixedDepositTerms::from_metadata(asset.metadata.as_ref())
        else {
            continue;
        };
        if !asset.quote_ccy.eq_ignore_ascii_case("INR") {
            continue;
        }
        let interest = terms.interest_in_financial_year(fy_start_year);
        if interest.is_zero() {
            continue;
        }
        other_sources.fd_interest += interest;
        other_sources
            .fd_interest_by_deposit
            .push(super::IndianFdInterest {
                asset_id: asset.id.clone(),
                name: asset.name.clone().unwrap_or_else(|| asset.id.clone()),
                interest,
            });
    }
    // Activity times are UTC, so a sale just after midnight in India can fall
    // on the day before: count disposals a few days either side of the year.
    let relieved_disposals = match (
        NaiveDate::from_ymd_opt(fy_start_year, 3, 28),
        NaiveDate::from_ymd_opt(fy_start_year + 1, 4, 3),
    ) {
        (Some(from), Some(to)) => {
            lots_repo
                .get_lot_disposals_for_accounts_in_date_range(account_ids, from, to)
                .await?
        }
        _ => Vec::new(),
    };
    // Accounts the lot engine tracks, as the health check counts them: a
    // holdings-mode account has no lots by design and its own warning, while
    // a transactions account with only sales (an ESOP demat) needs this most.
    let tracked_accounts = account_service.get_accounts_by_ids(account_ids)?;
    let lot_accounts = lot_tracked_accounts(&tracked_accounts);
    let mut unmatched_skip = nps_assets.clone();
    unmatched_skip.extend(
        assets
            .iter()
            .filter(|a| a.instrument_type == Some(InstrumentType::Option))
            .map(|a| a.id.as_str()),
    );
    let unmatched = sales_without_purchases(
        &activities,
        &relieved_disposals,
        fy_start_year,
        &lot_accounts,
        &unmatched_skip,
        &asset_info_map,
    );
    let unmatched_warning = (!unmatched.is_empty()).then(|| {
        format!(
            "Some sales have no purchase recorded for them, so they are left out of capital \
             gains: {}. Add the missing purchase (for ESOP shares, at their market value on \
             the allotment date), or record the transfer in from another account.",
            unmatched.join("; ")
        )
    });
    if disposals.is_empty()
        && summary.stcl_carried_forward.is_zero()
        && summary.ltcl_carried_forward.is_zero()
    {
        return Ok(IndianTaxYearSummary {
            other_sources,
            warnings: unmatched_warning
                .into_iter()
                .chain(provident_fund.warnings.iter().cloned())
                .collect(),
            provident_fund,
            ..empty()
        });
    }
    summary.other_sources = other_sources;
    summary.warnings.extend(unmatched_warning);
    summary
        .warnings
        .extend(provident_fund.warnings.iter().cloned());
    summary.provident_fund = provident_fund;

    // Funds whose tax type was guessed: a debt or international fund guessed as
    // an equity fund is taxed at the wrong rate, so ask for it to be set.
    let sold: std::collections::HashSet<&str> =
        disposals.iter().map(|d| d.asset_id.as_str()).collect();
    let mut guessed: Vec<String> = assets
        .iter()
        .filter(|a| sold.contains(a.id.as_str()))
        .filter(|a| explicit_tax_classification(a).is_none())
        .filter_map(|a| {
            let kind = match classify_asset_for_indian_tax(a) {
                IndianAssetTaxClassification::EquityMf => "equity fund",
                IndianAssetTaxClassification::DebtMf => "debt fund",
                IndianAssetTaxClassification::NonEquityEtf => "gold or international ETF",
                IndianAssetTaxClassification::NonEquityFund => "gold or international fund",
                _ => return None,
            };
            let name = a.name.clone().unwrap_or_else(|| a.id.clone());
            Some(format!("{name} ({kind})"))
        })
        .collect();
    guessed.sort();
    if !guessed.is_empty() {
        summary.warnings.push(format!(
            "The tax type of these funds was guessed from their names: {}. If any is \
             wrong, set its Indian tax type on the asset's page.",
            guessed.join(", ")
        ));
    }

    if nps_debits > 0 {
        summary.warnings.push(format!(
            "{nps_debits} NPS unit debit(s) this year are left out of capital gains. NPS \
             switches are not taxed; withdrawals follow the NPS rules (Section 10(12A), \
             80CCD) and are entered outside the capital gains schedule."
        ));
    }

    let unnetted = same_day_sales_not_netted(&disposals, &all_lots);
    if unnetted > 0 {
        summary.warnings.push(format!(
            "{unnetted} sale(s) were made on a day you also bought the same share, but were \
             matched with older shares. Indian exchanges net same-day trades, so the matched \
             part is an intraday trade: set the account's cost basis to \
             \"FIFO, same-day trades first (India)\" to treat it that way."
        ));
    }

    let excluded = super::cleartax_excluded_count(&summary);
    if excluded > 0 {
        summary.warnings.push(format!(
            "{excluded} sale(s) of gold, bonds or other assets are not in the ClearTax file. \
             Enter them in ClearTax by hand."
        ));
    }
    summary.cleartax_files = super::cleartax_file_count(&summary);

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{AssetKind, QuoteMode};
    use chrono::Utc;
    use rust_decimal_macros::dec;

    fn lot(id: &str, open_date: &str) -> LotRecord {
        serde_json::from_value(serde_json::json!({
            "id": id, "accountId": "acc", "assetId": "infy", "openDate": open_date,
            "openActivityId": format!("buy-{id}"), "originalQuantity": "10",
            "remainingQuantity": "0", "costPerUnit": "100", "originalCostBasis": "1000",
            "remainingCostBasis": "0", "originalCostBasisBase": "1000",
            "remainingCostBasisBase": "0", "feeAllocated": "0", "feeAllocatedBase": "0",
            "taxAllocated": "0", "taxAllocatedBase": "0", "currency": "INR",
            "baseCurrency": "INR", "fxRateToBase": "1", "fxRateToAccount": null,
            "accountCurrency": null, "costBasisMethod": "FIFO", "splitRatio": "1",
            "isClosed": true, "closeDate": null, "closeActivityId": null,
            "createdAt": "", "updatedAt": ""
        }))
        .unwrap()
    }

    fn sale(lot_id: &str, date: &str, method: &str) -> LotDisposal {
        serde_json::from_value(serde_json::json!({
            "id": format!("{lot_id}-{date}"), "lotId": lot_id, "accountId": "acc",
            "assetId": "infy", "disposalActivityId": format!("sell-{date}"),
            "disposalDate": date, "quantity": "10", "proceeds": "1100", "costBasis": "1000",
            "realizedPnl": "100", "proceedsBase": "1100", "costBasisBase": "1000",
            "realizedPnlBase": "100", "currency": "INR", "baseCurrency": "INR",
            "fxRateToBase": "1", "costBasisMethod": method, "createdAt": ""
        }))
        .unwrap()
    }

    #[test]
    fn a_sale_matched_with_older_shares_on_a_buying_day_is_flagged() {
        let lots = vec![lot("old", "2024-01-10"), lot("today", "2025-06-02")];
        // FIFO took the old lot although the account bought that day.
        assert_eq!(
            same_day_sales_not_netted(&[sale("old", "2025-06-02", "FIFO")], &lots),
            1
        );
        // FIFO same-day nets them, whatever else it relieves.
        assert_eq!(
            same_day_sales_not_netted(&[sale("old", "2025-06-02", "FIFO_SAME_DAY")], &lots),
            0
        );
        // The same-day lot itself, or a day without a purchase, is fine.
        assert_eq!(
            same_day_sales_not_netted(
                &[
                    sale("today", "2025-06-02", "FIFO"),
                    sale("old", "2025-06-03", "FIFO")
                ],
                &lots
            ),
            0
        );
    }

    #[test]
    fn nps_schemes_are_not_classed_as_funds() {
        let nps = Asset {
            id: "nps".to_string(),
            name: Some("HDFC PENSION FUND SCHEME C - TIER I".to_string()),
            instrument_type: Some(InstrumentType::Equity),
            ..Default::default()
        };
        assert!(is_nps_asset(&nps));
        for name in [
            "SBI PENSION FUND SCHEME - CENTRAL GOVT",
            "LIC PENSION FUND SCHEME - STATE GOVT",
            "UTI PENSION FUND SCHEME - CORPORATE CG",
            "ICICI PENSION FUND SCHEME E - TIER II",
            "NPS TRUST- A/C HDFC PENSIONFUND MANAGEMENT LIMITEDSCHEME C - TIER I POP",
            "SAMPLE PENSION FUND SCHEME TTS - TIER II",
        ] {
            assert!(is_nps_scheme_name(name), "{name}");
        }
        assert!(!is_nps_scheme_name(
            "Sample Retirement Pension Fund Scheme Growth"
        ));
        assert!(!is_nps_scheme_name(
            "Sample Pension Fund Scheme - Direct Plan"
        ));
        assert_eq!(
            classify_asset_for_indian_tax(&nps),
            IndianAssetTaxClassification::OtherCapitalAsset
        );
        let fund = Asset {
            id: "f".to_string(),
            name: Some("HDFC Pension Fund Plan - Direct".to_string()),
            instrument_type: Some(InstrumentType::Equity),
            ..Default::default()
        };
        assert!(!is_nps_asset(&fund));
    }

    #[test]
    fn test_classify_asset_for_indian_tax() {
        let mut equity_asset = Asset {
            id: "asset-1".to_string(),
            kind: AssetKind::Investment,
            name: Some("Reliance Industries".to_string()),
            display_code: Some("RELIANCE".to_string()),
            notes: None,
            metadata: None,
            is_active: true,
            quote_mode: QuoteMode::Market,
            quote_ccy: "INR".to_string(),
            instrument_type: Some(InstrumentType::Equity),
            instrument_symbol: Some("RELIANCE".to_string()),
            instrument_exchange_mic: Some("XNSE".to_string()),
            instrument_key: None,
            provider_config: None,
            exchange_name: None,
            created_at: Utc::now().naive_utc(),
            updated_at: Utc::now().naive_utc(),
        };

        assert_eq!(
            classify_asset_for_indian_tax(&equity_asset),
            IndianAssetTaxClassification::EquityListed
        );

        equity_asset.instrument_exchange_mic = Some("AMFI".to_string());
        assert_eq!(
            classify_asset_for_indian_tax(&equity_asset),
            IndianAssetTaxClassification::EquityMf
        );

        equity_asset.name = Some("Embassy Office Parks REIT".to_string());
        assert_eq!(
            classify_asset_for_indian_tax(&equity_asset),
            IndianAssetTaxClassification::ReitInvIt
        );

        // Metadata override
        equity_asset.metadata = Some(serde_json::json!({
            "taxClassification": "debt_mf_post_2023"
        }));
        assert_eq!(
            classify_asset_for_indian_tax(&equity_asset),
            IndianAssetTaxClassification::DebtMf
        );
    }

    #[test]
    fn funds_are_guessed_from_their_names() {
        let guess = |name: &str, mic: &str| {
            let asset = Asset {
                name: Some(name.to_string()),
                instrument_type: Some(InstrumentType::Equity),
                instrument_exchange_mic: Some(mic.to_string()),
                ..Asset::default()
            };
            classify_asset_for_indian_tax(&asset)
        };
        use IndianAssetTaxClassification::*;
        assert_eq!(guess("Nippon India ETF Gold BeES", "XNSE"), NonEquityEtf);
        assert_eq!(guess("Motilal Oswal NASDAQ 100 ETF", "XNSE"), NonEquityEtf);
        assert_eq!(
            guess(
                "Motilal Oswal Nasdaq 100 Fund of Fund - Direct Plan Growth",
                "AMFI"
            ),
            NonEquityFund
        );
        assert_eq!(
            guess("Nippon India ETF Nifty 1D Rate Liquid BeES", "XNSE"),
            DebtMf
        );
        assert_eq!(guess("Bharat Bond ETF - April 2030", "XNSE"), DebtMf);
        assert_eq!(
            guess("Axis Short Term Fund - Direct Growth", "AMFI"),
            DebtMf
        );
        assert_eq!(guess("SBI Nifty 50 ETF", "XNSE"), EquityMf);
        assert_eq!(guess("Goldman Sachs India Equity Fund", "AMFI"), EquityMf);
        assert_eq!(
            guess("Capitalmind Flexi Cap Fund - Direct", "AMFI"),
            EquityMf
        );
        assert_eq!(guess("Sovereign Gold Bond 2.50% Aug 2028", "XNSE"), GoldSgb);
        assert_eq!(guess("Reliance Industries", "XNSE"), EquityListed);
    }

    #[test]
    fn a_fund_isin_marks_a_yahoo_short_named_fund_as_a_fund() {
        // Yahoo lists Indian funds by Morningstar id on BSE with short names.
        let guess = |name: &str, isin: &str| {
            let asset = Asset {
                name: Some(name.to_string()),
                instrument_type: Some(InstrumentType::Equity),
                instrument_symbol: Some("0P0000XVUL".to_string()),
                instrument_exchange_mic: Some("XBOM".to_string()),
                metadata: Some(serde_json::json!({"identifiers": {"isin": isin}})),
                ..Asset::default()
            };
            classify_asset_for_indian_tax(&asset)
        };
        use IndianAssetTaxClassification::*;
        assert_eq!(
            guess("Mirae Asset Large & Midcap Dir Gr", "INF769K01BI1"),
            EquityMf
        );
        assert_eq!(guess("Axis Short Term Dir Gr", "INF846K01EI1"), DebtMf);
        assert_eq!(
            guess("Bandhan Bkg & PSU Dbt Dir Gr", "INF194K015G8"),
            DebtMf
        );
        assert_eq!(
            guess("Invesco Ind InvcEQQQNASDAQ100 ETFFoFDrGr", "INF205KA1585"),
            NonEquityFund
        );
        // An exchange-listed fund ISIN is an ETF even without "ETF" in its name.
        let gold = Asset {
            name: Some("HDFC Gold Exchange Traded Fund".to_string()),
            instrument_type: Some(InstrumentType::Equity),
            instrument_symbol: Some("HDFCGOLD".to_string()),
            instrument_exchange_mic: Some("XNSE".to_string()),
            metadata: Some(serde_json::json!({"identifiers": {"isin": "INF179KC1981"}})),
            ..Asset::default()
        };
        assert_eq!(classify_asset_for_indian_tax(&gold), NonEquityEtf);
        // A share's ISIN (INE) changes nothing.
        assert_eq!(guess("Reliance Industries", "INE002A01018"), EquityListed);
    }

    #[test]
    fn test_extract_fmv_2018() {
        let mut asset = Asset::default();
        assert_eq!(extract_fmv_2018(&asset), None);

        asset.metadata = Some(serde_json::json!({
            "fmv20180131": "1250.50"
        }));
        assert_eq!(extract_fmv_2018(&asset), Some(dec!(1250.50)));
    }

    #[test]
    fn charges_are_shared_by_the_units_sold() {
        // 40 of a 100-unit trade's fee of 50.
        assert_eq!(share(dec!(-50), dec!(40), dec!(100)), dec!(20));
        // Never more than the whole charge, and nothing from a zero quantity.
        assert_eq!(share(dec!(50), dec!(120), dec!(100)), dec!(50));
        assert_eq!(share(dec!(50), dec!(1), Decimal::ZERO), Decimal::ZERO);
    }

    #[test]
    fn transfers_and_conversions_carry_lots_on_and_sales_do_not() {
        let activity = |kind: &str, subtype: Option<&str>| -> Activity {
            let mut a: Activity = serde_json::from_value(serde_json::json!({
                "id": "a",
                "accountId": "acc",
                "assetId": "INFY",
                "activityType": kind,
                "status": "POSTED",
                "activityDate": "2025-01-01T00:00:00Z",
                "currency": "INR",
                "isUserModified": false,
                "needsReview": false,
                "createdAt": "2025-01-01T00:00:00Z",
                "updatedAt": "2025-01-01T00:00:00Z",
            }))
            .expect("test activity");
            a.subtype = subtype.map(str::to_string);
            a
        };
        assert!(is_lot_carried_on(&activity("TRANSFER_OUT", None)));
        assert!(is_lot_carried_on(&activity(
            "ADJUSTMENT",
            Some("CONVERSION_OUT")
        )));
        assert!(is_lot_carried_on(&activity(
            "ADJUSTMENT",
            Some("SPIN_OFF_OUT")
        )));
        assert!(!is_lot_carried_on(&activity("SELL", None)));
        assert!(!is_lot_carried_on(&activity("SELL", Some("BUYBACK"))));
        assert!(!is_lot_carried_on(&activity("ADJUSTMENT", None)));
    }

    #[test]
    fn sales_with_units_no_purchase_covered_are_named() {
        let sell_in = |account: &str, id: &str, asset: &str, date: &str, quantity: &str| {
            let a: Activity = serde_json::from_value(serde_json::json!({
                "id": id,
                "accountId": account,
                "assetId": asset,
                "activityType": "SELL",
                "status": "POSTED",
                "activityDate": format!("{date}T05:00:00Z"),
                "quantity": quantity,
                "currency": "INR",
                "isUserModified": false,
                "needsReview": false,
                "createdAt": "2025-01-01T00:00:00Z",
                "updatedAt": "2025-01-01T00:00:00Z",
            }))
            .expect("test activity");
            a
        };
        let sell = |id: &str, asset: &str, date: &str, quantity: &str| {
            sell_in("acc", id, asset, date, quantity)
        };
        let relieved = |activity_id: &str, quantity: &str| -> LotDisposal {
            let mut d = sale("lot", "2025-06-02", "FIFO");
            d.disposal_activity_id = activity_id.to_string();
            d.quantity = quantity.to_string();
            d
        };
        let activities = vec![
            // No lot at all behind these two.
            sell("s1", "qa-esop", "2025-06-02", "7"),
            sell("s2", "qa-esop", "2025-09-15", "4"),
            // 12 sold, only 9 held.
            sell("s3", "qa-share", "2025-07-01", "12"),
            // Fully covered, a rounding gap, the year before, an NPS debit.
            sell("s4", "qa-share", "2025-08-01", "5"),
            sell("s5", "qa-fund", "2025-08-01", "10.2345"),
            sell("s6", "qa-esop", "2025-03-20", "3"),
            sell("s7", "qa-nps", "2025-08-01", "6"),
            // A holdings-mode account: no lots by design.
            sell_in("holdings", "s8", "qa-esop", "2025-08-01", "9"),
            // Writing an option opens a position.
            {
                let mut a = sell("s9", "qa-share", "2025-08-01", "1");
                a.subtype = Some("POSITION_OPEN".to_string());
                a
            },
            // 00:30 in India on 1 Apr 2026 is 31 Mar in UTC: next year's sale.
            {
                let mut a = sell("s10", "qa-share", "2026-03-31", "2");
                a.activity_date = "2026-03-31T19:00:00Z".parse().expect("time");
                a
            },
        ];
        let disposals = vec![
            relieved("s3", "9"),
            relieved("s4", "5"),
            relieved("s5", "10.2340"),
            // A short lot's disposal is signed; 4 of 4 units still covered.
            relieved("s11", "-4"),
        ];
        let skip: std::collections::HashSet<&str> = ["qa-nps"].into_iter().collect();
        let mut info = HashMap::new();
        info.insert(
            "qa-esop".to_string(),
            IndianTaxAssetInfo {
                name: "Sample Tech Ltd".to_string(),
                symbol: Some("SAMPLETECH".to_string()),
                isin: None,
            },
        );
        let mut activities = activities;
        activities.push(sell("s11", "qa-share", "2025-08-02", "4"));
        let lot_accounts: std::collections::HashSet<&str> = ["acc"].into_iter().collect();
        let lines =
            sales_without_purchases(&activities, &disposals, 2025, &lot_accounts, &skip, &info);
        assert_eq!(
            lines,
            vec![
                "Sample Tech Ltd (SAMPLETECH): 11 unit(s) in 2 sale(s)".to_string(),
                "qa-share: 3 unit(s) in 1 sale(s)".to_string(),
            ]
        );
    }

    #[test]
    fn only_transactions_securities_accounts_are_checked_for_missing_purchases() {
        let account = |id: &str, mode: &str, kind: &str, archived: bool| -> Account {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "name": id,
                "accountType": kind,
                "currency": "INR",
                "isDefault": false,
                "isActive": true,
                "isArchived": archived,
                "trackingMode": mode,
                "createdAt": "2025-01-01T00:00:00",
                "updatedAt": "2025-01-01T00:00:00",
            }))
            .expect("test account")
        };
        let accounts = vec![
            // Only sales imported so far: no lots at all, still checked.
            account("sells-only", "TRANSACTIONS", "SECURITIES", false),
            account("holdings", "HOLDINGS", "SECURITIES", false),
            account("cash", "TRANSACTIONS", "CASH", false),
            account("old", "TRANSACTIONS", "SECURITIES", true),
        ];
        let ids: Vec<&str> = {
            let mut v: Vec<&str> = lot_tracked_accounts(&accounts).into_iter().collect();
            v.sort();
            v
        };
        assert_eq!(ids, vec!["sells-only"]);
    }

    #[test]
    fn provident_fund_interest_is_left_out_of_schedule_os() {
        let account = |id: &str, kind: &str| -> Account {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "name": id,
                "accountType": kind,
                "currency": "INR",
                "isDefault": false,
                "isActive": true,
                "isArchived": false,
                "trackingMode": "TRANSACTIONS",
                "createdAt": "2025-01-01T00:00:00",
                "updatedAt": "2025-01-01T00:00:00",
            }))
            .expect("test account")
        };
        let interest = |id: &str, account_id: &str| -> Activity {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "accountId": account_id,
                "activityType": "INTEREST",
                "status": "POSTED",
                "activityDate": "2025-09-30T00:00:00Z",
                "amount": "100",
                "currency": "INR",
                "isUserModified": false,
                "needsReview": false,
                "createdAt": "2025-09-30T00:00:00Z",
                "updatedAt": "2025-09-30T00:00:00Z",
            }))
            .expect("test activity")
        };
        let accounts = vec![
            account("bank", "CASH"),
            account("epf", "EPF"),
            account("ppf", "PPF"),
        ];
        let rows = vec![
            interest("savings", "bank"),
            interest("epf-int", "epf"),
            interest("ppf-int", "ppf"),
        ];
        let kept: Vec<String> = without_provident_fund_rows(&rows, &accounts)
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(kept, vec!["savings".to_string()]);
    }

    fn typed_in(return_fy: i32, losses: Vec<(i32, Decimal, Decimal)>) -> EarlierYearLosses {
        EarlierYearLosses {
            scope_key: "all".into(),
            return_fy_start_year: return_fy,
            losses: losses
                .into_iter()
                .map(|(y, st, lt)| crate::lots::EarlierYearLoss {
                    loss_fy_start_year: y,
                    short_term: st,
                    long_term: lt,
                })
                .collect(),
        }
    }

    #[test]
    fn typed_in_losses_start_the_year_after_the_return() {
        let earlier = typed_in(2024, vec![(2022, dec!(100), dec!(0))]);
        assert_eq!(return_losses_seed_year(&earlier, 2026), 2025);
        // A return older than the chain's first year starts the chain.
        let old = typed_in(2015, vec![(2014, dec!(1), dec!(0))]);
        assert_eq!(return_losses_seed_year(&old, 2025), 2017);
    }

    // The chain after a typed-in return: the return's losses are used
    // oldest first, this year's own loss joins them, and each lasts eight
    // years from the year it arose in.
    #[test]
    fn typed_in_losses_flow_through_later_years() {
        let earlier = typed_in(
            2023,
            vec![(2016, dec!(40), dec!(0)), (2022, dec!(60), dec!(25))],
        );
        let mut losses = losses_from_return(&earlier);
        assert!(losses.iter().all(|l| l.from_return));

        // FY 2024-25: 50 of short-term loss set off, a long-term loss of 10.
        losses.retain(|l| l.year >= 2024 - LOSS_CARRY_YEARS);
        let fy2024 = IndianTaxYearSummary {
            stcl_brought_forward_set_off: dec!(50),
            stcl_carried_forward: dec!(50),
            ltcl_carried_forward: dec!(35),
            ..Default::default()
        };
        carry_losses_forward(&mut losses, &fy2024, 2024);
        let left: Vec<_> = losses
            .iter()
            .map(|l| (l.year, l.stcl, l.ltcl, l.from_return))
            .collect();
        assert_eq!(
            left,
            vec![
                (2022, dec!(50), dec!(25), true),
                (2024, dec!(0), dec!(10), false),
            ]
        );

        // The FY 2016-17 loss would have run out after FY 2024-25 anyway.
        losses.retain(|l| l.year >= 2025 - LOSS_CARRY_YEARS);
        assert_eq!(losses.len(), 2);
    }

    #[test]
    fn losses_are_used_oldest_first_and_new_ones_added() {
        let mut losses = vec![
            LossYear {
                year: 2017,
                stcl: dec!(10),
                ltcl: dec!(5),
                from_return: true,
            },
            LossYear {
                year: 2020,
                stcl: dec!(20),
                ltcl: Decimal::ZERO,
                from_return: false,
            },
        ];
        let summary = IndianTaxYearSummary {
            stcl_brought_forward_set_off: dec!(15),
            ltcl_brought_forward_set_off: dec!(5),
            // 15 of the old losses left plus 7 of this year's own.
            stcl_carried_forward: dec!(22),
            ltcl_carried_forward: dec!(3),
            ..Default::default()
        };
        carry_losses_forward(&mut losses, &summary, 2024);
        let left: Vec<_> = losses.iter().map(|l| (l.year, l.stcl, l.ltcl)).collect();
        assert_eq!(
            left,
            vec![(2020, dec!(15), dec!(0)), (2024, dec!(7), dec!(3))]
        );
    }
}
