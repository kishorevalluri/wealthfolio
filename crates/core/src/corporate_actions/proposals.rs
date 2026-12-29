//! Which exchange corporate actions an account still needs recorded.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use regex::Regex;
use rust_decimal::prelude::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock as Lazy;

use crate::accounts::{Account, TrackingMode};
use crate::activities::{
    effective_activity_type, Activity, ActivityStatus, ACTIVITY_SUBTYPE_CONVERSION_IN,
    ACTIVITY_SUBTYPE_CONVERSION_OUT, ACTIVITY_SUBTYPE_SPIN_OFF_IN, ACTIVITY_SUBTYPE_SPIN_OFF_OUT,
    ACTIVITY_TYPE_ADJUSTMENT, ACTIVITY_TYPE_BUY, ACTIVITY_TYPE_SELL, ACTIVITY_TYPE_SPLIT,
    ACTIVITY_TYPE_TRANSFER_IN, ACTIVITY_TYPE_TRANSFER_OUT,
};
use crate::assets::Asset;

use super::known_events::{merger_for, KnownMerger};

/// One corporate action as the exchange announces it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeAction {
    pub symbol: String,
    pub isin: Option<String>,
    pub company: Option<String>,
    /// The exchange's wording, e.g. "Bonus 1:1".
    pub subject: String,
    pub ex_date: NaiveDate,
    pub record_date: Option<NaiveDate>,
}

/// What an announcement means for the shares held.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    /// `new` bonus shares for every `held` shares.
    Bonus { new: Decimal, held: Decimal },
    /// Each share becomes `ratio` shares (below 1 for a consolidation).
    Split { ratio: Decimal },
    /// A cash dividend of `per_share` rupees on each share held.
    Dividend { per_share: Decimal },
    /// Changes holdings or cost in a way the announcement doesn't spell out
    /// (demerger, merger, scheme of arrangement, capital reduction).
    NeedsReview,
    /// Doesn't change the shares held or pay cash (AGMs, rights, buybacks).
    Ignored,
}

static BONUS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\bbonus\b[^0-9]*(\d+(?:\.\d+)?)\s*:\s*(\d+(?:\.\d+)?)")
        .expect("hard-coded regex is valid")
});
static FACE_VALUE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)from\s*(?:rs\.?|re\.?|inr|₹)?\s*(\d+(?:\.\d+)?)\s*/?-?.*?\bto\s*(?:rs\.?|re\.?|inr|₹)?\s*(\d+(?:\.\d+)?)",
    )
    .expect("hard-coded regex is valid")
});

static DIVIDEND: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)dividend[^/]*?(?:rs\.?|re\.?|inr|₹)\s*(\d+(?:\.\d+)?)")
        .expect("hard-coded regex is valid")
});

