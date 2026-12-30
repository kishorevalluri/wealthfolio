//! Capital losses of earlier years typed in from the user's last return.
//!
//! The Section 74 chain in [`super::compute_indian_tax_summary`] works out
//! each year's unabsorbed loss from the sales recorded in the app. Years
//! before the user's first import have no sales here, so the loss they carry
//! is missing. The user copies Schedule CFL of the last return they filed
//! (the loss of each earlier year still left to carry forward, short term
//! and long term) and the chain starts from those figures the year after
//! that return, in place of its own for the years up to it.
//!
//! Figures are kept per scope: one set for all accounts and, for people who
//! track family members in separate portfolios, one per portfolio or
//! account. A scope with no set of its own uses the all-accounts set.
//! They live in the settings table as one small JSON value.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::errors::{Error, Result, ValidationError};
use crate::portfolios::AccountScope;
use crate::settings::SettingsServiceTrait;

/// Settings key holding every scope's figures.
pub const EARLIER_LOSSES_SETTING_KEY: &str = "indian_earlier_year_losses";

/// Scope key of the set used for all accounts, and by any scope without its own.
pub const ALL_ACCOUNTS_SCOPE_KEY: &str = "all";

/// Years a capital loss can be carried forward (Section 74).
pub const LOSS_CARRY_YEARS: i32 = 8;

/// One earlier year's loss still left to carry forward, from Schedule CFL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierYearLoss {
    /// Financial year the loss arose in (2021 = FY 2021-22).
    pub loss_fy_start_year: i32,
    /// Short-term capital loss left, as a positive amount.
    pub short_term: Decimal,
    /// Long-term capital loss left, as a positive amount.
    pub long_term: Decimal,
}

/// The losses of one scope, as left at the end of the return's year.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierYearLosses {
    /// `all`, `portfolio:<id>` or `account:<id>`.
    pub scope_key: String,
    /// Financial year of the return the figures were copied from. They are
    /// what was left to carry forward after that year, so they apply from
    /// the next year on.
    pub return_fy_start_year: i32,
    pub losses: Vec<EarlierYearLoss>,
}

/// The key a scope's figures are stored under. An ad-hoc list of accounts
/// has no key of its own and uses the all-accounts set.
pub fn earlier_losses_scope_key(scope: Option<&AccountScope>) -> String {
    match scope {
        Some(AccountScope::Portfolio { portfolio_id }) => format!("portfolio:{portfolio_id}"),
        Some(AccountScope::Account { account_id }) => format!("account:{account_id}"),
        Some(AccountScope::All) | Some(AccountScope::Accounts { .. }) | None => {
            ALL_ACCOUNTS_SCOPE_KEY.to_string()
        }
    }
}

fn parse_all(raw: Option<&str>) -> Vec<EarlierYearLosses> {
    raw.and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default()
}

fn load_all(settings: &dyn SettingsServiceTrait) -> Result<Vec<EarlierYearLosses>> {
    Ok(parse_all(
        settings
            .get_setting_value(EARLIER_LOSSES_SETTING_KEY)?
            .as_deref(),
    ))
}

/// The figures the tax summary of this scope uses: its own, or else the
/// all-accounts set.
pub fn pick_earlier_year_losses(
    sets: Vec<EarlierYearLosses>,
    scope_key: &str,
) -> Option<EarlierYearLosses> {
    let mut all = None;
    for set in sets {
        if set.scope_key == scope_key {
            return Some(set);
        }
        if set.scope_key == ALL_ACCOUNTS_SCOPE_KEY {
            all = Some(set);
        }
    }
    all
}

/// [`pick_earlier_year_losses`] read from the settings table.
pub fn earlier_year_losses_for_scope(
    settings: &dyn SettingsServiceTrait,
    scope: Option<&AccountScope>,
) -> Result<Option<EarlierYearLosses>> {
    Ok(pick_earlier_year_losses(
        load_all(settings)?,
        &earlier_losses_scope_key(scope),
    ))
}

fn invalid(message: String) -> Error {
    Error::Validation(ValidationError::InvalidInput(message))
}

