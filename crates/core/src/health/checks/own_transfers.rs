//! Possible moves of shares between the user's own accounts.
//!
//! An off-market transfer between two demat accounts is not in any broker's
//! trade list, so an import leaves the shares in the account they left and a
//! later sale in the other account finds nothing to sell. These checks flag
//! such cases and never record anything: the user marks each one as a
//! transfer (a linked TRANSFER_OUT + TRANSFER_IN, which carries the lots with
//! their purchase dates and cost) or dismisses it.
//!
//! Two signals:
//! - a sale (or transfer out) that sold more than its account held, while
//!   another account held the share the day before;
//! - a depository statement whose closing balance differs from what the app
//!   holds on the statement date.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::errors::{Error, Result};
use crate::health::model::{
    AffectedItem, FixAction, HealthCategory, HealthIssue, NavigateAction, Severity,
};
use crate::settings::SettingsServiceTrait;

/// Health issue code of a possible transfer between own accounts.
pub const POSSIBLE_OWN_TRANSFER_CODE: &str = "possible_own_transfer";
/// Fix action that opens the "Mark as transfer" form. The frontend handles
/// it; the backend has nothing to run for it.
pub const MARK_OWN_TRANSFER_ACTION: &str = "mark_own_transfer";
/// Health issue code of a sale with no purchase behind it.
pub const MISSING_PURCHASE_CODE: &str = "missing_purchase";
/// Fix action that opens the "Add the purchase" form (UI only).
pub const ADD_MISSING_PURCHASE_ACTION: &str = "add_missing_purchase";
/// Settings key that holds the latest statement balances of each account.
pub const STATEMENT_BALANCES_SETTING_KEY: &str = "statement_balances";

// MF units have 3 decimals.
fn tolerance() -> Decimal {
    Decimal::new(5, 4)
}

/// Whether a security is held in whole units: an Indian share (`INE`), or an
/// ETF by any of its names (an ETF fund of funds is an ordinary fund).
/// Fractions of these, left by bonus issues or dividend units, are settled in
/// cash, so a gap under one unit is not worth a flag. Fund and NPS units are
/// compared to the third decimal.
pub fn trades_in_whole_units<'a>(isin: &str, names: impl IntoIterator<Item = &'a str>) -> bool {
    let isin = isin.trim().to_uppercase();
    if isin.starts_with("INE") {
        return true;
    }
    isin.starts_with("INF")
        && names.into_iter().any(|name| {
            let name = name.to_uppercase();
            let fund_of_funds = name.contains("FOF") || name.contains("FUND OF FUND");
            !fund_of_funds
                && name
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| word == "ETF" || word.ends_with("BEES"))
        })
}

/// One security's closing balance on a depository statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementBalance {
    pub isin: String,
    #[serde(default)]
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
}

/// The closing balances a statement gives for one account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatementBalances {
    pub account_id: String,
    pub statement_date: NaiveDate,
    pub balances: Vec<StatementBalance>,
}

/// Reads the stored statement balances. A missing or unreadable value is
/// none: the flags it feeds are hints, not data the app depends on.
pub fn parse_statement_balances(value: Option<&str>) -> Vec<AccountStatementBalances> {
    value
        .and_then(|v| serde_json::from_str::<Vec<AccountStatementBalances>>(v).ok())
        .unwrap_or_default()
}

/// Keeps the latest statement of each account: a statement replaces the
/// stored one of its account unless that one is newer.
pub fn merge_statement_balances(
    stored: Vec<AccountStatementBalances>,
    incoming: Vec<AccountStatementBalances>,
) -> Vec<AccountStatementBalances> {
    let mut by_account: BTreeMap<String, AccountStatementBalances> = stored
        .into_iter()
        .map(|s| (s.account_id.clone(), s))
        .collect();
    for statement in incoming {
        let newer = by_account
            .get(&statement.account_id)
            .is_none_or(|old| old.statement_date <= statement.statement_date);
        if newer {
            by_account.insert(statement.account_id.clone(), statement);
        }
    }
    by_account.into_values().collect()
}

/// Stores statement balances from an import, keeping each account's latest
/// statement. They live in the settings table: one small JSON value that
/// only these flags read, so no table of its own.
pub async fn save_statement_balances(
    settings: &dyn SettingsServiceTrait,
    incoming: Vec<AccountStatementBalances>,
) -> Result<()> {
    if incoming.is_empty() {
        return Ok(());
    }
    let stored = parse_statement_balances(
        settings
            .get_setting_value(STATEMENT_BALANCES_SETTING_KEY)?
            .as_deref(),
    );
    let merged = merge_statement_balances(stored, incoming);
    let value = serde_json::to_string(&merged)
        .map_err(|e| Error::Unexpected(format!("Failed to store statement balances: {e}")))?;
    settings
        .set_setting_value(STATEMENT_BALANCES_SETTING_KEY, &value)
        .await
}