/// Reads the exchange's subject line.
pub fn parse_subject(subject: &str) -> ActionKind {
    let lower = subject.to_lowercase();
    if lower.contains("dividend") && !lower.contains("bonus") {
        // "Interim Dividend - Rs 5 Per Share / Special Dividend - Rs 3 Per
        // Share" pays both.
        let per_share: Decimal = DIVIDEND
            .captures_iter(subject)
            .filter_map(|caps| Decimal::from_str(&caps[1]).ok())
            .sum();
        return if per_share > Decimal::ZERO {
            ActionKind::Dividend {
                per_share: per_share.normalize(),
            }
        } else {
            ActionKind::Ignored
        };
    }
    if lower.contains("bonus") {
        // A bonus of preference shares or debentures (often under a scheme of
        // arrangement) adds a different security and leaves the equity
        // shares as they are, so there is nothing to record for them.
        let other_security = ["preference", "crps", "debenture", "ncd", "redeemable"]
            .iter()
            .any(|w| lower.contains(w));
        if other_security {
            return ActionKind::Ignored;
        }
        if let Some(caps) = BONUS.captures(subject) {
            let new = Decimal::from_str(&caps[1]).ok();
            let held = Decimal::from_str(&caps[2]).ok();
            if let (Some(new), Some(held)) = (new, held) {
                if new > Decimal::ZERO && held > Decimal::ZERO {
                    return ActionKind::Bonus { new, held };
                }
            }
        }
        return ActionKind::NeedsReview;
    }
    let is_split = ["split", "sub-division", "sub division", "subdivision"]
        .iter()
        .any(|w| lower.contains(w));
    let is_consolidation = lower.contains("consolidation");
    if is_split || is_consolidation {
        if let Some(caps) = FACE_VALUE.captures(subject) {
            let from = Decimal::from_str(&caps[1]).ok();
            let to = Decimal::from_str(&caps[2]).ok();
            if let (Some(from), Some(to)) = (from, to) {
                if from > Decimal::ZERO && to > Decimal::ZERO && from != to {
                    return ActionKind::Split {
                        ratio: (from / to).normalize(),
                    };
                }
            }
        }
        return ActionKind::NeedsReview;
    }
    if [
        "demerger",
        "de-merger",
        "amalgamation",
        "merger",
        "scheme of arrangement",
        "capital reduction",
        "reduction of capital",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        return ActionKind::NeedsReview;
    }
    ActionKind::Ignored
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProposalKind {
    Bonus,
    Split,
    Dividend,
    Review,
    /// The company merged into another: convert the shares held on the record
    /// date into the new company's shares (from the built-in list).
    Merger,
}

/// One action for one account's holding of one share.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorporateActionProposal {
    pub kind: ProposalKind,
    pub account_id: String,
    pub account_name: String,
    pub asset_id: String,
    pub symbol: String,
    pub name: Option<String>,
    pub subject: String,
    pub ex_date: NaiveDate,
    pub record_date: Option<NaiveDate>,
    /// The date to record the activity on: the record date, else the ex-date.
    pub activity_date: NaiveDate,
    /// Shares held at the end of the day before the ex-date.
    pub held_quantity: Decimal,
    /// Bonus shares to add (whole shares; fractions are paid out in cash).
    pub bonus_quantity: Option<Decimal>,
    /// Split ratio: shares after for each share before.
    pub split_ratio: Option<Decimal>,
    /// Dividend per share, in rupees.
    pub dividend_per_share: Option<Decimal>,
    /// Dividend before TDS: shares held × the rate.
    pub dividend_amount: Option<Decimal>,
    /// A merger's new company: its NSE symbol, name, and asset when the
    /// portfolio already has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_asset_id: Option<String>,
    /// Whole shares of the new company the held shares become.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_quantity: Option<Decimal>,
    /// The part of a new share paid out in cash instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_fraction: Option<Decimal>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorporateActionProposals {
    pub proposals: Vec<CorporateActionProposal>,
    /// Actions already in the account's activities.
    pub already_recorded: usize,
    /// Symbols checked.
    pub symbols_checked: Vec<String>,
    /// Symbols the exchange returned nothing for, with the reason.
    pub failed_symbols: Vec<(String, String)>,
}

/// Days either side of the ex-date in which an existing activity counts as
/// the action already being recorded (allotment can trail the record date by
/// a few days, and a hand-entered date may differ).
const RECORDED_WINDOW_DAYS: i64 = 15;

/// A dividend is paid up to 30 days after its record date, and a dividend
/// recorded from a bank or broker statement carries the payment date.
const DIVIDEND_WINDOW_BEFORE_DAYS: i64 = 5;
const DIVIDEND_WINDOW_AFTER_DAYS: i64 = 45;

fn day(activity: &Activity) -> NaiveDate {
    activity.activity_date.date_naive()
}

fn subtype(activity: &Activity) -> &str {
    activity.subtype.as_deref().unwrap_or("")
}

/// Quantity held at the end of `before` (exclusive) from the activities of
/// one account and asset, in date order.
fn held_before(activities: &[&Activity], before: NaiveDate) -> Decimal {
    held_before_with(activities, &[], before)
}

/// A bonus or split proposed earlier in the same check, not yet recorded.
#[derive(Debug, Clone, Copy)]
enum PendingChange {
    Bonus(Decimal),
    Split(Decimal),
}

/// The quantity after one activity.
fn holding_after(mut held: Decimal, activity: &Activity) -> Decimal {
    let qty = activity.quantity.unwrap_or_default().abs();
    match effective_activity_type(
        &activity.activity_type,
        activity.activity_type_override.as_deref(),
    ) {
        ACTIVITY_TYPE_BUY | ACTIVITY_TYPE_TRANSFER_IN => held += qty,
        ACTIVITY_TYPE_SELL | ACTIVITY_TYPE_TRANSFER_OUT => held -= qty,
        ACTIVITY_TYPE_ADJUSTMENT => match subtype(activity) {
            ACTIVITY_SUBTYPE_CONVERSION_IN | ACTIVITY_SUBTYPE_SPIN_OFF_IN => held += qty,
            ACTIVITY_SUBTYPE_CONVERSION_OUT | ACTIVITY_SUBTYPE_SPIN_OFF_OUT => held -= qty,
            _ => {}
        },
        ACTIVITY_TYPE_SPLIT => {
            if let Some(ratio) = activity.amount.filter(|r| *r > Decimal::ZERO) {
                held *= ratio;
            }
        }
        _ => {}
    }
    held
}

