//! Corporate actions published by the exchange (NSE) for the shares an account
//! holds: bonuses and splits that fell while the shares were held, proposed as
//! activities for the user to add, and other actions (demergers, mergers) that
//! need the user's input, flagged for review.
//!
//! [`propose_corporate_actions`] is pure: it reads accounts, assets,
//! activities and the exchange's announcements. [`NseClient`] fetches the
//! announcements from NSE's website.

mod bonus_check;
mod known_events;
mod nse;
mod proposals;

pub use known_events::{
    merger_for, rename_for, KnownMerger, KnownRename, KNOWN_MERGERS, KNOWN_RENAMES,
};

pub use bonus_check::{confirmed_bonus_credits, FreeCredit};
pub use nse::{NseClient, NSE_SOURCE};
pub(crate) use proposals::action_symbol;

pub use proposals::{
    parse_subject, propose_corporate_actions, propose_known_mergers, symbols_to_check, ActionKind,
    CorporateActionProposal, CorporateActionProposals, ExchangeAction, ProposalKind,
};

use std::collections::HashMap;

use proposals::bse_only_symbols;

use chrono::NaiveDate;

use crate::{accounts::Account, activities::Activity, assets::Asset};

/// Asks NSE for the actions of every share the accounts hold, or sold more of than
/// they bought, and proposes
/// the ones still missing. A symbol NSE refuses is listed in
/// `failed_symbols`; after three refusals with nothing fetched (BSE-only tickers aside), the
/// rest are skipped, since NSE is then refusing everything.
pub async fn nse_corporate_action_proposals(
    client: &NseClient,
    accounts: &[Account],
    assets: &[Asset],
    activities: &[Activity],
    today: NaiveDate,
    dividends_since: Option<NaiveDate>,
) -> CorporateActionProposals {
    let symbols = symbols_to_check(accounts, assets, activities, today, dividends_since);
    let mut actions: HashMap<String, Vec<ExchangeAction>> = HashMap::new();
    let mut failed = Vec::new();
    let mut fetched = 0usize;
    let bse_only = bse_only_symbols(assets);
    let mut refused = 0usize;
    for (index, symbol) in symbols.iter().enumerate() {
        if index > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        }
        match client.actions_for(symbol).await {
            Ok(list) => {
                fetched += 1;
                actions.insert(symbol.clone(), list);
            }
            Err(error) => {
                failed.push((symbol.clone(), error.to_string()));
                refused += usize::from(!bse_only.contains(symbol));
                if fetched == 0 && refused >= 3 {
                    for rest in &symbols[index + 1..] {
                        failed.push((
                            rest.clone(),
                            "Skipped: NSE refused the earlier requests.".into(),
                        ));
                    }
                    break;
                }
            }
        }
    }
    let (proposals, already_recorded) = propose_corporate_actions(
        accounts,
        assets,
        activities,
        &actions,
        today,
        dividends_since,
    );
    CorporateActionProposals {
        proposals,
        already_recorded,
        symbols_checked: symbols,
        failed_symbols: failed,
    }
}

/// [`nse_corporate_action_proposals`] over every active account.
pub async fn nse_corporate_action_proposals_for_active_accounts(
    account_service: &dyn crate::accounts::AccountServiceTrait,
    asset_service: &dyn crate::assets::AssetServiceTrait,
    activity_service: &dyn crate::activities::ActivityServiceTrait,
    dividends_since: Option<NaiveDate>,
) -> crate::Result<CorporateActionProposals> {
    let accounts = account_service.get_active_accounts()?;
    let ids: Vec<String> = accounts.iter().map(|a| a.id.clone()).collect();
    if ids.is_empty() {
        return Ok(CorporateActionProposals::default());
    }
    let activities = activity_service.get_activities_by_account_ids(&ids)?;
    // All assets: a merger's new company may have no activities yet.
    let assets = asset_service.get_assets()?;
    let client = NseClient::new()?;
    let today = chrono::Local::now().date_naive();
    Ok(nse_corporate_action_proposals(
        &client,
        &accounts,
        &assets,
        &activities,
        today,
        dividends_since,
    )
    .await)
}

/// The conversions the built-in merger list proposes for every active
/// account. Reads only local data: no request goes to NSE or any provider.
pub async fn known_merger_proposals_for_active_accounts(
    account_service: &dyn crate::accounts::AccountServiceTrait,
    asset_service: &dyn crate::assets::AssetServiceTrait,
    activity_service: &dyn crate::activities::ActivityServiceTrait,
) -> crate::Result<CorporateActionProposals> {
    let accounts = account_service.get_active_accounts()?;
    let ids: Vec<String> = accounts.iter().map(|a| a.id.clone()).collect();
    if ids.is_empty() {
        return Ok(CorporateActionProposals::default());
    }
    let activities = activity_service.get_activities_by_account_ids(&ids)?;
    // The new company's asset may have no activities yet, so look at them all.
    let assets = asset_service.get_assets()?;
    let today = chrono::Local::now().date_naive();
    let (mut proposals, already_recorded) =
        propose_known_mergers(&accounts, &assets, &activities, today);
    proposals.sort_by(|a, b| {
        (a.ex_date, &a.account_name, &a.symbol).cmp(&(b.ex_date, &b.account_name, &b.symbol))
    });
    Ok(CorporateActionProposals {
        proposals,
        already_recorded,
        symbols_checked: Vec::new(),
        failed_symbols: Vec::new(),
    })
}

#[cfg(test)]
mod proposals_tests;