/// The issuer and security type of an Indian share's ISIN (`INE`, issuer
/// code, `01`): a split or face value change renumbers only what follows, so
/// one share's ISINs before and after count together. Other ISINs are their
/// own key.
pub fn share_key(isin: &str) -> String {
    let value = isin.trim().to_uppercase();
    let bytes = value.as_bytes();
    let is_share = bytes.len() == 12
        && value.starts_with("INE")
        && bytes.iter().all(|b| b.is_ascii_alphanumeric())
        && &value[7..9] == "01";
    if is_share {
        value[..9].to_string()
    } else {
        value
    }
}

/// An account the checks may name, with what the user calls it.
#[derive(Debug, Clone)]
pub struct TransferAccount {
    pub id: String,
    pub name: String,
}

/// A share as the user sees it.
#[derive(Debug, Clone, Default)]
pub struct TransferAsset {
    pub id: String,
    pub label: String,
    /// So the Tax page can match the flag to an AIS sale.
    pub isin: Option<String>,
}

/// A sale (or transfer out) that disposed of more units than its account
/// held.
#[derive(Debug, Clone)]
pub struct OversoldSale {
    pub activity_id: String,
    pub account_id: String,
    pub asset_id: String,
    pub date: NaiveDate,
    /// Units the account did not hold.
    pub shortfall: Decimal,
    /// Units the activity sold or moved.
    pub quantity: Decimal,
    /// A sale (not a transfer out): only a sale can be missing a purchase.
    pub is_sale: bool,
}

/// Units the engine found for a reduction, from its diagnostic ("… with only
/// 5 held; …"); none when it found no position at all.
pub fn held_units_from_message(message: &str) -> Decimal {
    message
        .split("with only ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse::<Decimal>().ok())
        .unwrap_or(Decimal::ZERO)
}

/// A difference between a statement and the app for one account and share.
#[derive(Debug, Clone)]
pub struct StatementGap {
    pub account_id: String,
    pub asset_id: String,
    pub share_key: String,
    pub statement_date: NaiveDate,
    pub statement_quantity: Decimal,
    pub app_quantity: Decimal,
    /// Held in whole units ([`trades_in_whole_units`]).
    pub whole_units: bool,
}

impl StatementGap {
    /// Whether `units` of difference are too few to flag.
    fn negligible(&self, units: Decimal) -> bool {
        if self.whole_units {
            units < Decimal::ONE - tolerance()
        } else {
            units <= tolerance()
        }
    }

    /// Units the app holds beyond the statement (negative: fewer).
    fn surplus(&self) -> Decimal {
        self.app_quantity - self.statement_quantity
    }
}

/// What raised a possible transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PossibleTransferKind {
    Sale,
    Statement,
}

/// A move between own accounts the user may want to record.
#[derive(Debug, Clone)]
pub struct PossibleTransfer {
    pub kind: PossibleTransferKind,
    pub from_account_id: Option<String>,
    pub to_account_id: Option<String>,
    pub asset_id: String,
    pub quantity: Decimal,
    /// The date to prefill: the day before the sale, or the statement date.
    pub date: NaiveDate,
    /// The sale that raised it.
    pub activity_id: Option<String>,
    pub sale_date: Option<NaiveDate>,
    /// Units the selling account held (sale only).
    pub held_quantity: Option<Decimal>,
    /// The account the statement differs for, with both quantities
    /// (statement only, when one side is unknown).
    pub statement_account_id: Option<String>,
    pub statement_quantity: Option<Decimal>,
    pub app_quantity: Option<Decimal>,
    /// The source account's average cost per unit on the day, so units the
    /// source turns out not to hold still arrive with a cost.
    pub unit_cost: Option<Decimal>,
}

/// One position: quantity and average unit cost.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeldPosition {
    pub quantity: Decimal,
    pub average_cost: Decimal,
}

/// Proposes, for each oversold sale, the other account that held the most
/// units of the share the day before. `held_on(account, asset, day)` gives an
/// account's position at the end of a day. Without such an account the sale
/// is left to the "sells more than was held" issue.
pub fn suggest_from_oversold_sales(
    sales: &[OversoldSale],
    accounts: &[TransferAccount],
    held_on: &mut dyn FnMut(&str, &str, NaiveDate) -> Option<HeldPosition>,
) -> Vec<PossibleTransfer> {
    let mut suggestions = Vec::new();
    for sale in sales {
        if sale.shortfall <= tolerance() {
            continue;
        }
        let Some(day_before) = sale.date.pred_opt() else {
            continue;
        };
        let best = accounts
            .iter()
            .filter(|a| a.id != sale.account_id)
            .filter_map(|a| {
                held_on(&a.id, &sale.asset_id, day_before)
                    .filter(|p| p.quantity > tolerance())
                    .map(|p| (a, p))
            })
            // Most units first; ties by account id, so the pick is stable.
            .max_by(|(a1, p1), (a2, p2)| {
                p1.quantity
                    .cmp(&p2.quantity)
                    .then_with(|| a2.id.cmp(&a1.id))
            });
        let Some((source, position)) = best else {
            continue;
        };
        suggestions.push(PossibleTransfer {
            kind: PossibleTransferKind::Sale,
            from_account_id: Some(source.id.clone()),
            to_account_id: Some(sale.account_id.clone()),
            asset_id: sale.asset_id.clone(),
            quantity: sale.shortfall.min(position.quantity).normalize(),
            date: day_before,
            activity_id: Some(sale.activity_id.clone()),
            sale_date: Some(sale.date),
            held_quantity: Some(
                (sale.quantity - sale.shortfall)
                    .max(Decimal::ZERO)
                    .normalize(),
            ),
            statement_account_id: None,
            statement_quantity: None,
            app_quantity: None,
            unit_cost: Some(position.average_cost).filter(|c| *c > Decimal::ZERO),
        });
    }
    suggestions
}