fn apply_pending(held: Decimal, change: PendingChange) -> Decimal {
    match change {
        PendingChange::Bonus(shares) => held + shares,
        PendingChange::Split(ratio) => held * ratio,
    }
}

/// Like `held_before`, counting bonuses and splits proposed for earlier
/// ex-dates as if recorded: a split after an unrecorded bonus applies to the
/// bonus shares too. A change takes effect at the start of its ex-date.
fn held_before_with(
    activities: &[&Activity],
    pending: &[(NaiveDate, PendingChange)],
    before: NaiveDate,
) -> Decimal {
    let mut changes = pending.iter().filter(|(d, _)| *d < before).peekable();
    let mut held = Decimal::ZERO;
    let mut current_day = None;
    for activity in activities.iter().filter(|a| day(a) < before) {
        if current_day != Some(day(activity)) {
            // A sale of more than is recorded (history before the first
            // statement) can't leave less than nothing for later purchases.
            // Checked at the end of each day: a day's trades may be listed
            // sale first.
            held = held.max(Decimal::ZERO);
            current_day = Some(day(activity));
        }
        while let Some((_, change)) = changes.next_if(|(d, _)| *d <= day(activity)) {
            held = apply_pending(held, *change);
        }
        held = holding_after(held, activity);
    }
    held = held.max(Decimal::ZERO);
    for (_, change) in changes {
        held = apply_pending(held, *change);
    }
    held
}

fn is_recorded(kind: &ActionKind, activities: &[&Activity], ex_date: NaiveDate) -> bool {
    let window = Duration::days(RECORDED_WINDOW_DAYS);
    let near = |a: &&&Activity| (day(a) - ex_date).abs() <= window;
    let kind_of = |a: &Activity| {
        effective_activity_type(&a.activity_type, a.activity_type_override.as_deref()).to_string()
    };
    if matches!(kind, ActionKind::Dividend { .. }) {
        return activities.iter().any(|a| {
            let offset = (day(a) - ex_date).num_days();
            kind_of(a) == crate::activities::ACTIVITY_TYPE_DIVIDEND
                && (-DIVIDEND_WINDOW_BEFORE_DAYS..=DIVIDEND_WINDOW_AFTER_DAYS).contains(&offset)
        });
    }
    activities.iter().filter(near).any(|a| {
        let ty = kind_of(a);
        let converted = ty == ACTIVITY_TYPE_ADJUSTMENT
            && matches!(
                subtype(a),
                ACTIVITY_SUBTYPE_CONVERSION_OUT | ACTIVITY_SUBTYPE_SPIN_OFF_OUT
            );
        match kind {
            ActionKind::Bonus { .. } => {
                ty == ACTIVITY_TYPE_BUY
                    && a.unit_price.unwrap_or_default().is_zero()
                    && a.amount.unwrap_or_default().is_zero()
            }
            // A split the depository showed as an ISIN change is recorded as a
            // conversion out of the old ISIN.
            ActionKind::Split { .. } => ty == ACTIVITY_TYPE_SPLIT || converted,
            ActionKind::NeedsReview => converted,
            ActionKind::Dividend { .. } => unreachable!("handled above"),
            ActionKind::Ignored => true,
        }
    })
}

/// The NSE symbol of an asset, when it is an NSE-listed (or Indian, rupee
/// quoted) share.
pub(crate) fn nse_symbol(asset: &Asset) -> Option<String> {
    let symbol = asset.instrument_symbol.as_deref()?.trim();
    if symbol.is_empty() {
        return None;
    }
    let mic = asset.instrument_exchange_mic.as_deref().unwrap_or("");
    let indian = mic.eq_ignore_ascii_case("XNSE")
        || (mic.is_empty() && asset.quote_ccy.eq_ignore_ascii_case("INR"));
    indian.then(|| {
        symbol
            .trim_end_matches(".NS")
            .trim_end_matches(".NSE")
            .to_ascii_uppercase()
    })
}

