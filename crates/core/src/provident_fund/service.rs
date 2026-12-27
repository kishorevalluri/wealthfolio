//! Keeps each EPF and PPF account's "interest earned so far" up to date.
//!
//! The estimates are ordinary INTEREST activities marked with
//! [`PF_ESTIMATE_SOURCE`], so balances, net worth, performance and income
//! include them with no special casing. A refresh works out what the
//! account should carry today and swaps in only what changed: a row whose
//! year or amount moved is replaced, a year whose real interest arrived loses
//! its estimate. Running it again with nothing new writes nothing, so the
//! activity-change event its own writes raise ends there.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::NaiveDate;
use log::{debug, warn};
use rust_decimal::Decimal;
use serde_json::json;

use crate::accounts::{account_types, Account, AccountServiceTrait, TrackingMode};
use crate::activities::{
    Activity, ActivityBulkMutationRequest, ActivityServiceTrait, ActivityStatus, NewActivity,
    ACTIVITY_TYPE_DEPOSIT, ACTIVITY_TYPE_DIVIDEND, ACTIVITY_TYPE_FEE, ACTIVITY_TYPE_INTEREST,
    ACTIVITY_TYPE_TAX, ACTIVITY_TYPE_TRANSFER_IN, ACTIVITY_TYPE_TRANSFER_OUT,
    ACTIVITY_TYPE_WITHDRAWAL,
};
use crate::errors::Result;
use crate::events::DomainEvent;
use crate::settings::SettingsServiceTrait;
use crate::utils::time_utils::{parse_user_timezone_or_default, user_today};

use super::interest::{
    estimate_uncredited_interest, CashMovement, InterestEstimate, ProvidentFundKind,
};
use super::rates::fy_end;

/// `source_system` of the estimated-interest rows this service owns.
pub const PF_ESTIMATE_SOURCE: &str = "PF_INTEREST_ESTIMATE";

pub fn provident_fund_kind(account_type: &str) -> Option<ProvidentFundKind> {
    match account_type {
        account_types::EPF => Some(ProvidentFundKind::Epf),
        account_types::PPF => Some(ProvidentFundKind::Ppf),
        _ => None,
    }
}

/// An estimate row this service still owns. Once the user edits one (say,
/// to type in the passbook figure) it is theirs: it counts as real interest
/// and is never replaced.
pub fn is_interest_estimate(activity: &Activity) -> bool {
    activity.source_system.as_deref() == Some(PF_ESTIMATE_SOURCE) && !activity.is_user_modified
}

/// Accounts that carry estimates: EPF/PPF, not archived, not holdings mode
/// (whose cash comes from snapshots).
fn carries_estimates(account: &Account) -> Option<ProvidentFundKind> {
    if account.is_archived || account.tracking_mode == TrackingMode::Holdings {
        return None;
    }
    provident_fund_kind(&account.account_type)
}

/// One refresh at a time in this process: the event worker and the timer
/// would otherwise both create the same new estimate.
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The account's cash movements, leaving out estimates and rows that
/// aren't posted.
fn cash_movements(activities: &[Activity], tz: chrono_tz::Tz) -> Vec<CashMovement> {
    activities
        .iter()
        .filter(|a| a.is_posted() && !is_interest_estimate(a))
        .filter_map(|a| {
            let amount = a.amt();
            let fee = a.fee_amt();
            let signed = match a.effective_type() {
                ACTIVITY_TYPE_DEPOSIT
                | ACTIVITY_TYPE_TRANSFER_IN
                | ACTIVITY_TYPE_INTEREST
                | ACTIVITY_TYPE_DIVIDEND => amount - fee,
                ACTIVITY_TYPE_WITHDRAWAL | ACTIVITY_TYPE_TRANSFER_OUT => -(amount + fee),
                ACTIVITY_TYPE_FEE | ACTIVITY_TYPE_TAX => {
                    -(if amount > Decimal::ZERO { amount } else { fee })
                }
                _ => return None,
            };
            Some(CashMovement {
                date: a.activity_date.with_timezone(&tz).date_naive(),
                amount: signed,
                is_interest: a.effective_type() == ACTIVITY_TYPE_INTEREST,
            })
        })
        .collect()
}