/// Checks and tidies one scope's figures: amounts not negative, each loss
/// year within the eight years before the return's (or the return's own),
/// one row per year, rows with nothing in them dropped, oldest first.
pub fn normalize_earlier_year_losses(
    mut set: EarlierYearLosses,
    current_fy_start_year: i32,
) -> Result<EarlierYearLosses> {
    set.scope_key = set.scope_key.trim().to_string();
    if set.scope_key.is_empty() {
        return Err(invalid("Earlier-year losses need a scope".into()));
    }
    let return_fy = set.return_fy_start_year;
    if !(2000..current_fy_start_year).contains(&return_fy) {
        return Err(invalid(format!(
            "The return's year must be a past financial year, not FY {return_fy}"
        )));
    }
    let mut merged: Vec<EarlierYearLoss> = Vec::new();
    for loss in set.losses {
        if loss.short_term < Decimal::ZERO || loss.long_term < Decimal::ZERO {
            return Err(invalid(
                "Enter losses as positive amounts (without a minus sign)".into(),
            ));
        }
        let year = loss.loss_fy_start_year;
        if year > return_fy || year < return_fy - (LOSS_CARRY_YEARS - 1) {
            return Err(invalid(format!(
                "A loss of FY {year}-{:02} can't still be carried forward after FY {return_fy}-{:02}: \
                 a loss lasts eight years",
                (year + 1) % 100,
                (return_fy + 1) % 100
            )));
        }
        if loss.short_term.is_zero() && loss.long_term.is_zero() {
            continue;
        }
        match merged.iter_mut().find(|l| l.loss_fy_start_year == year) {
            Some(existing) => {
                existing.short_term += loss.short_term;
                existing.long_term += loss.long_term;
            }
            None => merged.push(loss),
        }
    }
    merged.sort_by_key(|l| l.loss_fy_start_year);
    set.losses = merged;
    Ok(set)
}

/// Saves one scope's figures, replacing what that scope had. A set with no
/// losses left removes the scope's figures.
pub async fn save_earlier_year_losses(
    settings: &dyn SettingsServiceTrait,
    set: EarlierYearLosses,
) -> Result<Option<EarlierYearLosses>> {
    let current_fy = super::financial_year_of(super::indian_today());
    let set = normalize_earlier_year_losses(set, current_fy)?;
    let mut all = load_all(settings)?;
    all.retain(|s| s.scope_key != set.scope_key);
    let saved = if set.losses.is_empty() {
        None
    } else {
        all.push(set.clone());
        Some(set)
    };
    let value = serde_json::to_string(&all)
        .map_err(|e| Error::Unexpected(format!("Failed to store earlier-year losses: {e}")))?;
    settings
        .set_setting_value(EARLIER_LOSSES_SETTING_KEY, &value)
        .await?;
    Ok(saved)
}

/// What the Tax page's form shows for a scope: the figures it has of its
/// own, and the ones its summary uses (its own, or the all-accounts set).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierYearLossesView {
    pub scope_key: String,
    pub own: Option<EarlierYearLosses>,
    pub used: Option<EarlierYearLosses>,
}

/// [`EarlierYearLossesView`] of a scope.
pub fn earlier_year_losses_view(
    settings: &dyn SettingsServiceTrait,
    scope: Option<&AccountScope>,
) -> Result<EarlierYearLossesView> {
    let scope_key = earlier_losses_scope_key(scope);
    let all = load_all(settings)?;
    Ok(EarlierYearLossesView {
        own: all.iter().find(|s| s.scope_key == scope_key).cloned(),
        used: pick_earlier_year_losses(all, &scope_key),
        scope_key,
    })
}

/// The figures a user types in for a scope.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierYearLossesInput {
    pub filter: Option<AccountScope>,
    pub return_fy_start_year: i32,
    #[serde(default)]
    pub losses: Vec<EarlierYearLoss>,
}