fn is_bse(asset: &Asset) -> bool {
    asset
        .instrument_exchange_mic
        .as_deref()
        .is_some_and(|mic| mic.eq_ignore_ascii_case("XBOM"))
}

/// The symbol to ask NSE about. A BSE ticker (not a scrip code) is asked too,
/// when the asset has an ISIN to tell whether NSE's symbol is the same company.
pub(crate) fn action_symbol(asset: &Asset) -> Option<String> {
    if !is_bse(asset) {
        return nse_symbol(asset);
    }
    asset_isin(asset)?;
    let symbol = asset
        .instrument_symbol
        .as_deref()?
        .trim()
        .to_ascii_uppercase();
    let symbol = symbol.trim_end_matches(".BO").trim_end_matches(".BSE");
    let scrip_code = symbol.chars().all(|c| c.is_ascii_digit());
    (!scrip_code).then(|| symbol.to_string())
}

/// The tickers asked of NSE only because a BSE listing carries them. NSE may
/// not know them, so its refusing one says nothing about its refusing the rest.
pub(crate) fn bse_only_symbols(assets: &[Asset]) -> HashSet<String> {
    let (bse, other): (Vec<&Asset>, Vec<&Asset>) = assets.iter().partition(|a| is_bse(a));
    let listed: HashSet<String> = other.into_iter().filter_map(action_symbol).collect();
    bse.into_iter()
        .filter_map(action_symbol)
        .filter(|symbol| !listed.contains(symbol))
        .collect()
}

/// Whether an announcement is this asset's own. NSE symbols are trusted for
/// NSE listings; a BSE ticker may be another company's NSE symbol, so its
/// ISIN must have the same issuer and security type.
fn announced_for(asset: &Asset, action: &ExchangeAction) -> bool {
    let issuer = |isin: &str| {
        isin.trim()
            .to_ascii_uppercase()
            .get(..9)
            .map(str::to_string)
    };
    !is_bse(asset)
        || action
            .isin
            .as_deref()
            .and_then(issuer)
            .is_some_and(|announced| asset_isin(asset).and_then(issuer) == Some(announced))
}

/// Whether more shares left a holding than ever came in, which a bonus or
/// split not yet recorded would explain.
fn is_short(activities: &[&Activity]) -> bool {
    let mut held = Decimal::ZERO;
    activities.iter().any(|activity| {
        held = holding_after(held, activity);
        held < Decimal::ZERO
    })
}

/// The NSE symbols to look up: each share a transactions account holds today
/// or has sold more of than it bought, and, when dividends are wanted from
/// `dividends_since`, each share it held at any time from that day.
pub fn symbols_to_check(
    accounts: &[Account],
    assets: &[Asset],
    activities: &[Activity],
    today: NaiveDate,
    dividends_since: Option<NaiveDate>,
) -> Vec<String> {
    let assets_by_id: HashMap<&str, &Asset> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut symbols: Vec<String> = holdings(accounts, activities)
        .into_iter()
        .filter(|(_, list)| {
            held_before(list, today + Duration::days(1)) > Decimal::ZERO
                || is_short(list)
                || dividends_since.is_some_and(|since| {
                    held_before(list, since) > Decimal::ZERO || list.iter().any(|a| day(a) >= since)
                })
        })
        .filter_map(|((_, asset_id), _)| assets_by_id.get(asset_id).copied())
        .filter(|asset| asset.is_equity_like())
        .filter_map(action_symbol)
        .collect();
    symbols.sort();
    symbols.dedup();
    symbols
}

/// Posted activities of each transactions account's holdings, in date order.
fn holdings<'a>(
    accounts: &'a [Account],
    activities: &'a [Activity],
) -> BTreeMap<(&'a str, &'a str), Vec<&'a Activity>> {
    let tracked: std::collections::HashSet<&str> = accounts
        .iter()
        .filter(|a| a.tracking_mode == TrackingMode::Transactions && !a.is_archived)
        .map(|a| a.id.as_str())
        .collect();
    let mut by_holding: BTreeMap<(&str, &str), Vec<&Activity>> = BTreeMap::new();
    for activity in activities {
        if activity.status != ActivityStatus::Posted
            || !tracked.contains(activity.account_id.as_str())
        {
            continue;
        }
        if let Some(asset_id) = activity.asset_id.as_deref() {
            by_holding
                .entry((activity.account_id.as_str(), asset_id))
                .or_default()
                .push(activity);
        }
    }
    for list in by_holding.values_mut() {
        list.sort_by_key(|a| a.activity_date);
    }
    by_holding
}