/// Shares a sale flag already proposes moving out of an account, by share
/// key, so the statement check does not offer them again.
#[derive(Debug, Clone)]
pub struct ExplainedMove {
    pub account_id: String,
    pub share_key: String,
    pub quantity: Decimal,
    pub date: NaiveDate,
}

/// Proposes moves from statement differences on one statement date: an
/// account holding more than its statement says paired with one holding
/// fewer gives a move between them; what is left of either is flagged with
/// the other side open. The part of a surplus that a sale flag already
/// explains (the same share moving out of the same account by the statement
/// date) is taken off first, so the same shares are never offered twice.
pub fn suggest_from_statement_gaps(
    gaps: &[StatementGap],
    explained: &[ExplainedMove],
) -> Vec<PossibleTransfer> {
    let mut groups: BTreeMap<(String, NaiveDate), Vec<&StatementGap>> = BTreeMap::new();
    for gap in gaps {
        if !gap.negligible(gap.surplus().abs()) {
            groups
                .entry((gap.share_key.clone(), gap.statement_date))
                .or_default()
                .push(gap);
        }
    }

    let mut suggestions = Vec::new();
    for ((_, date), group) in groups {
        let mut surpluses: Vec<(&StatementGap, Decimal)> = group
            .iter()
            .filter(|g| g.surplus() > Decimal::ZERO)
            .map(|g| {
                let already: Decimal = explained
                    .iter()
                    .filter(|e| {
                        e.account_id == g.account_id && e.share_key == g.share_key && e.date <= date
                    })
                    .map(|e| e.quantity)
                    .sum();
                (*g, (g.surplus() - already).max(Decimal::ZERO))
            })
            .filter(|(g, left)| !g.negligible(*left))
            .collect();
        let mut deficits: Vec<(&StatementGap, Decimal)> = group
            .iter()
            .filter(|g| g.surplus() < Decimal::ZERO)
            .map(|g| (*g, -g.surplus()))
            .collect();
        surpluses.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.account_id.cmp(&b.0.account_id))
        });
        deficits.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.account_id.cmp(&b.0.account_id))
        });

        for (surplus_gap, surplus_left) in surpluses.iter_mut() {
            for (deficit_gap, deficit_left) in deficits.iter_mut() {
                if surplus_gap.negligible(*surplus_left) {
                    break;
                }
                if deficit_gap.negligible(*deficit_left) {
                    continue;
                }
                let moved = (*surplus_left).min(*deficit_left);
                suggestions.push(PossibleTransfer {
                    kind: PossibleTransferKind::Statement,
                    from_account_id: Some(surplus_gap.account_id.clone()),
                    to_account_id: Some(deficit_gap.account_id.clone()),
                    asset_id: surplus_gap.asset_id.clone(),
                    quantity: moved.normalize(),
                    date,
                    activity_id: None,
                    sale_date: None,
                    held_quantity: None,
                    statement_account_id: None,
                    statement_quantity: None,
                    app_quantity: None,
                    unit_cost: None,
                });
                *surplus_left -= moved;
                *deficit_left -= moved;
            }
        }

        for (gap, left) in surpluses {
            if !gap.negligible(left) {
                suggestions.push(one_sided(gap, left, date, true));
            }
        }
        for (gap, left) in deficits {
            if !gap.negligible(left) {
                suggestions.push(one_sided(gap, left, date, false));
            }
        }
    }
    suggestions
}

fn one_sided(gap: &StatementGap, left: Decimal, date: NaiveDate, out: bool) -> PossibleTransfer {
    PossibleTransfer {
        kind: PossibleTransferKind::Statement,
        from_account_id: out.then(|| gap.account_id.clone()),
        to_account_id: (!out).then(|| gap.account_id.clone()),
        asset_id: gap.asset_id.clone(),
        quantity: left.normalize(),
        date,
        activity_id: None,
        sale_date: None,
        held_quantity: None,
        statement_account_id: Some(gap.account_id.clone()),
        statement_quantity: Some(gap.statement_quantity.normalize()),
        app_quantity: Some(gap.app_quantity.normalize()),
        unit_cost: None,
    }
}

fn hash_of(parts: &[&str]) -> String {
    let mut hasher = DefaultHasher::new();
    for part in parts {
        part.hash(&mut hasher);
    }
    format!("{:x}", hasher.finish())
}

fn display_date(date: NaiveDate) -> String {
    date.format("%-d %b %Y").to_string()
}