/// Saves what the user typed in for a scope and returns the scope's view.
/// No losses left clears the scope's figures.
pub async fn save_earlier_year_losses_input(
    settings: &dyn SettingsServiceTrait,
    input: EarlierYearLossesInput,
) -> Result<EarlierYearLossesView> {
    save_earlier_year_losses(
        settings,
        EarlierYearLosses {
            scope_key: earlier_losses_scope_key(input.filter.as_ref()),
            return_fy_start_year: input.return_fy_start_year,
            losses: input.losses,
        },
    )
    .await?;
    earlier_year_losses_view(settings, input.filter.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn set(return_fy: i32, losses: Vec<(i32, Decimal, Decimal)>) -> EarlierYearLosses {
        EarlierYearLosses {
            scope_key: "all".into(),
            return_fy_start_year: return_fy,
            losses: losses
                .into_iter()
                .map(|(y, st, lt)| EarlierYearLoss {
                    loss_fy_start_year: y,
                    short_term: st,
                    long_term: lt,
                })
                .collect(),
        }
    }

    #[test]
    fn scope_keys() {
        assert_eq!(earlier_losses_scope_key(None), "all");
        assert_eq!(earlier_losses_scope_key(Some(&AccountScope::All)), "all");
        assert_eq!(
            earlier_losses_scope_key(Some(&AccountScope::Portfolio {
                portfolio_id: "p1".into()
            })),
            "portfolio:p1"
        );
        assert_eq!(
            earlier_losses_scope_key(Some(&AccountScope::Account {
                account_id: "a1".into()
            })),
            "account:a1"
        );
        assert_eq!(
            earlier_losses_scope_key(Some(&AccountScope::Accounts {
                account_ids: vec!["a1".into()]
            })),
            "all"
        );
    }

    #[test]
    fn a_scope_uses_its_own_set_or_else_the_all_accounts_set() {
        let all = set(2023, vec![(2022, dec!(100), dec!(0))]);
        let mut own = set(2024, vec![(2024, dec!(5), dec!(0))]);
        own.scope_key = "portfolio:p1".into();
        let sets = vec![all.clone(), own.clone()];
        assert_eq!(
            pick_earlier_year_losses(sets.clone(), "portfolio:p1"),
            Some(own)
        );
        assert_eq!(
            pick_earlier_year_losses(sets.clone(), "portfolio:p2"),
            Some(all.clone())
        );
        assert_eq!(pick_earlier_year_losses(sets, "all"), Some(all));
        assert_eq!(pick_earlier_year_losses(Vec::new(), "all"), None);
    }

    #[test]
    fn normalize_merges_sorts_and_drops_empty_rows() {
        let tidy = normalize_earlier_year_losses(
            set(
                2024,
                vec![
                    (2023, dec!(10), dec!(0)),
                    (2020, dec!(0), dec!(0)),
                    (2019, dec!(1), dec!(2)),
                    (2023, dec!(5), dec!(7)),
                ],
            ),
            2026,
        )
        .expect("valid");
        assert_eq!(
            tidy.losses,
            set(
                2024,
                vec![(2019, dec!(1), dec!(2)), (2023, dec!(15), dec!(7))]
            )
            .losses
        );
    }

    #[test]
    fn normalize_rejects_bad_figures() {
        // Negative amount.
        assert!(
            normalize_earlier_year_losses(set(2024, vec![(2023, dec!(-1), dec!(0))]), 2026)
                .is_err()
        );
        // Loss year after the return.
        assert!(
            normalize_earlier_year_losses(set(2024, vec![(2025, dec!(1), dec!(0))]), 2026).is_err()
        );
        // Older than eight years before the return.
        assert!(
            normalize_earlier_year_losses(set(2024, vec![(2016, dec!(1), dec!(0))]), 2026).is_err()
        );
        // The oldest year that can still be carried is fine.
        assert!(
            normalize_earlier_year_losses(set(2024, vec![(2017, dec!(1), dec!(0))]), 2026).is_ok()
        );
        // The return must be for a year already over.
        assert!(normalize_earlier_year_losses(set(2026, vec![]), 2026).is_err());
        // A blank scope.
        let mut blank = set(2024, vec![]);
        blank.scope_key = "  ".into();
        assert!(normalize_earlier_year_losses(blank, 2026).is_err());
    }

    #[test]
    fn unreadable_settings_read_as_none() {
        assert!(parse_all(Some("not json")).is_empty());
        assert!(parse_all(None).is_empty());
    }
}