/// The actions each transactions account still needs: for every share it held
/// at an ex-date on or before `today`, a bonus or split not yet among its
/// activities, or an action that needs the user's input; and, for ex-dates
/// from `dividends_since`, each dividend not yet recorded (before TDS).
pub fn propose_corporate_actions(
    accounts: &[Account],
    assets: &[Asset],
    activities: &[Activity],
    actions: &HashMap<String, Vec<ExchangeAction>>,
    today: NaiveDate,
    dividends_since: Option<NaiveDate>,
) -> (Vec<CorporateActionProposal>, usize) {
    let assets_by_id: HashMap<&str, &Asset> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let by_holding = holdings(accounts, activities);

    let mut proposals = Vec::new();
    let mut recorded = 0;
    for account in accounts
        .iter()
        .filter(|a| a.tracking_mode == TrackingMode::Transactions && !a.is_archived)
    {
        for ((account_id, asset_id), list) in &by_holding {
            if *account_id != account.id {
                continue;
            }
            let Some(asset) = assets_by_id.get(asset_id) else {
                continue;
            };
            if !asset.is_equity_like() {
                continue;
            }
            let Some(symbol) = action_symbol(asset) else {
                continue;
            };
            let Some(announced) = actions.get(&symbol) else {
                continue;
            };
            let mut announced: Vec<&ExchangeAction> = announced
                .iter()
                .filter(|a| a.ex_date <= today && announced_for(asset, a))
                .collect();
            // On a shared ex-date the split goes first (see below).
            announced.sort_by_key(|a| {
                let split_first = !matches!(parse_subject(&a.subject), ActionKind::Split { .. });
                (a.ex_date, split_first)
            });
            let mut pending: Vec<(NaiveDate, PendingChange)> = Vec::new();
            // Splits already recorded on or after their ex-date: not in the
            // shares held before it, but a bonus on that day applies after them.
            let mut recorded_splits: Vec<(NaiveDate, Decimal)> = Vec::new();
            for action in announced {
                let kind = parse_subject(&action.subject);
                if kind == ActionKind::Ignored {
                    continue;
                }
                if matches!(kind, ActionKind::Dividend { .. })
                    && dividends_since.is_none_or(|since| action.ex_date < since)
                {
                    continue;
                }
                let mut held = held_before_with(list, &pending, action.ex_date);
                // A bonus and a split with the same ex-date: the bonus is
                // worked out on the split shares and dated the day after, so
                // the two apply in that order (bonus shares are allotted
                // after the record date anyway).
                let same_day_split = pending
                    .iter()
                    .filter(|(d, _)| *d == action.ex_date)
                    .filter_map(|(_, change)| match change {
                        PendingChange::Split(ratio) => Some(*ratio),
                        PendingChange::Bonus(_) => None,
                    })
                    .chain(
                        recorded_splits
                            .iter()
                            .filter(|(d, _)| *d == action.ex_date)
                            .map(|(_, ratio)| *ratio),
                    )
                    .reduce(|a, b| a * b);
                let after_split = matches!(kind, ActionKind::Bonus { .. })
                    .then_some(same_day_split)
                    .flatten();
                if let Some(ratio) = after_split {
                    held *= ratio;
                }
                if held <= Decimal::ZERO {
                    continue;
                }
                // The built-in list proposes the merger itself, with its terms.
                // Only when the list handles it: shares held on its ex-date.
                if kind == ActionKind::NeedsReview
                    && known_merger_of(asset).is_some_and(|m| {
                        (m.record_date() - action.ex_date).num_days().abs() <= 90
                            && held_before(list, m.ex_date()) > Decimal::ZERO
                    })
                {
                    continue;
                }
                if is_recorded(&kind, list, action.ex_date) {
                    if let ActionKind::Split { ratio } = kind {
                        let on_or_after = list.iter().any(|a| {
                            day(a) >= action.ex_date
                                && (day(a) - action.ex_date).num_days() <= RECORDED_WINDOW_DAYS
                                && effective_activity_type(
                                    &a.activity_type,
                                    a.activity_type_override.as_deref(),
                                ) == ACTIVITY_TYPE_SPLIT
                        });
                        if on_or_after {
                            recorded_splits.push((action.ex_date, ratio));
                        }
                    }
                    recorded += 1;
                    continue;
                }
                let mut dividend = None;
                let (proposal_kind, bonus_quantity, split_ratio) = match kind {
                    ActionKind::Bonus { new, held: per } => {
                        let shares = (held * new / per).floor();
                        if shares <= Decimal::ZERO {
                            continue;
                        }
                        pending.push((action.ex_date, PendingChange::Bonus(shares)));
                        (ProposalKind::Bonus, Some(shares), None)
                    }
                    ActionKind::Split { ratio } => {
                        pending.push((action.ex_date, PendingChange::Split(ratio)));
                        (ProposalKind::Split, None, Some(ratio))
                    }
                    ActionKind::Dividend { per_share } => {
                        dividend = Some((per_share, (held * per_share).round_dp(2)));
                        (ProposalKind::Dividend, None, None)
                    }
                    _ => (ProposalKind::Review, None, None),
                };
                proposals.push(CorporateActionProposal {
                    kind: proposal_kind,
                    account_id: account.id.clone(),
                    account_name: account.name.clone(),
                    asset_id: asset.id.clone(),
                    symbol: symbol.clone(),
                    name: asset.name.clone().or_else(|| action.company.clone()),
                    subject: action.subject.clone(),
                    ex_date: action.ex_date,
                    record_date: action.record_date,
                    activity_date: if after_split.is_some() {
                        action
                            .record_date
                            .unwrap_or(action.ex_date)
                            .max(action.ex_date)
                            + Duration::days(1)
                    } else {
                        action.record_date.unwrap_or(action.ex_date)
                    },
                    held_quantity: held.normalize(),
                    bonus_quantity,
                    split_ratio,
                    dividend_per_share: dividend.map(|(rate, _)| rate),
                    dividend_amount: dividend.map(|(_, amount)| amount.normalize()),
                    to_symbol: None,
                    to_name: None,
                    to_asset_id: None,
                    to_quantity: None,
                    cash_fraction: None,
                });
            }
        }
    }
    let (mergers, mergers_recorded) = propose_known_mergers(accounts, assets, activities, today);
    proposals.extend(mergers);
    recorded += mergers_recorded;
    proposals.sort_by(|a, b| {
        (a.ex_date, &a.account_name, &a.symbol).cmp(&(b.ex_date, &b.account_name, &b.symbol))
    });
    (proposals, recorded)
}