/// The estimate's key, kept in its metadata (activity ids are assigned on
/// save): a row whose year, date or amount changes gets a new key.
fn estimate_key(account_id: &str, estimate: &InterestEstimate) -> String {
    format!(
        "pf-estimate-{}-{}-{}-{}",
        account_id,
        estimate.fy_start_year,
        estimate.date.format("%Y%m%d"),
        estimate.amount.normalize()
    )
}

fn saved_estimate_key(activity: &Activity) -> String {
    activity
        .metadata
        .as_ref()
        .and_then(|m| m.get("providentFundEstimate"))
        .and_then(|e| e.get("key"))
        .and_then(|k| k.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("unkeyed-{}", activity.id))
}

fn fy_label(fy: i32) -> String {
    format!("FY {}-{:02}", fy, (fy + 1) % 100)
}

fn estimate_note(kind: ProvidentFundKind, estimate: &InterestEstimate) -> String {
    let scheme = match kind {
        ProvidentFundKind::Epf => "EPF",
        ProvidentFundKind::Ppf => "PPF",
    };
    let rate = if estimate.rate_declared {
        format!("{}%", estimate.rate_pct.normalize())
    } else {
        format!(
            "{}% (latest official rate; this year's isn't announced yet)",
            estimate.rate_pct.normalize()
        )
    };
    let period = if estimate.year_to_date {
        format!(
            "{} so far, up to {}",
            fy_label(estimate.fy_start_year),
            estimate.date.format("%d %b %Y")
        )
    } else {
        fy_label(estimate.fy_start_year)
    };
    format!(
        "Estimated {scheme} interest for {period} at {rate}. Interest is credited once a year \
         on 31 March ({}); this estimate is replaced when a statement shows the real figure.",
        fy_end(estimate.fy_start_year).format("%d %b %Y")
    )
}

fn new_estimate(
    account: &Account,
    kind: ProvidentFundKind,
    estimate: &InterestEstimate,
) -> NewActivity {
    NewActivity {
        id: None,
        account_id: account.id.clone(),
        asset: None,
        activity_type: ACTIVITY_TYPE_INTEREST.to_string(),
        subtype: None,
        activity_date: estimate.date.format("%Y-%m-%d").to_string(),
        quantity: None,
        unit_price: None,
        currency: account.currency.clone(),
        fee: None,
        tax: None,
        amount: Some(estimate.amount),
        status: Some(ActivityStatus::Posted),
        notes: Some(estimate_note(kind, estimate)),
        fx_rate: None,
        metadata: Some(
            json!({
                "providentFundEstimate": {
                    "key": estimate_key(&account.id, estimate),
                    "fyStartYear": estimate.fy_start_year,
                    "ratePct": estimate.rate_pct.normalize().to_string(),
                    "rateDeclared": estimate.rate_declared,
                    "yearToDate": estimate.year_to_date,
                }
            })
            .to_string(),
        ),
        needs_review: Some(false),
        source_system: Some(PF_ESTIMATE_SOURCE.to_string()),
        source_record_id: None,
        source_group_id: None,
        idempotency_key: None,
        import_run_id: None,
    }
}

/// What a refresh changes in one account: rows to add and ids to remove.
#[derive(Debug, Default)]
pub struct EstimatePlan {
    pub creates: Vec<NewActivity>,
    pub delete_ids: Vec<String>,
}