/// One health issue per possible transfer, so each can be marked or
/// dismissed on its own. Dismissing ("Not a transfer") holds until its
/// accounts, share or quantity change.
pub fn build_possible_transfer_issues(
    suggestions: &[PossibleTransfer],
    accounts: &[TransferAccount],
    assets: &HashMap<String, TransferAsset>,
) -> Vec<HealthIssue> {
    let name = |id: &Option<String>| -> Option<String> {
        id.as_ref().map(|id| {
            accounts
                .iter()
                .find(|a| &a.id == id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| id.clone())
        })
    };
    suggestions
        .iter()
        .map(|s| {
            let asset = assets.get(&s.asset_id);
            let asset_label = asset
                .map(|a| a.label.clone())
                .unwrap_or_else(|| s.asset_id.clone());
            let from = name(&s.from_account_id);
            let to = name(&s.to_account_id);
            let quantity = s.quantity.normalize().to_string();
            let date = s.date.format("%Y-%m-%d").to_string();

            // Stable across runs: the sale, or the statement account, share
            // and date. The quantity and accounts go in the data hash.
            let identity = match s.kind {
                PossibleTransferKind::Sale => {
                    hash_of(&["sale", s.activity_id.as_deref().unwrap_or_default()])
                }
                PossibleTransferKind::Statement => hash_of(&[
                    "statement",
                    s.from_account_id.as_deref().unwrap_or_default(),
                    s.to_account_id.as_deref().unwrap_or_default(),
                    &s.asset_id,
                    &date,
                ]),
            };
            let data_hash = hash_of(&[
                &identity,
                s.from_account_id.as_deref().unwrap_or_default(),
                s.to_account_id.as_deref().unwrap_or_default(),
                &quantity,
            ]);

            let (title, message) = describe(s, from.as_deref(), to.as_deref(), &asset_label);

            let mut affected = Vec::new();
            if let Some(activity_id) = &s.activity_id {
                affected.push(AffectedItem::activity(
                    activity_id.clone(),
                    format!(
                        "{} sale on {}",
                        to.clone().unwrap_or_default(),
                        s.sale_date.map(display_date).unwrap_or_default()
                    ),
                ));
            }

            let payload = json!({
                "kind": s.kind,
                "fromAccountId": s.from_account_id,
                "toAccountId": s.to_account_id,
                "assetId": s.asset_id,
                "assetLabel": asset_label,
                "isin": asset.and_then(|a| a.isin.clone()),
                "quantity": quantity,
                "date": date,
                "activityId": s.activity_id,
                "saleDate": s.sale_date.map(|d| d.format("%Y-%m-%d").to_string()),
                "unitCost": s.unit_cost.map(|c| c.round_dp(4).normalize().to_string()),
            });

            let mut builder = HealthIssue::builder()
                .id(format!("{POSSIBLE_OWN_TRANSFER_CODE}:{identity}"))
                .severity(Severity::Warning)
                .category(HealthCategory::DataConsistency)
                .code(POSSIBLE_OWN_TRANSFER_CODE)
                .title(title)
                .message(message)
                .affected_count(0)
                .data_hash(data_hash)
                .fix_action(FixAction {
                    id: MARK_OWN_TRANSFER_ACTION.to_string(),
                    label: "Mark as transfer".to_string(),
                    payload,
                });
            if !affected.is_empty() {
                builder = builder.affected_items(affected);
            }
            if let Some(activity_id) = &s.activity_id {
                builder = builder.navigate_action(NavigateAction {
                    route: "/activities".to_string(),
                    query: Some(json!({ "activity": activity_id })),
                    label: "View the sale".to_string(),
                });
            }
            builder.build()
        })
        .collect()
}

fn describe(
    s: &PossibleTransfer,
    from: Option<&str>,
    to: Option<&str>,
    asset: &str,
) -> (String, String) {
    let quantity = s.quantity.normalize();
    const MARK: &str = "If you moved these shares between your own accounts, mark it as a \
        transfer: the shares keep their purchase date and cost for tax.";
    match (s.kind, from, to) {
        (PossibleTransferKind::Sale, Some(from), Some(to)) => {
            let held = s.held_quantity.unwrap_or_default();
            let held_text = if held.is_zero() {
                "held none".to_string()
            } else {
                format!("held only {held}")
            };
            (
                format!("Possible move from {from} to {to}: {quantity} {asset}"),
                format!(
                    "{to} sold {asset} on {} but {held_text}. {from} held {asset} the day before. {MARK}",
                    s.sale_date.map(display_date).unwrap_or_default(),
                ),
            )
        }
        (PossibleTransferKind::Statement, Some(from), Some(to)) => (
            format!("Possible move from {from} to {to}: {quantity} {asset}"),
            format!(
                "Your statement of {} shows {quantity} fewer {asset} in {from} and {quantity} more in {to} than the app. {MARK}",
                display_date(s.date),
            ),
        ),
        (_, Some(account), None) | (_, None, Some(account)) => {
            let statement = s.statement_quantity.unwrap_or_default();
            let app = s.app_quantity.unwrap_or_default();
            let hint = if from.is_some() {
                "If you moved them to another of your accounts, mark it as a transfer. Otherwise a sale may be missing."
            } else {
                "If they came from another of your accounts, mark it as a transfer. Otherwise a purchase may be missing."
            };
            (
                format!("{asset} in {account}: statement {statement}, app {app}"),
                format!(
                    "Your statement of {} shows {statement} {asset} in {account}, but the app holds {app} that day. {hint}",
                    display_date(s.date),
                ),
            )
        }
        _ => (
            format!("Possible move between your accounts: {quantity} {asset}"),
            MARK.to_string(),
        ),
    }
}