/// The ISIN stored on an asset.
fn asset_isin(asset: &Asset) -> Option<&str> {
    asset
        .metadata
        .as_ref()?
        .get("identifiers")?
        .get("isin")?
        .as_str()
        .map(str::trim)
        .filter(|isin| !isin.is_empty())
}

/// The built-in merger an asset's company went through: by its ISIN, else by
/// its NSE symbol (a share without an exchange is matched by symbol only when
/// it is quoted in rupees).
pub(crate) fn known_merger_of(asset: &Asset) -> Option<&'static KnownMerger> {
    if let Some(isin) = asset_isin(asset) {
        return merger_for(Some(isin), None);
    }
    merger_for(None, nse_symbol(asset).as_deref())
}

/// The portfolio's asset for a merger's new company, by ISIN or NSE symbol.
fn new_company_asset<'a>(assets: &'a [Asset], merger: &KnownMerger) -> Option<&'a Asset> {
    assets
        .iter()
        .filter(|a| a.is_equity_like())
        .find(|a| {
            asset_isin(a).is_some_and(|isin| {
                merger
                    .new_isins
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(isin))
            })
        })
        .or_else(|| {
            assets.iter().filter(|a| a.is_equity_like()).find(|a| {
                let mic = a.instrument_exchange_mic.as_deref().unwrap_or("");
                // A manual asset of the same name is not the listed share.
                (mic.eq_ignore_ascii_case("XNSE") || mic.eq_ignore_ascii_case("XBOM"))
                    && nse_symbol(a).as_deref() == Some(merger.new_symbol)
            })
        })
}

/// Days around a merger's record date in which a conversion out of the old
/// share counts as the merger being recorded. The depository credits the new
/// shares up to 45 days after the record date, and a statement import dates
/// the conversion on that day.
const MERGER_RECORDED_BEFORE_DAYS: i64 = 15;
const MERGER_RECORDED_AFTER_DAYS: i64 = 60;