/// Compares the estimates an account should carry on `today` with the ones
/// it has.
pub fn plan_estimates(
    account: &Account,
    activities: &[Activity],
    today: NaiveDate,
    tz: chrono_tz::Tz,
) -> EstimatePlan {
    // Estimate key → activity ids. Extra rows with one key (a duplicate) and
    // rows without a key are removed.
    let mut existing: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for a in activities.iter().filter(|a| is_interest_estimate(a)) {
        existing
            .entry(saved_estimate_key(a))
            .or_default()
            .push(a.id.clone());
    }
    let Some(kind) = carries_estimates(account) else {
        return EstimatePlan {
            creates: Vec::new(),
            delete_ids: existing.into_values().flatten().collect(),
        };
    };
    let wanted: BTreeMap<String, InterestEstimate> =
        estimate_uncredited_interest(kind, &cash_movements(activities, tz), today)
            .into_iter()
            .map(|e| (estimate_key(&account.id, &e), e))
            .collect();
    let mut delete_ids = Vec::new();
    for (key, ids) in existing.iter() {
        let keep = usize::from(wanted.contains_key(key));
        delete_ids.extend(ids.iter().skip(keep).cloned());
    }
    EstimatePlan {
        creates: wanted
            .iter()
            .filter(|(key, _)| !existing.contains_key(*key))
            .map(|(_, e)| new_estimate(account, kind, e))
            .collect(),
        delete_ids,
    }
}

pub struct ProvidentFundService {
    account_service: Arc<dyn AccountServiceTrait>,
    activity_service: Arc<dyn ActivityServiceTrait>,
}

impl ProvidentFundService {
    pub fn new(
        account_service: Arc<dyn AccountServiceTrait>,
        activity_service: Arc<dyn ActivityServiceTrait>,
    ) -> Self {
        Self {
            account_service,
            activity_service,
        }
    }

    /// Brings the estimates of every EPF and PPF account (or of
    /// `account_ids` only) up to date. Returns how many rows changed.
    pub async fn refresh_estimates(
        &self,
        account_ids: Option<&[String]>,
        timezone: &str,
    ) -> Result<usize> {
        let _one_at_a_time = REFRESH_LOCK.lock().await;
        let tz = parse_user_timezone_or_default(timezone);
        let today = user_today(tz);
        // Every account in scope, archived ones too: one that stopped being
        // EPF/PPF (or was archived, or moved to holdings mode) loses its
        // estimates.
        let accounts: Vec<Account> = self
            .account_service
            .get_all_accounts()?
            .into_iter()
            .filter(|a| account_ids.is_none_or(|ids| ids.contains(&a.id)))
            .collect();
        let mut changed = 0;
        for account in accounts {
            let activities = self
                .activity_service
                .get_activities_by_account_id(&account.id)?;
            let plan = plan_estimates(&account, &activities, today, tz);
            if plan.creates.is_empty() && plan.delete_ids.is_empty() {
                continue;
            }
            let count = plan.creates.len() + plan.delete_ids.len();
            let result = self
                .activity_service
                .bulk_mutate_activities(ActivityBulkMutationRequest {
                    creates: plan.creates,
                    updates: Vec::new(),
                    delete_ids: plan.delete_ids,
                })
                .await?;
            for error in &result.errors {
                warn!(
                    "Provident fund interest estimate not saved: {}",
                    error.message
                );
            }
            changed += count - result.errors.len().min(count);
        }
        debug!("Provident fund interest estimates refreshed: {changed} row(s) changed");
        Ok(changed)
    }
}

impl ProvidentFundService {
    /// Refreshes the estimates of the accounts whose activities, type,
    /// archive state or tracking mode changed in `events`. Errors are logged, never returned: an estimate must not
    /// hold up the rest of the event batch.
    pub async fn refresh_after_events(&self, events: &[DomainEvent], timezone: &str) {
        let account_ids: BTreeSet<String> = events
            .iter()
            .flat_map(|event| match event {
                DomainEvent::ActivitiesChanged { account_ids, .. }
                | DomainEvent::AccountsChanged { account_ids, .. } => account_ids.clone(),
                DomainEvent::TrackingModeChanged { account_id, .. } => vec![account_id.clone()],
                _ => Vec::new(),
            })
            .collect();
        if account_ids.is_empty() {
            return;
        }
        let ids: Vec<String> = account_ids.into_iter().collect();
        if let Err(err) = self.refresh_estimates(Some(&ids), timezone).await {
            warn!("Provident fund interest estimates not refreshed: {err}");
        }
    }
}