/// Sales that sold more than their account held: the purchase (or the ESOP
/// allotment, gift or inheritance the shares came from) is missing. Sales
/// with a possible-move flag are included too: their flag is shown only once
/// the move flag is gone ("Not a transfer"), see
/// [`hide_missing_purchases_behind_moves`].
pub fn missing_purchase_sales(sales: &[OversoldSale]) -> Vec<&OversoldSale> {
    sales
        .iter()
        .filter(|sale| sale.is_sale && sale.shortfall > tolerance())
        .collect()
}

fn payload_activity_id(issue: &HealthIssue) -> Option<&str> {
    issue
        .fix_action
        .as_ref()
        .and_then(|action| action.payload.get("activityId"))
        .and_then(|id| id.as_str())
}

/// Drops a sale's missing-purchase flag while its possible-move flag is still
/// shown, so the user first decides whether the shares were moved. Run after
/// dismissed issues are filtered out: dismissing the move ("Not a transfer")
/// brings the missing-purchase flag back.
pub fn hide_missing_purchases_behind_moves(issues: Vec<HealthIssue>) -> Vec<HealthIssue> {
    let moved: HashSet<String> = issues
        .iter()
        .filter(|issue| issue.code.as_deref() == Some(POSSIBLE_OWN_TRANSFER_CODE))
        .filter_map(|issue| payload_activity_id(issue).map(str::to_owned))
        .collect();
    issues
        .into_iter()
        .filter(|issue| {
            issue.code.as_deref() != Some(MISSING_PURCHASE_CODE)
                || payload_activity_id(issue).is_none_or(|id| !moved.contains(id))
        })
        .collect()
}

