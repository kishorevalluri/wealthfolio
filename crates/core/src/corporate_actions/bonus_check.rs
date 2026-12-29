//! Checks buys recorded at a price of 0 against NSE's bonus announcements,
//! so bonus shares entered without a note are not reported as missing a price.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::NaiveDate;

use super::nse::NseClient;
use super::proposals::{parse_subject, ActionKind, ExchangeAction};

/// Bonus shares reach the demat account on the ex-date or within the weeks
/// after it.
const DAYS_BEFORE_EX_DATE: i64 = 3;
const DAYS_AFTER_EX_DATE: i64 = 30;

/// A buy at 0 to check.
#[derive(Debug, Clone)]
pub struct FreeCredit {
    pub activity_id: String,
    pub symbol: String,
    pub date: NaiveDate,
}

fn is_bonus_credit(actions: &[ExchangeAction], date: NaiveDate) -> bool {
    actions.iter().any(|action| {
        let days = (date - action.ex_date).num_days();
        (-DAYS_BEFORE_EX_DATE..=DAYS_AFTER_EX_DATE).contains(&days)
            && matches!(parse_subject(&action.subject), ActionKind::Bonus { .. })
    })
}

/// The activity ids among `credits` that NSE's announcements show to be bonus
/// shares. A symbol NSE can't answer for confirms nothing.
pub async fn confirmed_bonus_credits(credits: &[FreeCredit]) -> HashSet<String> {
    let mut confirmed = HashSet::new();
    let Ok(client) = NseClient::new() else {
        return confirmed;
    };
    let mut actions: HashMap<&str, Vec<ExchangeAction>> = HashMap::new();
    let lookups = async {
        for credit in credits {
            let symbol = credit.symbol.as_str();
            if !actions.contains_key(symbol) {
                let found = client.actions_for(symbol).await.unwrap_or_default();
                actions.insert(symbol, found);
            }
            if is_bonus_credit(&actions[symbol], credit.date) {
                confirmed.insert(credit.activity_id.clone());
            }
        }
    };
    // Health checks wait on this, so a slow NSE must not hold them up.
    if tokio::time::timeout(Duration::from_secs(15), lookups)
        .await
        .is_err()
    {
        log::warn!("NSE bonus check timed out");
    }
    confirmed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, m, d).expect("valid date")
    }

    fn action(subject: &str) -> ExchangeAction {
        ExchangeAction {
            symbol: "EXAMPLE".to_string(),
            isin: None,
            company: None,
            subject: subject.to_string(),
            ex_date: day(6, 10),
            record_date: None,
        }
    }

    #[test]
    fn a_free_credit_near_a_bonus_ex_date_is_a_bonus() {
        let bonus = [action("Bonus 1:1")];
        assert!(is_bonus_credit(&bonus, day(6, 10)));
        assert!(is_bonus_credit(&bonus, day(6, 25)));
        assert!(!is_bonus_credit(&bonus, day(8, 1)));
        assert!(!is_bonus_credit(&[action("Dividend - Rs 2")], day(6, 10)));
    }
}