/// Refreshes the estimates now and then every `interval`, so a new month
/// shows up without any activity changing. Never panics.
pub async fn run_periodic_estimate_refresh(
    service: Arc<ProvidentFundService>,
    settings_service: Arc<dyn SettingsServiceTrait>,
    initial_delay: std::time::Duration,
    interval: std::time::Duration,
) {
    tokio::time::sleep(initial_delay).await;
    loop {
        let timezone = settings_service
            .get_settings()
            .map(|settings| settings.timezone)
            .unwrap_or_default();
        if let Err(err) = service.refresh_estimates(None, &timezone).await {
            warn!("Provident fund interest estimates not refreshed: {err}");
        }
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use rust_decimal_macros::dec;

    fn account(account_type: &str) -> Account {
        Account {
            id: "acc-pf".into(),
            name: "Provident fund".into(),
            account_type: account_type.into(),
            currency: "INR".into(),
            is_active: true,
            ..Account::default()
        }
    }

    fn activity(id: &str, kind: &str, date: (i32, u32, u32), amount: Decimal) -> Activity {
        let now = Utc::now();
        Activity {
            id: id.into(),
            account_id: "acc-pf".into(),
            asset_id: None,
            activity_type: kind.into(),
            activity_type_override: None,
            source_type: None,
            subtype: None,
            status: ActivityStatus::Posted,
            activity_date: Utc
                .with_ymd_and_hms(date.0, date.1, date.2, 0, 0, 0)
                .unwrap(),
            settlement_date: None,
            quantity: None,
            unit_price: None,
            amount: Some(amount),
            fee: None,
            tax: None,
            currency: "INR".into(),
            fx_rate: None,
            notes: None,
            metadata: None,
            source_system: None,
            source_record_id: None,
            source_group_id: None,
            idempotency_key: None,
            import_run_id: None,
            is_user_modified: false,
            needs_review: false,
            created_at: now,
            updated_at: now,
        }
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    const TZ: chrono_tz::Tz = chrono_tz::Asia::Kolkata;

    #[test]
    fn plans_an_estimate_for_a_new_ppf_deposit() {
        let acc = account(account_types::PPF);
        let rows = [activity("dep", "DEPOSIT", (2025, 4, 2), dec!(150000))];
        let plan = plan_estimates(&acc, &rows, d(2026, 4, 3), TZ);
        assert_eq!(plan.creates.len(), 1);
        assert!(plan.delete_ids.is_empty());
        let row = &plan.creates[0];
        assert_eq!(row.activity_type, "INTEREST");
        assert_eq!(row.activity_date, "2026-03-31");
        assert_eq!(row.amount, Some(dec!(10650)));
        assert_eq!(row.source_system.as_deref(), Some(PF_ESTIMATE_SOURCE));
        assert!(row.notes.as_deref().unwrap().contains("FY 2025-26"));
    }

    #[test]
    fn unchanged_estimate_plans_nothing_and_real_interest_replaces_it() {
        let acc = account(account_types::PPF);
        let deposit = activity("dep", "DEPOSIT", (2025, 4, 2), dec!(150000));
        let first = plan_estimates(&acc, std::slice::from_ref(&deposit), d(2026, 4, 3), TZ);
        let mut estimate = activity("saved-estimate", "INTEREST", (2026, 3, 31), dec!(10650));
        estimate.source_system = Some(PF_ESTIMATE_SOURCE.into());
        estimate.metadata = first.creates[0]
            .metadata
            .as_deref()
            .map(|m| serde_json::from_str(m).unwrap());

        let again = plan_estimates(
            &acc,
            &[deposit.clone(), estimate.clone()],
            d(2026, 4, 3),
            TZ,
        );
        assert!(again.creates.is_empty() && again.delete_ids.is_empty());

        let real = activity("real", "INTEREST", (2026, 3, 31), dec!(10650));
        let after = plan_estimates(&acc, &[deposit, estimate.clone(), real], d(2026, 4, 3), TZ);
        assert!(after.creates.is_empty());
        assert_eq!(after.delete_ids, vec![estimate.id]);
    }

    #[test]
    fn estimates_ignore_their_own_rows_when_working_out_the_balance() {
        let acc = account(account_types::EPF);
        let deposit = activity("dep", "DEPOSIT", (2025, 4, 15), dec!(10000));
        let mut stale = activity("pf-estimate-old", "INTEREST", (2026, 2, 28), dec!(600));
        stale.source_system = Some(PF_ESTIMATE_SOURCE.into());
        let plan = plan_estimates(&acc, &[deposit, stale], d(2026, 4, 10), TZ);
        assert_eq!(plan.delete_ids, vec!["pf-estimate-old".to_string()]);
        assert_eq!(plan.creates[0].amount, Some(dec!(756)));
    }

    fn estimate_row(id: &str, key_from: &NewActivity) -> Activity {
        let mut row = activity(id, "INTEREST", (2026, 3, 31), key_from.amount.unwrap());
        row.source_system = Some(PF_ESTIMATE_SOURCE.into());
        row.metadata = key_from
            .metadata
            .as_deref()
            .map(|m| serde_json::from_str(m).unwrap());
        row
    }

    #[test]
    fn a_duplicate_estimate_is_removed() {
        let acc = account(account_types::PPF);
        let deposit = activity("dep", "DEPOSIT", (2025, 4, 2), dec!(150000));
        let first = plan_estimates(&acc, std::slice::from_ref(&deposit), d(2026, 4, 3), TZ);
        let a = estimate_row("est-a", &first.creates[0]);
        let b = estimate_row("est-b", &first.creates[0]);
        let plan = plan_estimates(&acc, &[deposit, a, b], d(2026, 4, 3), TZ);
        assert!(plan.creates.is_empty());
        assert_eq!(plan.delete_ids, vec!["est-b".to_string()]);
    }

    #[test]
    fn an_estimate_the_user_edited_counts_as_real_interest() {
        let acc = account(account_types::PPF);
        let deposit = activity("dep", "DEPOSIT", (2025, 4, 2), dec!(150000));
        let first = plan_estimates(&acc, std::slice::from_ref(&deposit), d(2026, 4, 3), TZ);
        let mut edited = estimate_row("est-edited", &first.creates[0]);
        edited.amount = Some(dec!(10600));
        edited.is_user_modified = true;
        // A new deposit changes the running year, never the edited row.
        let later = activity("dep2", "DEPOSIT", (2026, 4, 2), dec!(1000));
        let plan = plan_estimates(&acc, &[deposit, edited, later], d(2026, 5, 3), TZ);
        assert!(plan.delete_ids.is_empty());
        assert_eq!(plan.creates.len(), 1);
        assert_eq!(plan.creates[0].activity_date, "2026-04-30");
    }

    #[test]
    fn archived_or_holdings_accounts_lose_their_estimates() {
        let deposit = activity("dep", "DEPOSIT", (2025, 4, 2), dec!(150000));
        let first = plan_estimates(
            &account(account_types::PPF),
            std::slice::from_ref(&deposit),
            d(2026, 4, 3),
            TZ,
        );
        let est = estimate_row("est", &first.creates[0]);
        let mut archived = account(account_types::PPF);
        archived.is_archived = true;
        let mut holdings = account(account_types::PPF);
        holdings.tracking_mode = TrackingMode::Holdings;
        for acc in [archived, holdings] {
            let plan = plan_estimates(&acc, &[deposit.clone(), est.clone()], d(2026, 4, 3), TZ);
            assert!(plan.creates.is_empty());
            assert_eq!(plan.delete_ids, vec!["est".to_string()]);
        }
    }

    #[test]
    fn non_provident_accounts_lose_any_estimates() {
        let acc = account(account_types::CASH);
        let mut stale = activity("pf-estimate-x", "INTEREST", (2026, 3, 31), dec!(10));
        stale.source_system = Some(PF_ESTIMATE_SOURCE.into());
        let plan = plan_estimates(&acc, &[stale], d(2026, 4, 10), TZ);
        assert_eq!(plan.delete_ids, vec!["pf-estimate-x".to_string()]);
    }
}