/// One health issue per sale with a missing purchase, with "Add the
/// purchase", which opens a prefilled form. Nothing is added by itself.
pub fn build_missing_purchase_issues(
    sales: &[&OversoldSale],
    accounts: &[TransferAccount],
    assets: &HashMap<String, TransferAsset>,
    isin_of: &dyn Fn(&str) -> Option<String>,
) -> Vec<HealthIssue> {
    sales
        .iter()
        .map(|sale| {
            let account = accounts
                .iter()
                .find(|a| a.id == sale.account_id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| sale.account_id.clone());
            let asset = assets
                .get(&sale.asset_id)
                .map(|a| a.label.clone())
                .unwrap_or_else(|| sale.asset_id.clone());
            let missing = sale.shortfall.normalize();
            let sold = sale.quantity.normalize();
            let held = (sale.quantity - sale.shortfall)
                .max(Decimal::ZERO)
                .normalize();
            let held_text = if held.is_zero() {
                "held none".to_string()
            } else {
                format!("held only {held}")
            };
            let identity = hash_of(&["missing_purchase", &sale.activity_id]);
            let data_hash = hash_of(&[&identity, &missing.to_string()]);
            let day_before = sale.date.pred_opt().unwrap_or(sale.date);
            let payload = json!({
                "accountId": sale.account_id,
                "assetId": sale.asset_id,
                "assetLabel": asset,
                "isin": isin_of(&sale.asset_id),
                "quantity": missing.to_string(),
                "saleQuantity": sold.to_string(),
                "saleDate": sale.date.format("%Y-%m-%d").to_string(),
                "date": day_before.format("%Y-%m-%d").to_string(),
                "activityId": sale.activity_id,
            });
            HealthIssue::builder()
                .id(format!("{MISSING_PURCHASE_CODE}:{identity}"))
                .severity(Severity::Warning)
                .category(HealthCategory::DataConsistency)
                .code(MISSING_PURCHASE_CODE)
                .title(format!(
                    "No purchase for {missing} {asset} sold in {account} on {}",
                    display_date(sale.date)
                ))
                .message(format!(
                    "{account} sold {sold} {asset} on {} but {held_text}. Add the purchase (or \
                     the ESOP allotment, gift or inheritance the shares came from) so the sale \
                     has a cost and purchase date for tax. If the shares came from another demat \
                     account of yours, such as an old or closed one, record a transfer from it \
                     instead.",
                    display_date(sale.date)
                ))
                .affected_count(0)
                .affected_items(vec![AffectedItem::activity(
                    sale.activity_id.clone(),
                    format!("{account} sale on {}", display_date(sale.date)),
                )])
                .data_hash(data_hash)
                .fix_action(FixAction {
                    id: ADD_MISSING_PURCHASE_ACTION.to_string(),
                    label: "Add the purchase".to_string(),
                    payload,
                })
                .navigate_action(NavigateAction {
                    route: "/activities".to_string(),
                    query: Some(json!({ "activity": sale.activity_id })),
                    label: "View the sale".to_string(),
                })
                .build()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
    }

    fn accounts() -> Vec<TransferAccount> {
        ["broker-a", "broker-b", "broker-c"]
            .iter()
            .map(|id| TransferAccount {
                id: id.to_string(),
                name: id.to_uppercase(),
            })
            .collect()
    }

    fn sale(account: &str, quantity: Decimal, shortfall: Decimal) -> OversoldSale {
        OversoldSale {
            activity_id: format!("sell-{account}"),
            account_id: account.to_string(),
            asset_id: "SHARE-X".to_string(),
            date: day(2025, 3, 12),
            shortfall,
            quantity,
            is_sale: true,
        }
    }

    #[test]
    fn share_keys_join_isins_of_one_share() {
        assert_eq!(share_key("ine000a01020"), "INE000A01");
        assert_eq!(share_key("INE000A01038"), "INE000A01");
        assert_eq!(share_key("INF000A01AB1"), "INF000A01AB1");
        assert_eq!(share_key("INE000A08AB1"), "INE000A08AB1");
    }

    #[test]
    fn held_units_are_read_from_the_engine_message() {
        assert_eq!(
            held_units_from_message(
                "SELL of 15 X with only 5 held; the 10 units beyond the position have no lot"
            ),
            dec!(5)
        );
        assert_eq!(
            held_units_from_message("SELL of non-existent position X; cash effect only"),
            Decimal::ZERO
        );
    }

    #[test]
    fn an_oversold_sale_proposes_the_account_that_held_the_share() {
        let sales = vec![sale("broker-b", dec!(15), dec!(15))];
        let mut held = |account: &str, _asset: &str, on: NaiveDate| {
            assert_eq!(on, day(2025, 3, 11), "looks at the day before the sale");
            match account {
                "broker-a" => Some(HeldPosition {
                    quantity: dec!(20),
                    average_cost: dec!(250.5),
                }),
                "broker-c" => Some(HeldPosition {
                    quantity: dec!(3),
                    average_cost: dec!(100),
                }),
                _ => None,
            }
        };
        let found = suggest_from_oversold_sales(&sales, &accounts(), &mut held);
        assert_eq!(found.len(), 1);
        let s = &found[0];
        assert_eq!(s.from_account_id.as_deref(), Some("broker-a"));
        assert_eq!(s.to_account_id.as_deref(), Some("broker-b"));
        assert_eq!(s.quantity, dec!(15));
        assert_eq!(s.date, day(2025, 3, 11));
        assert_eq!(s.held_quantity, Some(dec!(0)));
        assert_eq!(s.unit_cost, Some(dec!(250.5)));
    }

    #[test]
    fn the_proposed_quantity_is_capped_at_what_the_source_held() {
        let sales = vec![sale("broker-b", dec!(15), dec!(10))];
        let mut held = |account: &str, _: &str, _: NaiveDate| {
            (account == "broker-a").then_some(HeldPosition {
                quantity: dec!(4),
                average_cost: Decimal::ZERO,
            })
        };
        let found = suggest_from_oversold_sales(&sales, &accounts(), &mut held);
        assert_eq!(found[0].quantity, dec!(4));
        assert_eq!(found[0].held_quantity, Some(dec!(5)));
        assert_eq!(found[0].unit_cost, None);
    }

    #[test]
    fn no_flag_when_no_other_account_held_the_share() {
        let sales = vec![sale("broker-b", dec!(15), dec!(15))];
        let mut held = |_: &str, _: &str, _: NaiveDate| None;
        assert!(suggest_from_oversold_sales(&sales, &accounts(), &mut held).is_empty());
    }

    fn gap(account: &str, statement: Decimal, app: Decimal) -> StatementGap {
        StatementGap {
            account_id: account.to_string(),
            asset_id: "SHARE-X".to_string(),
            share_key: "INE000A01".to_string(),
            statement_date: day(2026, 11, 30),
            statement_quantity: statement,
            app_quantity: app,
            whole_units: true,
        }
    }

    #[test]
    fn a_surplus_and_a_deficit_of_one_share_pair_into_a_move() {
        let gaps = vec![
            gap("broker-a", dec!(0), dec!(29)),
            gap("broker-b", dec!(29), dec!(0)),
        ];
        let found = suggest_from_statement_gaps(&gaps, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].from_account_id.as_deref(), Some("broker-a"));
        assert_eq!(found[0].to_account_id.as_deref(), Some("broker-b"));
        assert_eq!(found[0].quantity, dec!(29));
    }

    #[test]
    fn an_unpaired_difference_is_flagged_with_the_other_side_open() {
        let gaps = vec![
            gap("broker-a", dec!(0), dec!(29)),
            gap("broker-b", dec!(10), dec!(0)),
        ];
        let found = suggest_from_statement_gaps(&gaps, &[]);
        // 10 move A -> B, 19 more left A for an unknown account.
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].quantity, dec!(10));
        assert_eq!(found[1].from_account_id.as_deref(), Some("broker-a"));
        assert_eq!(found[1].to_account_id, None);
        assert_eq!(found[1].quantity, dec!(19));
        assert_eq!(found[1].app_quantity, Some(dec!(29)));
    }

    fn explained(account: &str, quantity: Decimal) -> ExplainedMove {
        ExplainedMove {
            account_id: account.to_string(),
            share_key: "INE000A01".to_string(),
            quantity,
            date: day(2025, 3, 11),
        }
    }

    #[test]
    fn a_surplus_an_oversold_sale_explains_is_not_flagged_twice() {
        let gaps = vec![gap("broker-a", dec!(0), dec!(15))];
        assert!(suggest_from_statement_gaps(&gaps, &[explained("broker-a", dec!(15))]).is_empty());
    }

    #[test]
    fn an_explained_surplus_is_not_paired_with_another_deficit() {
        // A sale flag already moves A's 15 to B; C's statement shows 15 more
        // than the app. A's 15 must not be offered to C as well.
        let gaps = vec![
            gap("broker-a", dec!(0), dec!(15)),
            gap("broker-c", dec!(15), dec!(0)),
        ];
        let found = suggest_from_statement_gaps(&gaps, &[explained("broker-a", dec!(15))]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].from_account_id, None);
        assert_eq!(found[0].to_account_id.as_deref(), Some("broker-c"));
    }

    #[test]
    fn only_the_explained_part_of_a_surplus_is_taken_off() {
        let gaps = vec![
            gap("broker-a", dec!(0), dec!(20)),
            gap("broker-c", dec!(5), dec!(0)),
        ];
        let found = suggest_from_statement_gaps(&gaps, &[explained("broker-a", dec!(15))]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].from_account_id.as_deref(), Some("broker-a"));
        assert_eq!(found[0].to_account_id.as_deref(), Some("broker-c"));
        assert_eq!(found[0].quantity, dec!(5));
    }

    #[test]
    fn a_sale_no_account_could_supply_is_missing_its_purchase() {
        let supplied = sale("broker-b", dec!(15), dec!(15));
        let mut unsupplied = sale("broker-c", dec!(10), dec!(6));
        unsupplied.activity_id = "sell-c".to_string();
        let mut transfer_out = sale("broker-c", dec!(3), dec!(3));
        transfer_out.activity_id = "out-c".to_string();
        transfer_out.is_sale = false;
        let sales = vec![supplied, unsupplied, transfer_out];
        let mut held = |account: &str, _: &str, _: NaiveDate| {
            (account == "broker-a").then_some(HeldPosition {
                quantity: dec!(20),
                average_cost: dec!(1),
            })
        };
        // broker-a can supply anyone but itself: make broker-c's sale
        // unsupplied by asking only about broker-b's.
        let moves = suggest_from_oversold_sales(&sales[..1], &accounts(), &mut held);
        assert_eq!(moves.len(), 1);
        // Every oversold sale gets a missing-purchase flag, the moved one too.
        let missing = missing_purchase_sales(&sales);
        assert_eq!(missing.len(), 2);

        let mut assets = HashMap::new();
        assets.insert(
            "SHARE-X".to_string(),
            TransferAsset {
                id: "SHARE-X".to_string(),
                label: "EXAMPLE".to_string(),
                isin: None,
            },
        );
        let isin = |_: &str| Some("INE000A01020".to_string());
        let missing_issues = build_missing_purchase_issues(&missing, &accounts(), &assets, &isin);
        let move_issues = build_possible_transfer_issues(&moves, &accounts(), &assets);
        let mut all = missing_issues.clone();
        all.extend(move_issues.clone());
        // While the move flag shows, the moved sale's missing-purchase flag
        // waits behind it.
        let shown = hide_missing_purchases_behind_moves(all);
        let shown_missing: Vec<&HealthIssue> = shown
            .iter()
            .filter(|i| i.code.as_deref() == Some(MISSING_PURCHASE_CODE))
            .collect();
        assert_eq!(shown_missing.len(), 1);
        // "Not a transfer" dismisses the move flag: the sale's flag returns.
        let after_dismiss = hide_missing_purchases_behind_moves(missing_issues.clone());
        assert_eq!(after_dismiss.len(), 2);

        let issue = shown_missing[0];
        assert_eq!(issue.code.as_deref(), Some(MISSING_PURCHASE_CODE));
        assert_eq!(
            issue.title,
            "No purchase for 6 EXAMPLE sold in BROKER-C on 12 Mar 2025"
        );
        assert!(issue.message.contains("held only 4"));
        let action = issue.fix_action.as_ref().expect("add the purchase");
        assert_eq!(action.id, ADD_MISSING_PURCHASE_ACTION);
        assert_eq!(action.payload["quantity"], "6");
        assert_eq!(action.payload["saleDate"], "2025-03-12");
        assert_eq!(action.payload["date"], "2025-03-11");
        assert_eq!(action.payload["isin"], "INE000A01020");
    }

    #[test]
    fn matching_balances_raise_nothing() {
        let gaps = vec![gap("broker-a", dec!(29), dec!(29.0001))];
        assert!(suggest_from_statement_gaps(&gaps, &[]).is_empty());
    }

    #[test]
    fn a_fraction_of_a_share_is_not_flagged() {
        // A bonus fraction the app still holds, and dividend units only the
        // statement shows.
        let gaps = vec![
            gap("broker-a", dec!(20), dec!(20.5)),
            gap("broker-b", dec!(0.25), dec!(0)),
        ];
        assert!(suggest_from_statement_gaps(&gaps, &[]).is_empty());
        let whole = vec![gap("broker-a", dec!(20), dec!(21))];
        assert_eq!(suggest_from_statement_gaps(&whole, &[]).len(), 1);
    }

    #[test]
    fn a_fraction_left_after_pairing_is_not_flagged_or_moved() {
        let gaps = vec![
            gap("broker-a", dec!(0), dec!(10.5)),
            gap("broker-b", dec!(10), dec!(0)),
            gap("broker-c", dec!(3), dec!(0)),
        ];
        let found = suggest_from_statement_gaps(&gaps, &[]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].quantity, dec!(10));
        assert_eq!(found[1].to_account_id.as_deref(), Some("broker-c"));
        assert_eq!(found[1].from_account_id, None);
    }

    #[test]
    fn only_shares_and_etfs_are_held_in_whole_units() {
        let mut units = gap("funds", dec!(12.345), dec!(12.5));
        units.whole_units = false;
        assert_eq!(suggest_from_statement_gaps(&[units], &[]).len(), 1);
        assert!(trades_in_whole_units("ine000a01020", []));
        assert!(trades_in_whole_units(
            "INF000A01AA1",
            ["Example Liquid BeES"]
        ));
        assert!(trades_in_whole_units(
            "INF000A01AA1",
            ["", "Example Nifty ETF"]
        ));
        assert!(!trades_in_whole_units(
            "INF000A01AA1",
            ["Example Flexi Cap Fund"]
        ));
        assert!(!trades_in_whole_units(
            "INF000A01AA1",
            ["Example Gold ETF FoF"]
        ));
        assert!(!trades_in_whole_units(
            "",
            ["EXAMPLE PENSION FUND SCHEME E"]
        ));
    }

    #[test]
    fn newer_statements_replace_older_ones_per_account() {
        let statement =
            |account: &str, date: NaiveDate, quantity: Decimal| AccountStatementBalances {
                account_id: account.to_string(),
                statement_date: date,
                balances: vec![StatementBalance {
                    isin: "INE000A01020".to_string(),
                    name: "Example Ltd".to_string(),
                    quantity,
                }],
            };
        let stored = vec![
            statement("broker-a", day(2026, 10, 31), dec!(1)),
            statement("broker-b", day(2026, 11, 30), dec!(2)),
        ];
        let merged = merge_statement_balances(
            stored,
            vec![
                statement("broker-a", day(2026, 11, 30), dec!(3)),
                statement("broker-b", day(2026, 10, 31), dec!(4)),
            ],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].balances[0].quantity, dec!(3));
        assert_eq!(merged[1].balances[0].quantity, dec!(2));
        let json = serde_json::to_string(&merged).expect("serializes");
        assert_eq!(parse_statement_balances(Some(&json)), merged);
        assert!(parse_statement_balances(Some("not json")).is_empty());
    }

    #[test]
    fn each_flag_is_its_own_issue_with_a_mark_as_transfer_action() {
        let sales = vec![sale("broker-b", dec!(15), dec!(15))];
        let mut held = |account: &str, _: &str, _: NaiveDate| {
            (account == "broker-a").then_some(HeldPosition {
                quantity: dec!(20),
                average_cost: dec!(10),
            })
        };
        let found = suggest_from_oversold_sales(&sales, &accounts(), &mut held);
        let mut assets = HashMap::new();
        assets.insert(
            "SHARE-X".to_string(),
            TransferAsset {
                id: "SHARE-X".to_string(),
                label: "EXAMPLE".to_string(),
                isin: None,
            },
        );
        let issues = build_possible_transfer_issues(&found, &accounts(), &assets);
        assert_eq!(issues.len(), 1);
        let issue = &issues[0];
        assert_eq!(issue.code.as_deref(), Some(POSSIBLE_OWN_TRANSFER_CODE));
        assert_eq!(
            issue.title,
            "Possible move from BROKER-A to BROKER-B: 15 EXAMPLE"
        );
        let action = issue.fix_action.as_ref().expect("mark as transfer");
        assert_eq!(action.id, MARK_OWN_TRANSFER_ACTION);
        assert_eq!(action.payload["fromAccountId"], "broker-a");
        assert_eq!(action.payload["toAccountId"], "broker-b");
        assert_eq!(action.payload["quantity"], "15");
        assert_eq!(action.payload["date"], "2025-03-11");
        assert_eq!(action.payload["saleDate"], "2025-03-12");
        // Same sale, same id across runs.
        let again = build_possible_transfer_issues(&found, &accounts(), &assets);
        assert_eq!(again[0].id, issue.id);
        assert_eq!(again[0].data_hash, issue.data_hash);
    }
}