/// For every transactions account that held a share of a company in the
/// built-in merger list on the record date (on or before `today`), the
/// conversion into the new company's shares, unless a conversion out of the
/// old share is already recorded around that date. Needs no network.
pub fn propose_known_mergers(
    accounts: &[Account],
    assets: &[Asset],
    activities: &[Activity],
    today: NaiveDate,
) -> (Vec<CorporateActionProposal>, usize) {
    let assets_by_id: HashMap<&str, &Asset> = assets.iter().map(|a| (a.id.as_str(), a)).collect();
    let accounts_by_id: HashMap<&str, &Account> =
        accounts.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut proposals = Vec::new();
    let mut recorded = 0;
    for ((account_id, asset_id), list) in holdings(accounts, activities) {
        let (Some(account), Some(asset)) =
            (accounts_by_id.get(account_id), assets_by_id.get(asset_id))
        else {
            continue;
        };
        if !asset.is_equity_like() {
            continue;
        }
        let Some(merger) = known_merger_of(asset) else {
            continue;
        };
        let record_date = merger.record_date();
        if record_date > today {
            continue;
        }
        let ex_date = merger.ex_date();
        let held = held_before(&list, ex_date);
        if held <= Decimal::ZERO {
            continue;
        }
        // Recorded already when the shares held have left the old share from
        // the ex-date on: by a conversion out or a transfer or sale entered
        // for the merger. The old share no longer trades then, so nothing
        // else moves it; a small sale alone (such as the cash for a fraction)
        // is not the merger. A conversion dated up to 15 days early already
        // lowered `held`, so it counts by itself.
        let is_conversion_out = |a: &&Activity| {
            effective_activity_type(&a.activity_type, a.activity_type_override.as_deref())
                == ACTIVITY_TYPE_ADJUSTMENT
                && subtype(a) == ACTIVITY_SUBTYPE_CONVERSION_OUT
        };
        let offset = |a: &&Activity| (day(a) - ex_date).num_days();
        let early_conversion = list.iter().any(|a| {
            is_conversion_out(a) && (-MERGER_RECORDED_BEFORE_DAYS..0).contains(&offset(a))
        });
        let moved_out: Decimal = list
            .iter()
            .filter(|a| (0..=MERGER_RECORDED_AFTER_DAYS).contains(&offset(a)))
            .filter(|a| {
                let ty =
                    effective_activity_type(&a.activity_type, a.activity_type_override.as_deref());
                is_conversion_out(a) || ty == ACTIVITY_TYPE_SELL || ty == ACTIVITY_TYPE_TRANSFER_OUT
            })
            .map(|a| a.quantity.unwrap_or_default().abs())
            .sum();
        if early_conversion || moved_out >= held {
            recorded += 1;
            continue;
        }
        let exact = held * merger.ratio();
        let whole = exact.floor();
        let fraction = (exact - whole).normalize();
        let to_asset = new_company_asset(assets, merger);
        // Less than one new share: the whole holding was paid out in cash,
        // a sale at a price only the payment shows. Flag it for review.
        let (kind, subject) = if whole > Decimal::ZERO {
            (
                ProposalKind::Merger,
                format!(
                    "Merged into {}: {} shares",
                    merger.new_name,
                    merger.ratio_text()
                ),
            )
        } else {
            (
                ProposalKind::Review,
                format!(
                    "Merged into {}: {} shares. The holding came to less than one share and was paid in cash; add that payment as a sale.",
                    merger.new_name,
                    merger.ratio_text()
                ),
            )
        };
        proposals.push(CorporateActionProposal {
            kind,
            account_id: account.id.clone(),
            account_name: account.name.clone(),
            asset_id: asset.id.clone(),
            symbol: nse_symbol(asset).unwrap_or_else(|| merger.old_symbol.to_string()),
            name: asset
                .name
                .clone()
                .or_else(|| Some(merger.old_name.to_string())),
            subject,
            ex_date: record_date,
            record_date: Some(record_date),
            activity_date: record_date,
            held_quantity: held.normalize(),
            bonus_quantity: None,
            split_ratio: None,
            dividend_per_share: None,
            dividend_amount: None,
            to_symbol: Some(merger.new_symbol.to_string()),
            to_name: Some(merger.new_name.to_string()),
            to_asset_id: to_asset.map(|a| a.id.clone()),
            to_quantity: (whole > Decimal::ZERO).then(|| whole.normalize()),
            cash_fraction: (fraction > Decimal::ZERO).then_some(fraction),
        });
    }
    (proposals, recorded)
}
